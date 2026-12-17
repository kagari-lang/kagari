//! Derive shadow slots at original word PCs, before substitutions.
//! A suspended call has transferred the window and consumed its receiver.
//! An active callback still needs the instruction's local operands.
use super::{VerifiedCompactProgram, flow::VerifiedFlow};
use crate::{
    verify::operands::{Operation, Outgoing, Slot},
    word::{DecodedInstruction, Opcode},
};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_exec::{
    ids::FunctionRef,
    roots::{LocalRoots, Point, RootFacts, Run, Usage},
};
use std::{collections::VecDeque, sync::Arc};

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

#[derive(Clone, Copy, Default)]
struct Lane {
    input: u64,
    killed: u64,
}

#[derive(Default)]
struct Block {
    predecessors: Vec<usize>,
    queued: bool,
}

/// Summarize each block once. Propagate one word at a time so loop
/// convergence never rescans a long block or unrelated root words.
fn solve(
    flow: &VerifiedFlow,
    width: usize,
    cancel: &CancellationToken,
) -> Result<Vec<Lane>, Cancelled> {
    let mut states = vec![Lane::default(); width * flow.len()];
    let mut blocks: Vec<_> = (0..flow.len()).map(|_| Block::default()).collect();
    for (id, lanes) in states.chunks_exact_mut(width).enumerate() {
        for &next in flow.successors(id) {
            cancel.check()?;
            blocks[next as usize].predecessors.push(id);
        }
        for ordinal in flow.operations(id) {
            cancel.check()?;
            let op = &flow.operands.operations[ordinal];
            for slot in reads(op) {
                let lane = &mut lanes[slot / 64];
                lane.input |= (1 << (slot % 64)) & !lane.killed;
            }
            for slot in writes(op) {
                lanes[slot / 64].killed |= 1 << (slot % 64);
            }
        }
    }
    let mut pending = VecDeque::new();
    for word in 0..width {
        for id in (0..blocks.len()).rev() {
            cancel.check()?;
            if states[id * width + word].input != 0 {
                blocks[id].queued = true;
                pending.push_back(id);
            }
        }
        while let Some(id) = pending.pop_front() {
            cancel.check()?;
            blocks[id].queued = false;
            let input = states[id * width + word].input;
            for i in 0..blocks[id].predecessors.len() {
                cancel.check()?;
                let from = blocks[id].predecessors[i];
                let lane = &mut states[from * width + word];
                let added = input & !lane.killed & !lane.input;
                if added != 0 {
                    lane.input |= added;
                    if !blocks[from].queued {
                        blocks[from].queued = true;
                        pending.push_back(from);
                    }
                }
            }
        }
    }
    Ok(states)
}

/// Record only changed lanes in descending PC order. Adjacent sites
/// in a wide frame share all unchanged declarations.
#[derive(Default)]
struct Snapshot {
    live: u64,
    dirty: bool,
    runs: Vec<Run>,
}

struct Recorder {
    lanes: Vec<Snapshot>,
    dirty: Vec<usize>,
    usage: Vec<Usage>,
    opened: Vec<u32>,
    observations: u32,
}

impl Recorder {
    fn begin(
        &mut self,
        successors: &[u32],
        states: &[Lane],
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        let width = self.lanes.len();
        self.dirty.clear();
        for (index, lane) in self.lanes.iter_mut().enumerate() {
            lane.live = 0;
            lane.dirty = true;
            self.dirty.push(index);
        }
        for &next in successors {
            cancel.check()?;
            let start = next as usize * width;
            for (lane, state) in self.lanes.iter_mut().zip(&states[start..]) {
                lane.live |= state.input;
            }
        }
        Ok(())
    }

    fn touch(&mut self, slot: usize) -> &mut u64 {
        let index = slot / 64;
        let lane = &mut self.lanes[index];
        if !lane.dirty {
            lane.dirty = true;
            self.dirty.push(index);
        }
        &mut lane.live
    }

    // Charge whole live intervals at their boundaries. Updating every
    // live local at each transfer would be quadratic on a long run of
    // constructors whose results are consumed together.
    fn record(&mut self, through: Point) {
        for index in self.dirty.drain(..) {
            let lane = &mut self.lanes[index];
            lane.dirty = false;
            let previous = lane.runs.last().map_or(0, |r| r.live);
            let mut changed = previous ^ lane.live;
            while changed != 0 && !self.usage.is_empty() {
                let bit = changed.trailing_zeros() as usize;
                let slot = index * 64 + bit;
                changed &= changed - 1;
                if previous & (1 << bit) == 0 {
                    self.opened[slot] = self.observations;
                } else {
                    self.usage[slot].exposures += self.observations - self.opened[slot];
                }
            }
            if previous != lane.live {
                lane.runs.push(Run {
                    through,
                    live: lane.live,
                });
            }
        }
    }
}

impl VerifiedCompactProgram {
    /// Liveness in the original local bank, independent of SSA construction.
    /// The image linker can reuse a map from native preparation for this
    /// same product. Returns None for an unknown body or an empty bank.
    pub fn local_roots(
        &self,
        id: FunctionRef,
        cancel: &CancellationToken,
    ) -> Result<Option<Arc<LocalRoots>>, Cancelled> {
        let Some(body) = self.function(id) else {
            return Ok(None);
        };
        let facts = derive(
            self.flow(id),
            &self.decoded[id.index()],
            body.refs.len(),
            None,
            cancel,
        )?;
        Ok(facts.map(|facts| facts.map))
    }
}

pub(crate) fn derive(
    flow: &VerifiedFlow,
    code: &[DecodedInstruction],
    locals: usize,
    transfers: Option<&[bool]>,
    cancel: &CancellationToken,
) -> Result<Option<RootFacts>, Cancelled> {
    if locals == 0 {
        return Ok(None);
    }
    let width = locals.div_ceil(64);
    let states = solve(flow, width, cancel)?;
    // Only native placement needs per-slot access and exposure counts.
    let tracked = if transfers.is_some() { locals } else { 0 };
    let mut recorder = Recorder {
        lanes: (0..width).map(|_| Snapshot::default()).collect(),
        dirty: Vec::with_capacity(width),
        usage: vec![Usage::default(); tracked],
        opened: vec![0; tracked],
        observations: 0,
    };
    for id in (0..flow.len()).rev() {
        cancel.check()?;
        recorder.begin(flow.successors(id), &states, cancel)?;
        for ordinal in flow.operations(id).rev() {
            cancel.check()?;
            let op = &flow.operands.operations[ordinal];
            let instruction = &code[ordinal];
            let pc = instruction.start_pc as u32;
            let transfer = u32::from(transfers.is_some_and(|sites| sites[ordinal]));
            recorder.record(Point::after(pc));
            recorder.observations += transfer;
            for slot in writes(op) {
                if let Some(usage) = recorder.usage.get_mut(slot) {
                    usage.writes += 1;
                }
                *recorder.touch(slot) &= !(1 << (slot % 64));
            }
            if matches!(
                instruction.opcode,
                Opcode::CallDirect
                    | Opcode::CallClosure
                    | Opcode::CallInterface
                    | Opcode::CallHelper
                    | Opcode::CallNative
            ) {
                recorder.record(Point::suspended(pc));
            }
            for slot in reads(op) {
                if let Some(usage) = recorder.usage.get_mut(slot) {
                    usage.reads += 1;
                }
                *recorder.touch(slot) |= 1 << (slot % 64);
            }
            recorder.record(Point::before(pc));
            recorder.observations += transfer;
        }
    }
    for (slot, usage) in recorder.usage.iter_mut().enumerate() {
        cancel.check()?;
        if recorder.lanes[slot / 64].live & (1 << (slot % 64)) != 0 {
            usage.exposures += recorder.observations - recorder.opened[slot];
        }
    }
    let lanes = recorder
        .lanes
        .into_iter()
        .map(|mut lane| {
            lane.runs.reverse();
            lane.runs.into_boxed_slice()
        })
        .collect();
    Ok(Some(RootFacts {
        map: Arc::new(LocalRoots { locals, lanes }),
        usage: recorder.usage.into_boxed_slice(),
    }))
}
