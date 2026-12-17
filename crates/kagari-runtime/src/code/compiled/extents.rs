//! Post-link length proofs for sealed array and Buffer operations.
//! Successful constructors establish the evaluated count. A full copy
//! transfers that count to an independent owner, including across blocks.

use std::collections::HashMap;

use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    declarations::native::BufferMethod,
    jit::{CallSite, JitBlock, JitInstruction, JitSlot, NativeSsa, ScalarOperand},
};

use crate::{
    code::{LinkError, poll},
    native::{
        array::{ArrayOperation, PreparedArray, PreparedBuffer},
        binding::NativeInvoker,
    },
};

struct Binding {
    block: usize,
    after: usize,
    root: u32,
    length: Option<ScalarOperand>,
}

pub(super) struct Extents<'a> {
    ssa: &'a NativeSsa,
    inputs: usize,
    pending: Vec<Binding>,
    // Exact source definition -> indices of the copies it feeds.
    copies: HashMap<u32, Vec<usize>>,
}

impl<'a> Extents<'a> {
    pub(super) fn new(ssa: &'a NativeSsa, inputs: usize) -> Self {
        Self {
            ssa,
            inputs,
            pending: Vec::new(),
            copies: HashMap::new(),
        }
    }

    // Run before selecting a leaf. A surviving Native call still owns
    // all allocation, cancellation, callback and failure behavior.
    pub(super) fn record(
        &mut self,
        block: usize,
        after: usize,
        site: CallSite,
        invoker: &NativeInvoker,
    ) {
        let JitSlot::Root(root) = site.result else {
            return;
        };
        if self.ssa.unique_root(self.inputs, root).is_none() {
            return;
        }
        let args = site.args;
        let length = match invoker {
            NativeInvoker::Buffer(PreparedBuffer {
                operation: BufferMethod::New | BufferMethod::ToArray,
                ..
            })
            | NativeInvoker::Array(PreparedArray {
                operation: ArrayOperation::FromFn,
                ..
            }) => Some(ScalarOperand::Slot(
                self.ssa.operands[args.scalars.first as usize],
            )),
            NativeInvoker::Array(PreparedArray {
                operation: ArrayOperation::Copy,
                ..
            }) => {
                let &[source] = args.deferred_roots(&self.ssa.operands) else {
                    return;
                };
                self.copies
                    .entry(source)
                    .or_default()
                    .push(self.pending.len());
                None
            }
            _ => return,
        };
        self.pending.push(Binding {
            block,
            after,
            root,
            length,
        });
    }

    fn resolve(
        &mut self,
        blocks: &[JitBlock],
        cancel: &CancellationToken,
    ) -> Result<(), LinkError> {
        let mut work = Vec::new();
        for block in blocks {
            for op in &block.instructions {
                poll(cancel)?;
                if let JitInstruction::BindArrayLength { root, length } = *op {
                    work.push((root, length));
                }
            }
        }
        for binding in &self.pending {
            poll(cancel)?;
            if let Some(count) = binding.length {
                work.push((binding.root, count));
            }
        }
        while let Some((source, count)) = work.pop() {
            poll(cancel)?;
            if let Some(indices) = self.copies.remove(&source) {
                for index in indices {
                    poll(cancel)?;
                    let binding = &mut self.pending[index];
                    binding.length = Some(count);
                    work.push((binding.root, count));
                }
            }
        }
        Ok(())
    }

    // Specialization visits blocks and instructions in reverse. Merge
    // resolved bindings once, in execution order, after the original PC.
    pub(super) fn apply(
        mut self,
        blocks: &mut [JitBlock],
        cancel: &CancellationToken,
    ) -> Result<(), LinkError> {
        if !self.copies.is_empty() {
            self.resolve(blocks, cancel)?;
        }
        self.pending.retain(|binding| binding.length.is_some());
        for group in self.pending.chunk_by(|a, b| a.block == b.block) {
            let ops = &mut blocks[group[0].block].instructions;
            let mut out = Vec::with_capacity(ops.len() + group.len());
            let mut bindings = group.iter().rev().peekable();
            for (i, op) in ops.drain(..).enumerate() {
                poll(cancel)?;
                out.push(op);
                if let Some(next) = bindings.next_if(|binding| binding.after == i + 1) {
                    out.push(JitInstruction::BindArrayLength {
                        root: next.root,
                        length: next.length.unwrap(),
                    });
                }
            }
            debug_assert!(bindings.next().is_none());
            *ops = out;
        }
        Ok(())
    }
}
