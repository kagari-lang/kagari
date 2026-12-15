//! Retain only the definitions demanded by surviving scalar snapshots.
//! Expansion and adapter placement never change the original use ordinal.

use super::{Graph, Place, Value, check};
use crate::{
    native::scalar::ProjectionError,
    verify::{flow::VerifiedFlow, operands::Slot},
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    abi::representation::ValueType,
    jit::{CallArgs, JitBlock, JitInstruction, ScalarArguments},
};
use std::collections::HashMap;

#[derive(Default)]
pub(in crate::native) struct Sites {
    pub(in crate::native) block: usize,
    pub(in crate::native) stages: usize,
    pub(in crate::native) operands: u32,
    calls: Vec<usize>,
    redirected: HashMap<usize, Vec<u32>>,
    pub(in crate::native) output: Option<Box<ScalarArguments>>,
}

impl Sites {
    /// Deferral consumes a complete set of adjacent scalar moves. All
    /// other scalar calls use the original ordered window operands.
    pub(in crate::native) fn call(&mut self, at: usize, args: CallArgs, deferred: usize) {
        if let CallArgs::Snapshot { count, .. } = args {
            if deferred == 0 && count != 0 {
                // The verifier bounds the sum of window operands.
                self.operands += u32::from(count);
                self.calls.push(at);
            }
            self.stages -= deferred;
        }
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
            output: ScalarArguments {
                types: Vec::with_capacity(self.stages),
                operands: Vec::with_capacity(self.operands as usize),
                ..ScalarArguments::default()
            },
        };
        // A move always reads a local, so reaching window definitions
        // never depend on another window position. Group nonlocal uses
        // by position and reuse one input per block across all groups.
        let mut pending = Vec::new();
        for &at in &self.calls {
            check(cancel)?;
            let block = flow.containing(at);
            for &slot in flow.operands.arguments(at).expect("verified call inputs") {
                check(cancel)?;
                let id = match builder.graph.before(block, at, Place::Window(slot)) {
                    Value::Write(source) => builder.capture(source),
                    Value::Parameter(_, _) => {
                        pending.push((slot, block, builder.output.operands.len()));
                        0
                    }
                    _ => unreachable!("verified scalar argument"),
                };
                builder.output.operands.push(id);
            }
        }
        pending.sort_unstable();
        for (slot, block, operand) in pending {
            builder.output.operands[operand] = builder.parameter(block, slot, cancel)?;
        }
        let mut output = builder.output;
        self.assign(blocks, &builder.captures, cancel)?;
        output.transfers.sort_unstable();
        self.output = Some(Box::new(output));
        Ok(())
    }
}

struct Builder<'a> {
    graph: Graph<'a>,
    slots: &'a [ValueType],
    starts: &'a [Option<usize>],
    incoming: Vec<Option<(Slot, usize)>>,
    captures: HashMap<usize, usize>,
    stack: Vec<(usize, usize)>,
    inputs: Vec<usize>,
    output: ScalarArguments,
}

impl Builder<'_> {
    fn capture(&mut self, at: usize) -> usize {
        *self.captures.entry(at).or_insert_with(|| {
            let Some(Slot::Scalar(src)) = self.graph.flow.operands.operations[at].reads[0] else {
                unreachable!("verified scalar move")
            };
            let id = self.output.types.len();
            self.output.types.push(self.slots[src as usize]);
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
                let parameter = self.output.types.len();
                self.output.types.push(self.output.types[first]);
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
