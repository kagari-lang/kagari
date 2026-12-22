//! Derive shadow slots at original word PCs, before substitutions.
//! A suspended call has transferred the window and consumed its receiver.
//! An active callback still needs the instruction's local operands.
use super::{
    Budget, VerifiedCompactProgram, VerifyError, allocate,
    demand::{Effects, Predecessors, Solver, Transfer},
    flow::VerifiedFlow,
};
use crate::{
    program::CompactFunction,
    verify::operands::{Operation, Outgoing, Slot},
    word::{DecodedInstruction, Opcode},
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    ids::FunctionRef,
    roots::{LocalRoots, Point, RootFacts, Run, Usage},
};
use std::sync::Arc;

fn root(slot: Slot) -> Option<usize> {
    match slot {
        Slot::Root(i) => Some(i as usize),
        Slot::Scalar(_) => None,
    }
}

pub(super) fn reads(op: &Operation) -> impl Iterator<Item = usize> {
    // Staging reads the source at the move. A local array run reads
    // its source declarations at the constructor itself.
    let range = match &op.outgoing {
        Outgoing::LocalRefs(range) => range.clone(),
        _ => 0..0,
    };
    op.reads
        .into_iter()
        .flatten()
        .filter_map(root)
        .chain(range.map(usize::from))
}

pub(super) fn writes(op: &Operation) -> impl Iterator<Item = usize> {
    [op.write, op.temporary]
        .into_iter()
        .flatten()
        .filter_map(root)
}

impl VerifiedCompactProgram {
    /// Liveness in the original local bank, independent of SSA construction.
    /// The linker may reuse a projected map for this exact placement.
    pub(crate) fn local_roots(
        &self,
        id: FunctionRef,
        cancel: &CancellationToken,
    ) -> Result<Option<Arc<LocalRoots>>, VerifyError> {
        let Some(body) = self.function(id) else {
            return Ok(None);
        };
        let facts = derive(
            &self.flow[id.index()],
            &self.decoded[id.index()],
            body,
            false,
            cancel,
        )?;
        Ok(facts.map(|facts| facts.map))
    }
}

pub(crate) fn derive(
    flow: &VerifiedFlow,
    code: &[DecodedInstruction],
    body: &CompactFunction,
    track_usage: bool,
    cancel: &CancellationToken,
) -> Result<Option<RootFacts>, VerifyError> {
    let locals = body.refs.len();
    if locals == 0 {
        return Ok(None);
    }
    let mut budget = Budget::for_body(body, cancel);
    let mut effects = Effects::new(locals)?;
    let mut usage = Vec::new();
    if track_usage {
        usage = allocate(locals, "local root usage")?;
        usage.resize(locals, Usage::default());
    }
    for id in 0..flow.len() {
        for ordinal in flow.operations(id) {
            budget.check()?;
            let op = &flow.operands.operations[ordinal];
            for slot in writes(op) {
                if let Some(use_site) = usage.get_mut(slot) {
                    use_site.writes = use_site
                        .writes
                        .checked_add(1)
                        .ok_or(VerifyError::Limit("root writes"))?;
                }
                effects.add(id, ordinal, slot / 64, 0, 1 << (slot % 64))?;
            }
            for slot in op.reads.into_iter().flatten().filter_map(root) {
                if let Some(use_site) = usage.get_mut(slot) {
                    use_site.reads = use_site
                        .reads
                        .checked_add(1)
                        .ok_or(VerifyError::Limit("root reads"))?;
                }
                effects.add(id, ordinal, slot / 64, 1 << (slot % 64), 0)?;
            }
            if let Outgoing::LocalRefs(range) = &op.outgoing {
                let range = usize::from(range.start)..usize::from(range.end);
                if track_usage {
                    budget.work(range.len())?;
                    for item in &mut usage[range.clone()] {
                        item.reads = item
                            .reads
                            .checked_add(1)
                            .ok_or(VerifyError::Limit("root reads"))?;
                    }
                }
                effects.read_range(id, ordinal, range, &mut budget)?;
            }
        }
    }
    let mut lanes = allocate(effects.words.len(), "local root maps")?;
    lanes.resize_with(effects.words.len(), Box::default);
    if effects
        .words
        .iter()
        .any(|word| word.iter().any(|e| e.reads != 0))
    {
        let mut predecessors = Predecessors::new(flow.len())?;
        for block in 0..flow.len() {
            budget.check()?;
            for &next in flow.destinations(block) {
                predecessors.edge(block, next as usize, &mut budget)?;
            }
        }
        let mut solver = Solver::new(&predecessors)?;
        for (lane, events) in lanes.iter_mut().zip(effects.words) {
            budget.check()?;
            if events.iter().any(|e| e.reads != 0) {
                *lane = record(flow, code, &events, &mut solver, &mut budget)?;
            }
        }
    }
    Ok(Some(RootFacts {
        map: Arc::new(LocalRoots {
            locals,
            lanes: lanes.into_boxed_slice(),
        }),
        usage: usage.into_boxed_slice(),
    }))
}

/// Unvisited blocks between two touched blocks have zero demand. Record
/// just the last point of each such gap so the next run cannot cover it.
fn record(
    flow: &VerifiedFlow,
    code: &[DecodedInstruction],
    events: &[Transfer],
    solver: &mut Solver<'_>,
    budget: &mut Budget<'_>,
) -> Result<Box<[Run]>, VerifyError> {
    let mut runs = Vec::new();
    let end = |id| Point::after(code[flow.operations(id).end - 1].start_pc as u32);
    let mut upper = flow.len();
    for (id, mut live, range) in solver.solve(events, |_| true, budget)? {
        budget.check()?;
        if id + 1 < upper {
            emit(&mut runs, end(upper - 1), 0, budget)?;
        }
        upper = id;
        emit(&mut runs, end(id), live, budget)?;
        for event in events[range].iter().rev() {
            budget.check()?;
            let instruction = &code[event.ordinal as usize];
            let pc = instruction.start_pc as u32;
            live &= !event.kills;
            if matches!(
                instruction.opcode,
                Opcode::CallDirect
                    | Opcode::CallClosure
                    | Opcode::CallInterface
                    | Opcode::CallHelper
                    | Opcode::CallNative
            ) {
                emit(&mut runs, Point::suspended(pc), live, budget)?;
            }
            live |= event.reads;
            emit(&mut runs, Point::before(pc), live, budget)?;
        }
    }
    if upper != 0 {
        emit(&mut runs, end(upper - 1), 0, budget)?;
    }
    runs.reverse();
    Ok(runs.into_boxed_slice())
}

fn emit(
    runs: &mut Vec<Run>,
    through: Point,
    live: u64,
    budget: &mut Budget<'_>,
) -> Result<(), VerifyError> {
    if runs.last().map_or(0, |r| r.live) != live {
        budget.work(1)?;
        runs.try_reserve(1)
            .map_err(|_| VerifyError::Limit("local root runs"))?;
        runs.push(Run { through, live });
    }
    Ok(())
}
