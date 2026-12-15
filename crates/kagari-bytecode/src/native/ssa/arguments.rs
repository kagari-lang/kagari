//! Resolve ordered scalar operands for every call plan.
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
    jit::{CallArgs, JitBlock, JitInstruction, ScalarArguments, ScalarValue},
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
    calls: Vec<(usize, usize)>,
    redirected: HashMap<usize, Vec<u32>>,
    pub(in crate::native) output: Option<Box<ScalarArguments>>,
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

    pub(in crate::native) fn first(&self) -> u32 {
        // The verifier bounds the sum of window operands.
        self.output
            .as_ref()
            .map_or(0, |args| args.operands.len() as u32)
    }

    /// Reserve the same input range regardless of the eventual call plan.
    /// Complete adjacent moves can read their original local at the call.
    /// Self-tail restarts need independent values for parallel assignment.
    pub(in crate::native) fn call(
        &mut self,
        flow: &VerifiedFlow,
        at: usize,
        args: CallArgs,
        block: &mut Vec<JitInstruction>,
        cancel: &CancellationToken,
    ) -> Result<bool, ProjectionError> {
        let CallArgs::Snapshot {
            inputs,
            count,
            self_tail,
        } = args
        else {
            return Ok(false);
        };
        if count == 0 {
            return Ok(!self_tail);
        }
        let count = usize::from(count);
        let output = self.output.get_or_insert_default();
        let first = inputs.first as usize;
        // Reuse the final slice to reorder adjacent moves. The graph
        // replaces every position if any move needs an earlier value.
        output.operands.resize(first + count, u32::MAX);
        let operands = &mut output.operands[first..];
        if self_tail || !adjacent(flow, block, inputs.base, operands, cancel)? {
            self.calls.push((at, first));
            return Ok(false);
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
        block.truncate(block.len() - count);
        Ok(true)
    }

    /// A selected row only writes locals. A residual switch has no
    /// definitions, so its exits carry the selecting block's values.
    pub(in crate::native) fn select(
        &mut self,
        default: usize,
        join: usize,
        other: &[(u64, usize)],
        cancel: &CancellationToken,
    ) -> Result<(), ProjectionError> {
        let mut edges = vec![default as u32, join as u32];
        for &(_, target) in other {
            check(cancel)?;
            edges.push(target as u32);
        }
        self.redirected.insert(self.block, edges);
        Ok(())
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
        if self.calls.is_empty() {
            return self.assign(blocks, &HashMap::new(), cancel);
        }
        let edges = |block: usize| {
            if starts[block].is_none() {
                return &[][..];
            }
            self.redirected
                .get(&block)
                .map_or_else(|| flow.successors(block), Vec::as_slice)
        };
        let graph = Graph::new(flow, Place::window, edges, cancel)?;
        let mut builder = Builder {
            graph,
            slots,
            starts,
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
        for &(at, first) in &self.calls {
            check(cancel)?;
            let block = flow.containing(at);
            let slots = flow.operands.arguments(at).expect("verified call inputs");
            for (i, &slot) in slots.iter().enumerate() {
                check(cancel)?;
                let id = match builder.graph.before(block, at, Place::Window(slot)) {
                    Value::Write(source) => builder.capture(source),
                    Value::Parameter(_, _) => {
                        pending.push((slot, block, first + i));
                        0
                    }
                    _ => unreachable!("verified scalar argument"),
                };
                builder.output.operands[first + i] = id as u32;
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
    block: &[JitInstruction],
    base: u32,
    inputs: &mut [u32],
    cancel: &CancellationToken,
) -> Result<bool, ProjectionError> {
    let Some(start) = block.len().checked_sub(inputs.len()) else {
        return Ok(false);
    };
    for stage in &block[start..] {
        check(cancel)?;
        let JitInstruction::Stage { value, .. } = *stage else {
            return Ok(false);
        };
        let op = &flow.operands.operations[value];
        let (Outgoing::Move(Slot::Scalar(offset)), Some(Slot::Scalar(src))) =
            (&op.outgoing, op.reads[0])
        else {
            unreachable!("verified scalar move")
        };
        let Some(input) = u32::from(*offset)
            .checked_sub(base)
            .and_then(|i| inputs.get_mut(i as usize))
        else {
            return Ok(false);
        };
        if *input != u32::MAX {
            return Ok(false);
        }
        *input = u32::from(src);
    }
    Ok(true)
}

struct Builder<'a> {
    graph: Graph<'a>,
    slots: &'a [ValueType],
    starts: &'a [Option<usize>],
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
                for (&pred, &source) in self.graph.predecessors[block].iter().zip(inputs) {
                    check(cancel)?;
                    self.output.transfers.push((
                        self.starts[pred].expect("projected predecessor"),
                        source,
                        parameter,
                    ));
                }
                return Ok(parameter);
            }
        }
        Ok(first)
    }
}
