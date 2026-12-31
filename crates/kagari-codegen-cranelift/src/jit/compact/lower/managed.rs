//! Managed operations use the current frame's roots and scalar inputs.
//! Never retain a Runtime bank or heap interior pointer across a callback.

mod bulk;
mod numeric;
mod text;

use std::mem::offset_of;

use cranelift_codegen::ir::{self, InstBuilder, MemFlagsData, condcodes::IntCC, types};
use kagari_codegen::{
    compact::physical::{access, numeric::integer_pair},
    diagnostic::BackendCompileError,
};
use kagari_exec::{
    heap,
    jit::{
        CallArgs, ClosureInputs, InstalledOp, Intrinsic, JitBanks, JitSlot, JitVmCtx, NativeEffect,
        ScalarOperand, ScalarSnapshot, origins::Transition, preflight::Shape, text::LiteralSource,
    },
    layout::transport::ScalarGroup,
};

use super::{BodyLowering, Captures, Output, Root, abi, preflight::Inputs};
use crate::{
    internal_error,
    jit::compact::banks::{bank_word, offset},
};

impl BodyLowering<'_> {
    pub(super) fn bind_array_length(
        &mut self,
        root: u32,
        count: ScalarOperand,
    ) -> Result<(), BackendCompileError> {
        if !self.plan.direct_heap {
            return Ok(());
        }
        // The sole writer dominates each direct use. Re-executing the
        // constructor in a loop captures the new allocation's count.
        let length = match count {
            ScalarOperand::Slot(slot) => self.read_bits(slot)?,
            ScalarOperand::Immediate(n) => self.builder.ins().iconst(types::I64, i64::from(n)),
        };
        let count = self.builder.declare_var(types::I64);
        self.builder.def_var(count, length);
        let slot = self.flow.root(root)?;
        if self.array_lengths.insert(slot, count).is_some() {
            return Err(internal_error("invalid Compact array binding"));
        }
        Ok(())
    }

    /// Runtime consumes the window and publishes the resulting roots,
    /// including the parts array created by a fused concatenation.
    pub(super) fn window_effect(
        &mut self,
        pc: usize,
        args: CallArgs,
    ) -> Result<(), BackendCompileError> {
        self.prepare_outgoing()?;
        self.stage_sources(args)?;
        self.consumer_inputs(args.scalars)?;
        self.effect(pc, [None; 2], None)
    }

    /// A local operation leaves partially staged arguments live.
    pub(super) fn frame_effect(
        &mut self,
        pc: usize,
        inputs: [JitSlot; 3],
        output: JitSlot,
    ) -> Result<(), BackendCompileError> {
        let words = |slot| match slot {
            JitSlot::Scalar(id) => Some(ScalarGroup::One([id])),
            JitSlot::Group(ids, _) => Some(ids),
            JitSlot::Empty | JitSlot::Root(_) => None,
        };
        let mut reads = inputs.into_iter().filter_map(words);
        let inputs = [reads.next(), reads.next()];
        if reads.next().is_some() {
            return Err(internal_error("too many frame effect inputs"));
        }
        self.effect_words(pc, inputs, words(output))
    }

    pub(super) fn effect(
        &mut self,
        pc: usize,
        inputs: [Option<u32>; 2],
        output: Option<u32>,
    ) -> Result<(), BackendCompileError> {
        let word = |id| ScalarGroup::One([id]);
        self.effect_words(pc, inputs.map(|src| src.map(word)), output.map(word))
    }

    /// A helper borrows the existing live frame. Synchronize only the
    /// scalar slots consumed or defined by this exact verified operation.
    fn effect_words(
        &mut self,
        pc: usize,
        inputs: [Option<ScalarGroup<u32>>; 2],
        output: Option<ScalarGroup<u32>>,
    ) -> Result<(), BackendCompileError> {
        self.publish_roots(pc)?;
        self.effect_inputs(inputs)?;
        if output.is_some() && self.out.is_none() {
            self.reserve_scalars()?;
            let yes = self.builder.ins().iconst(types::I8, 1);
            self.builder.ins().store(
                MemFlagsData::trusted(),
                yes,
                self.vmctx,
                offset_of!(JitVmCtx, frame_output) as i32,
            );
        }
        let signature = self.site_callback();
        let origin = Transition::Effect(pc as u32);
        let word = self.builder.ins().iconst(self.pointer, pc as i64);
        let callback = self.header_word(self.vmctx, offset_of!(JitVmCtx, effect));
        let status = self.transfer(origin, signature, callback, &[self.runtime, word]);
        self.resume(pc, status)?;
        if let Some(ids) = output {
            self.flow.group_types(ids)?;
            let base = self.scalar_bank();
            for &dst in ids.as_slice() {
                let home = u32::from(self.flow.scalar_home(dst)?);
                let bits = self.builder.ins().load(
                    types::I64,
                    MemFlagsData::trusted(),
                    base,
                    offset(home, 8)?,
                );
                self.write_bits(dst, bits)?;
            }
        }
        Ok(())
    }

    pub(super) fn load_root(&mut self, id: u32) -> Result<ir::Value, BackendCompileError> {
        self.load_root_at(self.flow.root(id)?)
    }

    // Elided moves retain their source definitions. Materialized inputs
    // live in the user window, which may also be a verified local range.
    pub(super) fn root_input_home(
        &self,
        args: CallArgs,
        index: u16,
    ) -> Result<u32, BackendCompileError> {
        if !args.deferred {
            return Ok(u32::from(args.ref_base) + u32::from(index));
        }
        let &id = args
            .root_values(&self.flow.body.ssa.operands)
            .get(usize::from(index))
            .ok_or_else(|| internal_error("unknown root operand"))?;
        self.flow.root(id)
    }

    pub(super) fn root_input(
        &mut self,
        args: CallArgs,
        index: u16,
    ) -> Result<ir::Value, BackendCompileError> {
        self.load_root_at(self.root_input_home(args, index)?)
    }

    pub(super) fn load_root_at(&mut self, src: u32) -> Result<ir::Value, BackendCompileError> {
        match self.root_bindings.get(src as usize) {
            Some(&Root::Capture(base)) => return bank_word(&mut self.builder, base, src),
            Some(&Root::Input(value)) => return Ok(value),
            Some(&Root::Local(var)) => return Ok(self.builder.use_var(var)),
            Some(Root::Bank) | None => {}
        }
        if self.root_base.is_none() {
            return Err(internal_error("unknown leaf root"));
        }
        let roots = self.roots();
        bank_word(&mut self.builder, roots, src)
    }

    fn scalar_input(
        &self,
        snapshot: ScalarSnapshot,
        index: u16,
    ) -> Result<usize, BackendCompileError> {
        self.arguments(snapshot)?
            .nth(usize::from(index))
            .ok_or_else(|| internal_error("unknown managed scalar operand"))
    }

    pub(super) fn store_root(
        &mut self,
        id: u32,
        value: ir::Value,
    ) -> Result<(), BackendCompileError> {
        self.store_root_at(self.flow.root(id)?, value)
    }

    fn store_root_at(&mut self, dst: u32, value: ir::Value) -> Result<(), BackendCompileError> {
        if let Some(&Root::Local(var)) = self.root_bindings.get(dst as usize) {
            self.builder.def_var(var, value);
            return Ok(());
        }
        if self.root_base.is_none() {
            return Err(internal_error("unknown leaf root"));
        }
        let roots = self.roots();
        self.store_word(roots, dst, value)
    }

    pub(super) fn store_word(
        &mut self,
        bank: ir::Value,
        dst: u32,
        value: ir::Value,
    ) -> Result<(), BackendCompileError> {
        self.builder.ins().store(
            MemFlagsData::trusted(),
            value,
            bank,
            offset(dst, self.pointer.bytes())?,
        );
        Ok(())
    }

    pub(super) fn static_root(
        &mut self,
        pc: usize,
        slot: Option<u32>,
        dst: u32,
    ) -> Result<(), BackendCompileError> {
        let Some(slot) = slot else {
            self.prepare_outgoing()?;
            return self.effect(pc, [None; 2], None);
        };
        let miss = self.miss_block();
        let base = self.header_word(self.runtime, offset_of!(JitBanks, static_roots));
        let value = bank_word(&mut self.builder, base, slot)?;
        // A ready value may be an immediate enum. Cold, initializing and
        // failed cells all retain null and need the original effect.
        let ready = self.builder.ins().icmp_imm_u(IntCC::NotEqual, value, 0);
        self.require(ready, miss);
        self.store_root(dst, value)?;
        self.recover(miss, |this| this.effect(pc, [None, None], None))
    }

    pub(super) fn literal(
        &mut self,
        pc: usize,
        dst: u32,
        source: LiteralSource,
    ) -> Result<(), BackendCompileError> {
        let index = match source {
            LiteralSource::Static(address) => {
                if matches!(self.output, Output::Standalone) || address == 0 {
                    return Err(internal_error("invalid process-local literal"));
                }
                let value = self.builder.ins().iconst(self.pointer, address as i64);
                return self.store_root(dst, value);
            }
            LiteralSource::Table(index) => index,
        };
        if !self.plan.direct_heap {
            self.prepare_outgoing()?;
            return self.effect(pc, [None; 2], None);
        }
        let attached = self
            .attached
            .ok_or_else(|| internal_error("missing literal owner"))?;
        let base = self.builder.use_var(attached);
        let miss = self.miss_block();
        let ready = self.builder.ins().icmp_imm_u(IntCC::NotEqual, base, 0);
        self.require(ready, miss);
        let value = self.builder.ins().load(
            self.pointer,
            MemFlagsData::trusted(),
            base,
            offset(index, 16)? + 8,
        );
        self.store_root(dst, value)?;
        self.recover(miss, |this| {
            this.effect(pc, [None; 2], None)?;
            // The callback already wrote and rooted the result. Retain only
            // the pinned immutable rows, never an address in a renewed bank.
            let base = this.header_word(this.runtime, offset_of!(JitBanks, literal_base));
            this.builder.def_var(attached, base);
            Ok(())
        })
    }

    pub(super) fn copy_root(&mut self, dst: u32, src: u32) -> Result<(), BackendCompileError> {
        let value = self.load_root(src)?;
        self.store_root(dst, value)?;
        if let Some(fields) = self.flow.immediate(src) {
            self.flow.bind_immediate(dst, fields);
        }
        Ok(())
    }

    pub(super) fn stage_copy(&mut self, dst: u32, src: u32) -> Result<(), BackendCompileError> {
        let value = self.load_root(src)?;
        self.stage_root(dst)?;
        self.store_root_at(dst, value)
    }
}

impl BodyLowering<'_> {
    pub(super) fn require(&mut self, condition: ir::Value, miss: ir::Block) {
        let next = self.continuation();
        self.builder.ins().brif(condition, next, &[], miss, &[]);
        self.enter_local(next);
    }

    pub(super) fn write_bits(
        &mut self,
        dst: u32,
        bits: ir::Value,
    ) -> Result<(), BackendCompileError> {
        let (ty, _) = self.flow.value(dst)?;
        let value = abi::unpack_scalar(&mut self.builder, ty, bits)?;
        self.write(dst, ty, value)
    }

    pub(super) fn read_bits(&mut self, src: u32) -> Result<ir::Value, BackendCompileError> {
        let (ty, value) = self.read(src)?;
        Ok(self.pack_scalar(ty, value))
    }

    /// A verified interface box and a closure have immutable argument
    /// words after their header. The owner stays rooted during the read.
    pub(super) fn prefix_word(&mut self, owner: ir::Value, index: u16) -> ir::Value {
        self.builder.ins().load(
            types::I64,
            MemFlagsData::trusted(),
            owner,
            heap::HEADER + 8 * i32::from(index),
        )
    }

    /// A unique generated constructor or a successful current-image
    /// dispatch fixes the capture counts. The live object can change
    /// on every backedge, even when the target remains the same.
    pub(super) fn captures(
        &mut self,
        inputs: Option<ClosureInputs>,
    ) -> Result<Captures, BackendCompileError> {
        let Some(inputs) = inputs else {
            return Ok(Captures::default());
        };
        let refs = inputs.refs;
        let end = refs
            .checked_add(inputs.scalars)
            .ok_or_else(|| internal_error("invalid closure extent"))?;
        if end == 0 {
            return Ok(Captures::default());
        }
        let ptr = self.load_root(inputs.receiver)?;
        let mut load = |i| self.prefix_word(ptr, i);
        Ok(Captures {
            refs: (0..refs).map(&mut load).collect(),
            scalars: (refs..end).map(load).collect(),
        })
    }

    pub(super) fn no_host_handles(&mut self) -> ir::Value {
        self.builder.ins().load(
            types::I8,
            MemFlagsData::trusted(),
            self.vmctx,
            offset_of!(JitVmCtx, no_host_handles) as i32,
        )
    }

    pub(super) fn require_no_host_handles(&mut self, miss: ir::Block) {
        let absent = self.no_host_handles();
        self.require(absent, miss);
    }

    pub(super) fn primitive(
        &mut self,
        pc: usize,
        kind: &InstalledOp,
        mut args: CallArgs,
        result: JitSlot,
    ) -> Result<(), BackendCompileError> {
        let guarded = kind.effect() == NativeEffect::Runtime;
        if !guarded && !self.plan.installed {
            // A general entry cannot assume the installed operation.
            self.prepare_outgoing()?;
            return self.replay(pc, args, result, false, self.cancel);
        }
        self.poll_call(pc)?;
        if let (InstalledOp::Intrinsic(op), JitSlot::Scalar(dst)) = (kind, result) {
            self.intrinsic(pc, *op, args, dst)?;
            return self.retire_staged();
        }
        if let InstalledOp::IntegerPair { contract, some } = kind {
            integer_pair(self, *contract, *some, args.scalars, result)?;
            return self.retire_staged();
        }
        if let InstalledOp::CopyRange { element, within } = kind {
            self.copy_range(pc, args, *element, *within)?;
            return self.retire_staged();
        }
        let receiver = u32::from(args.ref_base);
        if matches!(kind, InstalledOp::StringSlice) {
            self.stage_constructor(&mut args)?;
        }
        // A Native leaf borrows the real bank on both hit and miss.
        // Stage once and retire that prefix on a successful private return.
        if matches!(kind, InstalledOp::UnitLeaf(_)) && args.deferred {
            for (i, &src) in args
                .root_values(&self.flow.body.ssa.operands)
                .iter()
                .enumerate()
            {
                self.stage_copy(receiver + i as u32, src)?;
            }
            args.deferred = false;
        }
        let miss = guarded.then(|| self.miss_block());
        if let Some(miss) = miss
            && !self.plan.installed
        {
            self.require_current(miss)?;
        }
        match (kind, result) {
            (InstalledOp::StringSlice, JitSlot::Root(dst)) => {
                self.short_slice(pc, args, dst, miss.expect("slice can miss"))?
            }
            (InstalledOp::StringCompare(words), JitSlot::Root(dst)) => {
                self.compare_text(args, dst, *words, miss.expect("comparison can miss"))?
            }
            (InstalledOp::NewBuffer(kind), JitSlot::Root(dst)) => {
                let miss = miss.expect("constructor can miss");
                let leaf = self.header_word(self.vmctx, offset_of!(JitVmCtx, new_buffer));
                self.require(leaf, miss);
                let count = self.argument_bits(self.scalar_input(args.scalars, 0)?)?;
                let claim = self.preflight(
                    pc,
                    Inputs::Window(args),
                    (Shape::Buffer, *kind, count),
                    miss,
                )?;
                let kind = self.builder.ins().iconst(types::I16, *kind as i64);
                let sig = abi::import_callback(
                    self.module,
                    &mut self.builder,
                    [self.pointer, types::I16, types::I64],
                    self.pointer,
                );
                let result = self.invoke(sig, leaf, &[self.runtime, kind, count]);
                self.require(result, claim.miss);
                self.store_root(dst, result)?;
                self.finish_claim(claim)?;
            }
            (InstalledOp::UnitLeaf(slot), JitSlot::Empty) => {
                self.unit_leaf(*slot, args, miss.expect("leaf can miss"))?;
            }
            _ => access::buffer(
                self,
                pc,
                kind,
                args,
                result,
                miss,
                Self::require_no_host_handles,
            )?,
        }
        self.retire_staged()?;
        if let Some(miss) = miss {
            self.recover(miss, |this| {
                if matches!(kind, InstalledOp::NewBuffer(_)) {
                    this.uncovered_claim();
                }
                this.replay(pc, args, result, false, this.cancel)
            })?;
        }
        Ok(())
    }

    fn intrinsic(
        &mut self,
        pc: usize,
        op: Intrinsic,
        args: CallArgs,
        dst: u32,
    ) -> Result<(), BackendCompileError> {
        match op {
            Intrinsic::Scalar(leaf) => self.installed_scalar(leaf, args, dst)?,
            Intrinsic::Numeric(method) => self.numeric(pc, method, args.scalars, dst)?,
            Intrinsic::Text(query) => self.text_query(pc, query, args, dst)?,
            Intrinsic::Character(query) => self.char_query(query, args, dst)?,
            Intrinsic::Length => {
                let home = self.root_input_home(args, 0)?;
                let value = if let Some(&count) = self.array_lengths.get(&home) {
                    self.builder.use_var(count)
                } else {
                    let ptr = self.load_root_at(home)?;
                    access::length(self, ptr)
                };
                self.write_bits(dst, value)?;
            }
        }
        Ok(())
    }

    fn unit_leaf(
        &mut self,
        slot: u32,
        args: CallArgs,
        miss: ir::Block,
    ) -> Result<(), BackendCompileError> {
        let receiver = u32::from(args.ref_base);
        // This noncollecting borrow keeps all SSA inputs live on a miss.
        let leaf = self.header_word(self.vmctx, offset_of!(JitVmCtx, unit_leaf));
        self.require(leaf, miss);
        let scalars = self.spill_window(args.scalars)?;
        let base = self.roots();
        let refs = self.builder.ins().iadd_imm_s(base, i64::from(receiver) * 8);

        let sig = abi::import_callback(
            self.module,
            &mut self.builder,
            [
                self.pointer,
                types::I32,
                self.pointer,
                self.pointer,
                self.pointer,
            ],
            types::I32,
        );
        let target = self.builder.ins().iconst(types::I32, i64::from(slot));
        let committed = self.invoke(
            sig,
            leaf,
            &[self.runtime, target, refs, scalars, self.guard_floor],
        );
        self.require(committed, miss);
        Ok(())
    }

    pub(super) fn equal(
        &mut self,
        pc: usize,
        dst: u32,
        [left, right]: [u32; 2],
        text: bool,
        invert: bool,
    ) -> Result<(), BackendCompileError> {
        if !self.plan.direct_heap {
            self.prepare_outgoing()?;
            return self.effect(pc, [None; 2], Some(dst));
        }
        let a = self.load_root(left)?;
        let b = self.load_root(right)?;
        let (same, miss) = if text {
            let miss = self.miss_block();
            (self.text_equal(a, b, miss), Some(miss))
        } else {
            (self.builder.ins().icmp(IntCC::Equal, a, b), None)
        };
        let value = if invert {
            self.builder.ins().icmp_imm_u(IntCC::Equal, same, 0)
        } else {
            same
        };
        let wide = self.builder.ins().uextend(types::I64, value);
        self.write_bits(dst, wide)?;
        if let Some(miss) = miss {
            self.recover(miss, |this| this.effect(pc, [None, None], Some(dst)))?;
        }
        Ok(())
    }
}
