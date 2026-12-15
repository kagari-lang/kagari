//! Resolve ordered scalar operands for calls and constructors.
//! Expansion and adapter placement never change the original use ordinal.

use super::{Graph, Place, Value, check};
use crate::{
    native::scalar::ProjectionError,
    verify::{
        flow::VerifiedFlow,
        operands::{Outgoing, Slot},
    },
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    abi::representation::ValueType,
    jit::{
        CallArgs, EdgeArgument, JitBlock, JitInstruction, ScalarArguments, ScalarSnapshot,
        ScalarValue,
    },
};
use std::collections::HashMap;

#[derive(Default)]
pub(in crate::native) struct Sites {
    block: usize,
    pub(in crate::native) stages: usize,
    // IDs at or above first_local belong to this projected block.
    // Only local definitions currently demanded by an operand are named.
    first_local: u32,
    locals: Vec<u32>,
    consumers: Vec<(usize, usize)>,
    redirected: HashMap<usize, Redirect>,
    pub(in crate::native) output: Option<Box<ScalarArguments>>,
}

/// The last successor is the folded hit. All preceding destinations
/// receive the same window through the miss, possibly a synthetic block.
struct Redirect {
    targets: Vec<u32>,
    residual: Option<usize>,
    shared_join: bool,
}

impl Sites {
    pub(in crate::native) fn enter(&mut self, block: usize) {
        self.block = block;
        self.first_local = self
            .output
            .as_ref()
            .map_or(0, |args| args.values.len() as u32);
    }

    /// Reads precede writes, including calls that replace an input local.
    pub(in crate::native) fn written(&mut self, slot: Option<Slot>) {
        if let Some(Slot::Scalar(slot)) = slot
            && let Some(id) = self.locals.get_mut(usize::from(slot))
        {
            *id = u32::MAX;
        }
    }

    /// A forwarded setter can use its argument only while that definition
    /// is still in a local. Unresolved positions require a capture.
    pub(in crate::native) fn local(&self, operand: usize) -> Option<u32> {
        self.output.as_ref()?.local(operand)
    }

    /// Reserve one ordered range before any substitution. A complete run
    /// of adjacent moves reads the original locals, even with interleaved
    /// root copies. Self-tail restarts need independent parallel inputs.
    pub(in crate::native) fn consume(
        &mut self,
        flow: &VerifiedFlow,
        at: usize,
        locals: usize,
        self_tail: bool,
        block: &mut Vec<JitInstruction>,
        cancel: &CancellationToken,
    ) -> Result<(CallArgs, bool), ProjectionError> {
        let window = match &flow.operands.operations[at].outgoing {
            Outgoing::Consume(id) => flow.operands.window(*id),
            Outgoing::LocalRefs(range) => {
                let args = CallArgs {
                    ref_base: range.start,
                    roots: range.end - range.start,
                    scalars: ScalarSnapshot::default(),
                };
                return Ok((args, false));
            }
            _ => return Ok((CallArgs::default(), false)),
        };
        let [ref_base, base] = window.bases;
        let [roots, count] = window.counts;
        let mut inputs = CallArgs {
            ref_base,
            roots,
            scalars: ScalarSnapshot {
                base,
                count,
                first: 0,
            },
        };
        if count == 0 {
            return Ok((inputs, !self_tail));
        }
        let output = self.output.get_or_insert_default();
        let first = output.operands.len();
        // The verifier bounds the sum of window operands.
        inputs.scalars.first = first as u32;
        let count = usize::from(count);
        // Reuse the final slice to reorder adjacent moves. The graph
        // replaces every position if any move needs an earlier value.
        output.operands.resize(first + count, u32::MAX);
        let operands = &mut output.operands[first..];
        let start = usize::from(base) - locals;
        if self_tail || !adjacent(flow, start, block, operands, cancel)? {
            // A later getter can query a setter before graph resolution.
            // A tentative local number must never be mistaken for a value ID.
            operands.fill(u32::MAX);
            self.consumers.push((at, first));
            return Ok((inputs, false));
        }
        for source in operands {
            check(cancel)?;
            let slot = *source as usize;
            if slot >= self.locals.len() {
                self.locals.resize(slot + 1, u32::MAX);
            }
            let id = &mut self.locals[slot];
            if *id == u32::MAX || *id < self.first_local {
                *id = output.values.len() as u32;
                output.values.push(ScalarValue::Local(*source as u16));
            }
            *source = *id;
        }
        self.stages -= count;
        Ok((inputs, true))
    }

    /// Selected rows only write locals. The residual switch has no
    /// definitions, but is a distinct predecessor for parameter passing.
    pub(in crate::native) fn select(
        &mut self,
        join: usize,
        mut misses: Vec<u32>,
        residual: Option<usize>,
    ) {
        let shared_join = residual.is_some() && misses.contains(&(join as u32));
        misses.push(join as u32);
        self.redirected.insert(
            self.block,
            Redirect {
                targets: misses,
                residual,
                shared_join,
            },
        );
    }

    /// Assign dense IDs only to demanded moves. A discarded move
    /// has no effect, and its source expression stays in the block.
    fn assign(
        &self,
        blocks: &mut [JitBlock],
        ids: &HashMap<usize, usize>,
        cancel: &CancellationToken,
    ) -> Result<(), ProjectionError> {
        if self.stages == 0 {
            return Ok(());
        }
        for block in blocks {
            check(cancel)?;
            block.instructions.retain_mut(|op| {
                let JitInstruction::Stage { value, .. } = op else {
                    return true;
                };
                let Some(&id) = ids.get(value) else {
                    return false;
                };
                *value = id;
                true
            });
        }
        Ok(())
    }

    pub(in crate::native) fn resolve(
        &mut self,
        flow: &VerifiedFlow,
        blocks: &mut [JitBlock],
        slots: &[ValueType],
        starts: &[Option<usize>],
        cancel: &CancellationToken,
    ) -> Result<(), ProjectionError> {
        if self.consumers.is_empty() {
            return self.assign(blocks, &HashMap::new(), cancel);
        }
        let edges = |block: usize| {
            if starts[block].is_none() {
                return &[][..];
            }
            self.redirected
                .get(&block)
                .map_or_else(|| flow.successors(block), |redirect| &redirect.targets)
        };
        let graph = Graph::new(flow, Place::window, edges, cancel)?;
        let mut builder = Builder {
            graph,
            slots,
            starts,
            redirected: &self.redirected,
            incoming: Vec::new(),
            captures: HashMap::new(),
            stack: Vec::new(),
            inputs: Vec::new(),
            output: self.output.take().expect("reserved scalar inputs"),
        };
        // A move always reads a local, so reaching window definitions
        // never depend on another window position. Group nonlocal uses
        // by position and reuse one input per block across all groups.
        let mut pending = Vec::new();
        for &(at, first) in &self.consumers {
            check(cancel)?;
            let block = flow.containing(at);
            let slots = flow.operands.arguments(at).expect("verified window inputs");
            let mut operand = first;
            for &slot in slots {
                check(cancel)?;
                if !matches!(slot, Slot::Scalar(_)) {
                    continue;
                }
                let id = match builder.graph.before(block, at, Place::Window(slot)) {
                    Value::Write(source) => builder.capture(source),
                    Value::Parameter(_, _) => {
                        pending.push((slot, block, operand));
                        0
                    }
                    _ => unreachable!("verified scalar argument"),
                };
                builder.output.operands[operand] = id as u32;
                operand += 1;
            }
        }
        pending.sort_unstable();
        for (slot, block, operand) in pending {
            builder.output.operands[operand] = builder.parameter(block, slot, cancel)? as u32;
        }
        let mut output = builder.output;
        self.assign(blocks, &builder.captures, cancel)?;
        output.transfers.sort_unstable();
        self.output = Some(output);
        Ok(())
    }
}

/// A branch into a later move splits this block. A complete suffix
/// with distinct destinations cannot change the reaching local values.
fn adjacent(
    flow: &VerifiedFlow,
    base: usize,
    block: &mut Vec<JitInstruction>,
    inputs: &mut [u32],
    cancel: &CancellationToken,
) -> Result<bool, ProjectionError> {
    let mut start = block.len();
    let mut left = inputs.len();
    while left != 0 {
        check(cancel)?;
        let Some(index) = start.checked_sub(1) else {
            return Ok(false);
        };
        start = index;
        let value = match block[start] {
            JitInstruction::Stage { value, .. } => value,
            JitInstruction::CopyRoot { .. } => continue,
            _ => return Ok(false),
        };
        let op = &flow.operands.operations[value];
        let (Outgoing::Move(Slot::Scalar(offset)), Some(Slot::Scalar(src))) =
            (&op.outgoing, op.reads[0])
        else {
            unreachable!("verified scalar move")
        };
        let Some(input) = usize::from(*offset)
            .checked_sub(base)
            .and_then(|i| inputs.get_mut(i))
        else {
            return Ok(false);
        };
        if *input != u32::MAX {
            return Ok(false);
        }
        *input = u32::from(src);
        left -= 1;
    }
    // Keep only the root copies, in their original order. Pure scalar
    // runs need only the truncation.
    let end = block.len() - inputs.len();
    if start == end {
        block.truncate(end);
    } else {
        block
            .extract_if(start.., |op| matches!(op, JitInstruction::Stage { .. }))
            .for_each(drop);
    }
    Ok(true)
}

struct Builder<'a> {
    graph: Graph<'a>,
    slots: &'a [ValueType],
    starts: &'a [Option<usize>],
    redirected: &'a HashMap<usize, Redirect>,
    incoming: Vec<Option<(Slot, usize)>>,
    captures: HashMap<usize, usize>,
    stack: Vec<(usize, usize)>,
    inputs: Vec<usize>,
    output: Box<ScalarArguments>,
}

impl Builder<'_> {
    fn capture(&mut self, at: usize) -> usize {
        *self.captures.entry(at).or_insert_with(|| {
            let Some(Slot::Scalar(src)) = self.graph.flow.operands.operations[at].reads[0] else {
                unreachable!("verified scalar move")
            };
            let id = self.output.values.len();
            self.output
                .values
                .push(ScalarValue::Captured(self.slots[src as usize]));
            id
        })
    }

    /// Clean backedges make the window graph acyclic. Each stack entry
    /// holds a block and the beginning of its already evaluated inputs.
    /// Visit each edge once for this position, retaining the actual
    /// predecessor until we know whether the parameter is trivial.
    fn parameter(
        &mut self,
        start: usize,
        slot: Slot,
        cancel: &CancellationToken,
    ) -> Result<usize, ProjectionError> {
        self.incoming.resize(self.starts.len(), None);
        self.stack.push((start, 0));
        while let Some(&(block, base)) = self.stack.last() {
            check(cancel)?;
            if let Some((position, id)) = self.incoming[block]
                && position == slot
            {
                self.inputs.push(id);
                self.stack.pop();
                continue;
            }
            let preds = &self.graph.predecessors[block];
            if let Some(&pred) = preds.get(self.inputs.len() - base) {
                match self.graph.exit(pred, Place::Window(slot)) {
                    Value::Write(at) => {
                        let id = self.capture(at);
                        self.inputs.push(id);
                    }
                    Value::Parameter(parent, _) => self.stack.push((parent, self.inputs.len())),
                    _ => unreachable!("verified window input"),
                }
                continue;
            }
            let id = self.join(block, base, cancel)?;
            self.incoming[block] = Some((slot, id));
            self.inputs.truncate(base);
            self.inputs.push(id);
            self.stack.pop();
        }
        Ok(self.inputs.pop().expect("resolved input"))
    }

    /// Each verified predecessor supplies one value. If a selected row
    /// and an outlier reach the same join, two distinct edges carry it.
    fn origins(&self, pred: usize, block: usize) -> [Option<usize>; 2] {
        let direct = self.starts[pred].expect("projected predecessor");
        let Some(Redirect {
            targets,
            residual: Some(residual),
            shared_join,
        }) = self.redirected.get(&pred)
        else {
            return [Some(direct), None];
        };
        if targets.last() == Some(&(block as u32)) {
            [Some(direct), shared_join.then_some(*residual)]
        } else {
            [Some(*residual), None]
        }
    }

    fn join(
        &mut self,
        block: usize,
        base: usize,
        cancel: &CancellationToken,
    ) -> Result<usize, ProjectionError> {
        let inputs = &self.inputs[base..];
        let first = inputs[0];
        for &input in &inputs[1..] {
            check(cancel)?;
            if input != first {
                let parameter = self.output.values.len();
                self.output.values.push(self.output.values[first]);
                let to = self.starts[block].expect("projected successor") as u32;
                for (&pred, &source) in self.graph.predecessors[block].iter().zip(inputs) {
                    check(cancel)?;
                    for from in self.origins(pred, block).into_iter().flatten() {
                        self.output.transfers.push(EdgeArgument {
                            from: from as u32,
                            to,
                            parameter: parameter as u32,
                            value: source as u32,
                        });
                    }
                }
                return Ok(parameter);
            }
        }
        Ok(first)
    }
}
