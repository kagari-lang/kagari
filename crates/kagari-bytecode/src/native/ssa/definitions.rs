//! Assign local definitions in evaluation order. An outgoing
//! move is an alias, including when an intervening write changes its home.
//! Only reads reaching the start of a block need predecessor resolution.

use super::{Bindings, check, joins};
use crate::{
    native::scalar::ProjectionError,
    verify::{
        flow::VerifiedFlow,
        operands::{Slot, WindowRange},
    },
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::jit::{
    CallArgs, Home, JitBlock, JitInstruction, NativeSsa, ScalarSnapshot, ScalarTerminator,
    rename::{self, Rename},
};
use std::ops::Range;

pub(in crate::native) struct Definitions {
    homes: Vec<Home>,
    operands: Vec<u32>,
    block: u32,
    bindings: Bindings,
}

/// The root operand range is freshly zeroed. Use it to mark each
/// destination once before filling it with the reaching definitions.
/// An intervening operation or a repeated destination needs real staging.
fn defer_roots(
    block: &mut Vec<JitInstruction>,
    base: u16,
    slots: &mut [u32],
    cancel: &CancellationToken,
) -> Result<bool, ProjectionError> {
    if slots.is_empty() || slots.len() > block.len() {
        return Ok(false);
    }
    for op in &block[block.len() - slots.len()..] {
        check(cancel)?;
        let JitInstruction::StageRoot { dst, .. } = op else {
            return Ok(false);
        };
        let offset = dst.wrapping_sub(u32::from(base));
        let Some(mark) = slots.get_mut(offset as usize) else {
            return Ok(false);
        };
        if *mark != 0 {
            return Ok(false);
        }
        *mark = 1;
    }
    block.truncate(block.len() - slots.len());
    Ok(true)
}

impl Definitions {
    pub(in crate::native) fn new(
        flow: &VerifiedFlow,
        scalars: usize,
        roots: usize,
        outgoing_scalars: usize,
    ) -> Self {
        let [root_inputs, scalar_inputs] = flow.inputs;
        let homes = (0..scalar_inputs)
            .map(|id| Home::Scalar(id as u16))
            .chain((0..root_inputs).map(|id| Home::Root(id as u16)))
            .collect();
        Self {
            homes,
            operands: Vec::new(),
            block: 0,
            bindings: Bindings::new(flow, scalars, roots, outgoing_scalars),
        }
    }

    pub(in crate::native) fn enter(&mut self, block: usize) {
        self.block = block as u32;
    }

    fn allocate(&mut self, home: Home) -> u32 {
        let id = self.homes.len() as u32;
        self.homes.push(home);
        id
    }

    /// Both banks capture a definition. Only roots require publication
    /// before an intervening instruction can enter the collector.
    pub(in crate::native) fn stage(&mut self, dst: Slot, src: Slot) -> Option<JitInstruction> {
        let src = self.bindings.read(self.block, self.bindings.local(src));
        self.bindings
            .define(self.block, self.bindings.window(dst), src);
        match dst {
            Slot::Scalar(_) => None,
            Slot::Root(offset) => {
                let locals = self.bindings.locals - self.bindings.scalars;
                Some(JitInstruction::StageRoot {
                    dst: locals as u32 + u32::from(offset),
                    src,
                })
            }
        }
    }

    /// A scalarized constructor reads the definition saved by the move,
    /// not the current value of its source home. Only the destination
    /// needs renaming here. Join resolution still visits both names.
    pub(in crate::native) fn copy_staged_scalar(
        &mut self,
        mut dst: u32,
        offset: u16,
    ) -> JitInstruction {
        let pos = self.bindings.window(Slot::Scalar(offset));
        let src = self.bindings.read(self.block, pos);
        self.write(&mut dst);
        JitInstruction::Copy { dst, src }
    }

    /// Reuse the renamed source of an adjacent, elided root stage.
    pub(in crate::native) fn copy_staged_root(&mut self, mut dst: u32, src: u32) -> JitInstruction {
        self.write_root(&mut dst);
        JitInstruction::CopyRoot { dst, src }
    }

    pub(in crate::native) fn local_refs(
        &mut self,
        range: Range<u16>,
        cancel: &CancellationToken,
    ) -> Result<CallArgs, ProjectionError> {
        let first = self.operands.len() as u32;
        let args = CallArgs {
            deferred: false,
            ref_base: range.start,
            roots: range.end - range.start,
            scalars: ScalarSnapshot {
                first,
                ..ScalarSnapshot::default()
            },
        };
        for slot in range {
            check(cancel)?;
            let pos = self.bindings.local(Slot::Root(slot));
            self.operands.push(self.bindings.read(self.block, pos));
        }
        Ok(args)
    }

    pub(in crate::native) fn local_pairs(
        &mut self,
        base: u16,
        elements: u32,
        cancel: &CancellationToken,
    ) -> Result<CallArgs, ProjectionError> {
        let count = u16::try_from(elements * 2).expect("verified scalar bank");
        let first = self.operands.len() as u32;
        for offset in 0..count {
            check(cancel)?;
            let pos = self.bindings.local(Slot::Scalar(base + offset));
            self.operands.push(self.bindings.read(self.block, pos));
        }
        Ok(CallArgs {
            scalars: ScalarSnapshot { first, base, count },
            ..CallArgs::default()
        })
    }

    pub(in crate::native) fn consume(
        &mut self,
        block: &mut Vec<JitInstruction>,
        window: &WindowRange,
        inputs: impl ExactSizeIterator<Item = Slot>,
        cancel: &CancellationToken,
    ) -> Result<CallArgs, ProjectionError> {
        let first = self.operands.len() as u32;
        let [ref_base, base] = window.bases;
        let [roots, count] = window.counts;
        // Declarations may interleave banks. Advance each independently,
        // preserving the already evaluated values even after local writes.
        let mut scalar = first as usize;
        let mut root = scalar + usize::from(count);
        self.operands.resize(scalar + inputs.len(), 0);
        let deferred = defer_roots(block, ref_base, &mut self.operands[root..], cancel)?;
        for slot in inputs {
            check(cancel)?;
            let next = match slot {
                Slot::Scalar(_) => &mut scalar,
                Slot::Root(_) => &mut root,
            };
            let pos = self.bindings.window(slot);
            self.operands[*next] = self.bindings.read(self.block, pos);
            *next += 1;
        }
        Ok(CallArgs {
            deferred,
            ref_base,
            roots,
            scalars: ScalarSnapshot { first, base, count },
        })
    }

    pub(in crate::native) fn instruction(&mut self, op: &mut JitInstruction) {
        rename::instruction(op, self);
    }

    pub(in crate::native) fn terminator(&mut self, op: &mut ScalarTerminator) {
        rename::terminator(op, self);
    }

    /// Seal the native input and release all resolution scratch before
    /// running analyses on the finished graph.
    pub(in crate::native) fn finish(
        mut self,
        blocks: &mut [JitBlock],
        cancel: &CancellationToken,
    ) -> Result<NativeSsa, ProjectionError> {
        let joins = if self.bindings.reads.is_empty() {
            Box::default()
        } else {
            let mut joins = joins::resolve(blocks, &mut self.homes, &self.bindings, cancel)?;
            for block in blocks {
                check(cancel)?;
                for op in &mut block.instructions {
                    check(cancel)?;
                    rename::instruction(op, &mut joins);
                }
                rename::terminator(&mut block.terminator, &mut joins);
            }
            for id in &mut self.operands {
                check(cancel)?;
                joins.read(id);
            }
            joins.pool.into_boxed_slice()
        };
        Ok(NativeSsa {
            origin: None,
            working: Default::default(),
            applications: Default::default(),
            local_roots: None,
            homes: self.homes.into_boxed_slice(),
            operands: self.operands.into_boxed_slice(),
            joins,
        })
    }
}

impl Rename for Definitions {
    fn read(&mut self, slot: &mut u32) {
        *slot = self.bindings.read(self.block, *slot as usize);
    }

    fn root(&mut self, slot: &mut u32) {
        *slot = self
            .bindings
            .read(self.block, self.bindings.scalars + *slot as usize);
    }

    fn write(&mut self, slot: &mut u32) {
        let pos = *slot as usize;
        *slot = self.allocate(Home::Scalar(*slot as u16));
        self.bindings.define(self.block, pos, *slot);
    }

    fn write_root(&mut self, slot: &mut u32) {
        let pos = self.bindings.scalars + *slot as usize;
        *slot = self.allocate(Home::Root(*slot as u16));
        self.bindings.define(self.block, pos, *slot);
    }

    fn selected(&mut self, slot: &mut u32) {
        *slot = self.allocate(Home::Scalar(*slot as u16));
    }

    fn forwarded(&mut self, _: &mut u32) {}
}
