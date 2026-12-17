//! Short, non-collecting accesses to admitted Runtime banks.
//! Never retain a bank base or interior pointer across a stateful callback.
mod enumeration;
mod substitute;

use std::mem::offset_of;

use cranelift_codegen::ir::{self, InstBuilder, MemFlagsData, condcodes::IntCC, types};
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_exec::{
    abi::representation::{ValueType, builtin_representation},
    heap::{self, ArrayKind},
    jit::{
        ArrayBounds, CallArgs, ClosureInputs, FieldLayout, FieldShape, InstalledOp, Intrinsic,
        JitBanks, JitSlot, JitTrap, JitVmCtx, NativeEffect, ScalarOperand, ScalarSnapshot,
        Transfer, origins::Transition,
    },
    layout::{
        storage::ArrayStorage,
        transport::{GroupLayout, ScalarGroup},
    },
    numeric_exec::payload::operation::FloatType,
};

use super::{BodyLowering, Captures, Exit, Expansion, Guard, Root, abi, invariants::Load};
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
        if self.region.is_some() || self.array_lengths.insert(slot, count).is_some() {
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
        self.prepare_outgoing()?;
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
        debug_assert!(self.region.is_none());
        self.publish_roots(pc)?;
        self.effect_inputs(inputs)?;
        let signature = self.site_callback();
        let origin = Transition::Effect(pc as u32);
        let word = self.builder.ins().iconst(self.pointer, pc as i64);
        let callback = self.header_word(self.vmctx, offset_of!(JitVmCtx, effect));
        let status = self.transfer(origin, signature, callback, &[self.runtime, word]);
        self.resume(pc, status)?;
        if let Some(ids) = output {
            // A successful stateful helper has published every pending frame.
            self.flow.group_types(ids)?;
            let base = self.physical_scalars();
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
    fn root_input_home(&self, args: CallArgs, index: u16) -> Result<u32, BackendCompileError> {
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

    fn private_roots(&self) -> bool {
        self.region.is_some() || self.root_base.is_none()
    }

    pub(super) fn load_root_at(&mut self, src: u32) -> Result<ir::Value, BackendCompileError> {
        match self.root_bindings.get(src as usize) {
            Some(&Root::Capture(base)) => return bank_word(&mut self.builder, base, src),
            Some(&Root::Input(value)) => return Ok(value),
            Some(&Root::Local(var)) => return Ok(self.builder.use_var(var)),
            Some(Root::Fields(_)) => return Err(internal_error("escaped scalarized object")),
            Some(Root::Bank) | None => {}
        }
        if self.private_roots() {
            return Err(internal_error("unknown private root"));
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
        if matches!(self.root_bindings.get(dst as usize), Some(Root::Fields(_))) {
            return Err(internal_error("overwritten scalarized object"));
        }
        if let Some(&Root::Local(var)) = self.root_bindings.get(dst as usize) {
            self.builder.def_var(var, value);
            if self.region.is_some() {
                // The same typed parameter may now name a different fixed array.
                if let Some(&count) = self.array_lengths.get(&dst) {
                    let length = self.physical_length(value, None);
                    self.builder.def_var(count, length);
                }
            }
            return Ok(());
        }
        if self.private_roots() {
            return Err(internal_error("unknown private root"));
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
        index: u32,
    ) -> Result<(), BackendCompileError> {
        if !self.plan.direct_heap {
            self.prepare_outgoing()?;
            return self.effect(pc, [None; 2], None);
        }
        let base = self.header_word(self.vmctx, offset_of!(JitVmCtx, constants));
        let value = self.builder.ins().load(
            self.pointer,
            MemFlagsData::trusted(),
            base,
            offset(index, 16)? + 8,
        );
        self.store_root(dst, value)
    }

    pub(super) fn copy_root(&mut self, dst: u32, src: u32) -> Result<(), BackendCompileError> {
        let value = self.load_root(src)?;
        self.store_root(dst, value)?;
        self.flow.inherit_admission(dst, src);
        if let Some(&value) = self.flow.enums.get(&src) {
            self.flow.enums.insert(dst, value);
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
        let next = self.builder.create_block();
        self.builder.ins().brif(condition, next, &[], miss, &[]);
        self.builder.switch_to_block(next);
    }

    fn require_object(&mut self, ptr: ir::Value, miss: ir::Block) {
        let live = self.builder.ins().icmp_imm_u(IntCC::NotEqual, ptr, 0);
        let low = self.builder.ins().band_imm_s(ptr, heap::INLINE as i64);
        let even = self.builder.ins().icmp_imm_u(IntCC::Equal, low, 0);
        let object = self.builder.ins().band(live, even);
        self.require(object, miss);
    }

    fn access_effect(
        &mut self,
        pc: usize,
        index: Option<u32>,
        transfer: Transfer,
    ) -> Result<(), BackendCompileError> {
        let (input, output) = match transfer {
            Transfer::WriteScalar(src) => (Some(ScalarGroup::One([src])), None),
            Transfer::ReadScalar(dst) => (None, Some(ScalarGroup::One([dst]))),
            Transfer::WriteGroup(src) => (Some(src), None),
            Transfer::ReadGroup(dst) => (None, Some(dst)),
            Transfer::ReadRoot(_) | Transfer::WriteRoot(_) => (None, None),
        };
        self.effect_words(pc, [index.map(|id| ScalarGroup::One([id])), input], output)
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

    fn field_load(
        &mut self,
        shape: FieldShape,
        ptr: ir::Value,
        offset: i32,
        admitted: Option<ir::Block>,
    ) -> ir::Value {
        if matches!(shape, FieldShape::Variant(_)) {
            return self.payload_load(types::I64, ptr, offset);
        }
        let value = self.managed_load(types::I64, ptr, offset, admitted, shape.stable());
        if shape.stable() {
            value
        } else {
            self.forward_payload(value, ptr, offset)
        }
    }

    fn managed_load(
        &mut self,
        ty: ir::Type,
        ptr: ir::Value,
        offset: i32,
        admitted: Option<ir::Block>,
        stable: bool,
    ) -> ir::Value {
        let value = self
            .builder
            .ins()
            .load(ty, MemFlagsData::trusted(), ptr, offset);
        if let Some(loads) = &mut self.loop_loads {
            loads.push(Load {
                inst: self.builder.func.dfg.value_def(value).unwrap_inst(),
                stable,
                admitted,
            });
        }
        value
    }

    pub(super) fn field(
        &mut self,
        pc: usize,
        receiver: u32,
        layout: FieldLayout,
        transfer: Transfer,
    ) -> Result<(), BackendCompileError> {
        if !self.plan.direct_heap {
            self.prepare_outgoing()?;
            return self.access_effect(pc, None, transfer);
        }
        let index = field_index(layout, transfer)?;
        if let Transfer::ReadGroup(words) | Transfer::WriteGroup(words) = transfer {
            self.flow.group_types(words)?;
        }
        if let Some(group) = self.field_group(receiver)? {
            let var = self.fields[group][index as usize];
            return match transfer {
                Transfer::ReadRoot(dst) => {
                    let value = self.builder.use_var(var);
                    self.flow.inherit_admission(dst, receiver);
                    self.store_root(dst, value)
                }
                Transfer::ReadScalar(dst) => {
                    let bits = self.builder.use_var(var);
                    self.write_bits(dst, bits)
                }
                Transfer::WriteScalar(src) => {
                    let bits = self.read_bits(src)?;
                    self.builder.def_var(var, bits);
                    Ok(())
                }
                Transfer::WriteRoot(_) => {
                    Err(internal_error("unexpected scalarized reference store"))
                }
                Transfer::ReadGroup(_) | Transfer::WriteGroup(_) => {
                    Err(internal_error("grouped transfer on a scalarized field"))
                }
            };
        }
        let offset = heap::HEADER + 8 * index;
        let ptr = self.load_root(receiver)?;
        let admitted = self.flow.admission(receiver);
        let miss = self.variant_guard(ptr, layout);
        match transfer {
            Transfer::WriteRoot(src) => {
                let child = self.load_root(src)?;
                self.payload_store(ptr, offset, child);
            }
            Transfer::ReadRoot(dst) => {
                let value = self.field_load(layout.shape, ptr, offset, admitted);
                self.store_root(dst, value)?;
                if layout.shape.stable() {
                    self.flow.inherit_admission(dst, receiver);
                }
            }
            Transfer::ReadScalar(dst) => {
                let bits = self.field_load(layout.shape, ptr, offset, admitted);
                self.write_bits(dst, bits)?;
            }
            Transfer::WriteScalar(src) => {
                let bits = self.read_bits(src)?;
                self.payload_store(ptr, offset, bits);
            }
            Transfer::ReadGroup(words) => {
                for (i, &dst) in words.as_slice().iter().enumerate() {
                    let bits = self.field_load(layout.shape, ptr, offset + 8 * i as i32, admitted);
                    self.write_bits(dst, bits)?;
                }
            }
            Transfer::WriteGroup(words) => {
                for (i, &src) in words.as_slice().iter().enumerate() {
                    let bits = self.read_bits(src)?;
                    self.payload_store(ptr, offset + 8 * i as i32, bits);
                }
            }
        }
        if let Some(miss) = miss {
            self.recover(miss, |this| this.access_effect(pc, None, transfer))?;
        }
        Ok(())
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

    fn variant_guard(&mut self, ptr: ir::Value, layout: FieldLayout) -> Option<ir::Block> {
        let FieldShape::Variant(tag) = layout.shape else {
            return None;
        };
        let miss = self.miss_block();
        self.require_object(ptr, miss);
        let header = self
            .builder
            .ins()
            .load(types::I64, MemFlagsData::new(), ptr, 0);
        let mask = !0xff_i64 | i64::from(heap::STRUCT | heap::TUPLE);
        let expected = (i64::from(layout.refs) << 32)
            | (i64::from(layout.scalars) << 48)
            | (i64::from(heap::FIELDS) << 8)
            | (i64::from(tag) << 16);
        let shape = self.builder.ins().band_imm_s(header, mask);
        let valid = self.builder.ins().icmp_imm_s(IntCC::Equal, shape, expected);
        self.require(valid, miss);
        Some(miss)
    }
}

fn displacement(layout: FieldLayout, transfer: Transfer) -> Result<i32, BackendCompileError> {
    Ok(heap::HEADER + 8 * field_index(layout, transfer)?)
}

fn field_index(layout: FieldLayout, transfer: Transfer) -> Result<i32, BackendCompileError> {
    layout
        .word(transfer)
        .ok_or_else(|| internal_error("invalid managed field transfer"))
}

impl BodyLowering<'_> {
    pub(super) fn array(
        &mut self,
        pc: usize,
        receiver: u32,
        index: u32,
        storage: ArrayStorage,
        transfer: Transfer,
        bounds: ArrayBounds,
    ) -> Result<(), BackendCompileError> {
        if !transfer.matches_array(storage) {
            return Err(internal_error("invalid managed array transfer"));
        }
        if let Transfer::ReadGroup(ids) | Transfer::WriteGroup(ids) = transfer {
            let ScalarGroup::Two(pair) = ids else {
                return Err(internal_error("invalid array width"));
            };
            self.check_wide_array(storage, pair)?;
        }
        if !self.plan.direct_heap {
            self.prepare_outgoing()?;
            return self.access_effect(pc, Some(index), transfer);
        }
        let position = self.read_bits(index)?;
        let home = self.flow.root(receiver)?;
        let ptr = self.load_root_at(home)?;
        if bounds != ArrayBounds::InRange && !self.operation_plan().summary.guards.in_range(pc) {
            let length = if let ArrayBounds::Exact(n) = bounds {
                self.builder.ins().iconst(types::I64, i64::from(n))
            } else if let Some(&count) = self.array_lengths.get(&home) {
                self.builder.use_var(count)
            } else {
                self.physical_length(ptr, self.flow.admission(receiver))
            };
            // Projected reference writes exclude Host and tuple carriers.
            // The original effect retains their storage check and fault order.
            self.check_index(position, length, self.guard_exit(pc))?;
        }
        let kind = storage.physical();
        let base = self.element_address(ptr, position, kind);
        match transfer {
            Transfer::WriteGroup(ScalarGroup::Two([tag, payload])) => {
                let bits = self.read_bits(payload)?;
                let tag = self.read_bits(tag)?;
                self.store_wide_element(base, tag, bits);
            }
            Transfer::ReadGroup(ScalarGroup::Two(dst)) => {
                self.load_wide_element(base, dst, None)?
            }
            Transfer::ReadGroup(_) | Transfer::WriteGroup(_) => unreachable!("checked array width"),
            Transfer::WriteRoot(src) => {
                if let Some(layout) = storage.packed() {
                    let code = self.pack_enum(layout, src)?;
                    self.store_element(kind, base, (ValueType::U64, code))?;
                } else {
                    let child = self.load_root(src)?;
                    self.payload_store(base, 0, child);
                }
            }
            Transfer::ReadRoot(dst) => {
                // Fixed arrays are fully initialized. Only Buffer can have holes.
                let raw = self.payload_load(element_type(kind)?, base, 0);
                let child = storage
                    .packed()
                    .map_or(raw, |layout| self.unpack_enum(dst, layout, raw));
                self.store_root(dst, child)?;
            }
            Transfer::ReadScalar(dst) => {
                self.load_element(base, kind, dst)?;
            }
            Transfer::WriteScalar(src) => {
                let value = self.read(src)?;
                self.store_element(kind, base, value)?;
            }
        }
        Ok(())
    }

    pub(super) fn occupied_tag(&mut self, ordinal: ir::Value) -> ir::Value {
        let code = self.builder.ins().iadd_imm_u(ordinal, 1);
        self.builder.ins().ireduce(types::I8, code)
    }

    fn store_wide_element(&mut self, base: ir::Value, tag: ir::Value, bits: ir::Value) {
        let byte = self.occupied_tag(tag);
        // Only the tag is naturally aligned. No guard splits this commit.
        self.store_payload_with_flags(base, 0, bits, MemFlagsData::new().with_notrap());
        self.payload_store(base, 8, byte);
    }

    fn load_wide_element(
        &mut self,
        base: ir::Value,
        [tag, payload]: [u32; 2],
        vacancy: Option<Exit>,
    ) -> Result<(), BackendCompileError> {
        // Even vacant slots have initialized bytes. Forward both physical
        // lanes before checking occupancy or publishing either result.
        let raw = self
            .builder
            .ins()
            .load(types::I64, MemFlagsData::new().with_notrap(), base, 0);
        let bits = self.forward_payload(raw, base, 0);
        let byte = self.payload_load(types::I8, base, 8);
        if let Some(exit) = vacancy {
            self.check_occupied(byte, exit)?;
        }
        let code = self.builder.ins().uextend(types::I64, byte);
        let ordinal = self.builder.ins().iadd_imm_s(code, -1);
        self.write_bits(tag, ordinal)?;
        self.write_bits(payload, bits)
    }

    pub(super) fn check_wide_array(
        &self,
        storage: ArrayStorage,
        ids: [u32; 2],
    ) -> Result<(), BackendCompileError> {
        let layout = storage
            .wide()
            .ok_or_else(|| internal_error("expected wide array layout"))?;
        let expected = GroupLayout::Enum(layout)
            .types()
            .map(builtin_representation);
        if self.flow.group_types(ScalarGroup::Two(ids))? != expected.as_slice() {
            return Err(internal_error("invalid wide array group"));
        }
        Ok(())
    }

    // An admitted String owns exactly this many UTF-8 bytes. For
    // arrays and Buffer the same field counts physical elements.
    fn physical_length(&mut self, ptr: ir::Value, admitted: Option<ir::Block>) -> ir::Value {
        let length = self.managed_load(types::I32, ptr, heap::AUX as i32, admitted, true);
        self.builder.ins().uextend(types::I64, length)
    }

    // Compare the entire carrier before any narrowing, scaling or
    // zero-width Unit access.
    fn check_index(
        &mut self,
        position: ir::Value,
        length: ir::Value,
        exit: Exit,
    ) -> Result<(), BackendCompileError> {
        let valid = self
            .builder
            .ins()
            .icmp(IntCC::UnsignedLessThan, position, length);
        self.guard(JitTrap::ArrayIndexOutOfBounds, exit, Guard::Require(valid))
    }

    fn element_address(
        &mut self,
        ptr: ir::Value,
        position: ir::Value,
        kind: ArrayKind,
    ) -> ir::Value {
        // A zero displacement lets the ISA fold scaling into the memory operation.
        let width = kind.width();
        if width == 0 {
            ptr
        } else {
            let offset = if width.is_power_of_two() {
                self.builder
                    .ins()
                    .ishl_imm_u(position, i64::from(width.trailing_zeros()))
            } else {
                self.builder.ins().imul_imm_u(position, width as i64)
            };
            let data = self.builder.ins().iadd_imm_s(ptr, i64::from(heap::HEADER));
            self.builder.ins().iadd(data, offset)
        }
    }

    fn load_element(
        &mut self,
        base: ir::Value,
        kind: ArrayKind,
        dst: u32,
    ) -> Result<(), BackendCompileError> {
        let (ty, _) = self.flow.value(dst)?;
        let register = abi::scalar_type(ty)?;
        let value = if kind.width() == 0 {
            self.builder.ins().iconst(register, 0)
        } else {
            let raw = self.payload_load(element_type(kind)?, base, 0);
            if register.is_float() {
                self.builder
                    .ins()
                    .bitcast(register, MemFlagsData::new(), raw)
            } else {
                self.extend_element(kind, raw, register)
            }
        };
        self.write(dst, ty, value)
    }

    pub(super) fn require_no_host_handles(&mut self, miss: ir::Block) {
        let absent = self.builder.ins().load(
            types::I8,
            MemFlagsData::trusted(),
            self.vmctx,
            offset_of!(JitVmCtx, no_host_handles) as i32,
        );
        self.require(absent, miss);
    }

    pub(super) fn primitive(
        &mut self,
        pc: usize,
        kind: InstalledOp,
        mut args: CallArgs,
    ) -> Result<(), BackendCompileError> {
        let guarded = kind.effect() == NativeEffect::Runtime;
        // Replays publish roots through the banks. Reserve the full scalar
        // reply even if only one of its components is subsequently read.
        let result = match kind {
            InstalledOp::Intrinsic(_, dst) | InstalledOp::ReadScalar(_, dst) => {
                JitSlot::Scalar(dst)
            }
            InstalledOp::ReadWide(ids) => JitSlot::Group(ScalarGroup::Two(ids), None),
            _ => JitSlot::Empty,
        };
        if !guarded && self.plan.expansion == Expansion::None {
            // A general entry cannot assume the installed operation.
            self.prepare_outgoing()?;
            return self.replay(pc, args, result, false, self.cancel);
        }
        if let InstalledOp::Intrinsic(op, dst) = kind {
            self.intrinsic(op, args, dst)?;
            return self.retire_staged();
        }
        let receiver = u32::from(args.ref_base);
        // A Native leaf borrows the real bank on both hit and miss.
        // Stage once and retire that prefix on a successful private return.
        if matches!(kind, InstalledOp::NativeLeaf { .. }) && args.deferred {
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
            && self.plan.expansion == Expansion::None
        {
            self.require_current(miss)?;
        }
        if let InstalledOp::NativeLeaf { slot, dst } = kind {
            self.native_leaf(slot, dst, args, miss.expect("leaf can miss"))?;
        } else {
            let exit = miss.map_or_else(|| self.guard_exit(pc), Exit::Miss);
            self.installed_element(pc, kind, args, exit)?;
        }
        self.retire_staged()?;
        if let Some(miss) = miss {
            self.recover(miss, |this| {
                this.replay(pc, args, result, false, this.cancel)
            })?;
        }
        if let InstalledOp::NativeLeaf { dst: Some(dst), .. } = kind {
            // Both the installed leaf and a successful replay have
            // returned a complete value of the declared type.
            self.flow.set_admission(dst, self.builder.current_block());
        }
        Ok(())
    }

    fn intrinsic(
        &mut self,
        op: Intrinsic,
        args: CallArgs,
        dst: u32,
    ) -> Result<(), BackendCompileError> {
        match op {
            Intrinsic::Sqrt(width) => {
                let ty = match width {
                    FloatType::F32 => ValueType::F32,
                    FloatType::F64 => ValueType::F64,
                };
                let operand = self.scalar_input(args.scalars, 0)?;
                let (actual, value) = self.argument(operand)?;
                if actual != ty {
                    return Err(internal_error("mismatched sqrt operand"));
                }
                let result = self.builder.ins().sqrt(value);
                self.write(dst, ty, result)?;
            }
            Intrinsic::Length => {
                let home = self.root_input_home(args, 0)?;
                let value = if let Some(&count) = self.array_lengths.get(&home) {
                    self.builder.use_var(count)
                } else {
                    let ptr = self.load_root_at(home)?;
                    self.physical_length(ptr, None)
                };
                self.write_bits(dst, value)?;
            }
        }
        Ok(())
    }

    fn native_leaf(
        &mut self,
        slot: u32,
        dst: Option<u32>,
        args: CallArgs,
        miss: ir::Block,
    ) -> Result<(), BackendCompileError> {
        let receiver = u32::from(args.ref_base);
        // This noncollecting borrow keeps all SSA inputs live on a miss.
        debug_assert!(self.region.is_none());
        let leaf = self.header_word(self.vmctx, offset_of!(JitVmCtx, native_leaf));
        let enabled = self.builder.ins().icmp_imm_u(IntCC::NotEqual, leaf, 0);
        self.require(enabled, miss);
        let scalars = self.spill_window(args.scalars)?;
        let base = self.roots();
        let refs = self.builder.ins().iadd_imm_s(base, i64::from(receiver) * 8);
        let pending = self.pending_depth();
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
            self.pointer,
        );
        let target = self.builder.ins().iconst(types::I32, i64::from(slot));
        let slot = self.invoke(sig, leaf, &[self.runtime, target, refs, scalars, pending]);
        let valid = self.builder.ins().icmp_imm_u(IntCC::NotEqual, slot, 0);
        self.require(valid, miss);
        if let Some(dst) = dst {
            self.store_root(dst, slot)?;
        }
        Ok(())
    }

    fn installed_element(
        &mut self,
        pc: usize,
        kind: InstalledOp,
        args: CallArgs,
        exit: Exit,
    ) -> Result<(), BackendCompileError> {
        let home = self.root_input_home(args, 0)?;
        let ptr = self.load_root_at(home)?;
        let position = self.argument_bits(self.scalar_input(args.scalars, 0)?)?;
        if !self.operation_plan().summary.guards.in_range(pc) {
            let length = if let Some(&count) = self.array_lengths.get(&home) {
                self.builder.use_var(count)
            } else {
                let admitted = args
                    .deferred_roots(&self.flow.body.ssa.operands)
                    .first()
                    .and_then(|&id| self.flow.admission(id));
                self.physical_length(ptr, admitted)
            };
            self.check_index(position, length, exit)?;
        }
        match kind {
            InstalledOp::ReadScalar(element, dst)
                if !matches!(
                    element,
                    ArrayKind::Ref | ArrayKind::Unit | ArrayKind::Never | ArrayKind::Wide
                ) =>
            {
                let base = self.element_address(ptr, position, element);
                self.load_element(base, element, dst)
            }
            InstalledOp::ReadRoot(dst) => {
                let edge = self.occupied_element(ptr, position, ArrayKind::Ref, exit)?;
                self.store_root(dst, edge)
            }
            InstalledOp::ReadPacked(layout, dst) => {
                let raw = self.occupied_element(ptr, position, layout.kind(), exit)?;
                let word = self.unpack_enum(dst, layout, raw);
                self.store_root(dst, word)
            }
            InstalledOp::ReadWide(dst) => {
                let base = self.element_address(ptr, position, ArrayKind::Wide);
                self.load_wide_element(base, dst, Some(exit))
            }
            InstalledOp::WriteWide => {
                let base = self.element_address(ptr, position, ArrayKind::Wide);
                let tag = self.argument_bits(self.scalar_input(args.scalars, 1)?)?;
                let bits = self.argument_bits(self.scalar_input(args.scalars, 2)?)?;
                self.store_wide_element(base, tag, bits);
                Ok(())
            }
            InstalledOp::WritePacked(layout) => {
                let base = self.element_address(ptr, position, layout.kind());
                let code = self.packed_input(layout, args, 1)?;
                self.store_element(layout.kind(), base, (ValueType::U64, code))
            }
            InstalledOp::Write(element) if element != ArrayKind::Wide => {
                let base = self.element_address(ptr, position, element);
                if element == ArrayKind::Ref {
                    // Runtime checks incoming storage and parking before
                    // physical bounds. Even a failed index must replay.
                    let Exit::Miss(miss) = exit else {
                        return Err(internal_error("unguarded reference store"));
                    };
                    self.require_no_host_handles(miss);
                    let child = self.root_input(args, 1)?;
                    self.payload_store(base, 0, child);
                    Ok(())
                } else {
                    let value = self.argument(self.scalar_input(args.scalars, 1)?)?;
                    self.store_element(element, base, value)
                }
            }
            _ => Err(internal_error("invalid installed element operation")),
        }
    }

    // The full index passed. Forward writes at the physical width before
    // distinguishing a vacant Buffer slot from an initialized empty variant.
    fn occupied_element(
        &mut self,
        ptr: ir::Value,
        position: ir::Value,
        kind: ArrayKind,
        exit: Exit,
    ) -> Result<ir::Value, BackendCompileError> {
        let base = self.element_address(ptr, position, kind);
        let raw = self.payload_load(element_type(kind)?, base, 0);
        self.check_occupied(raw, exit)?;
        Ok(raw)
    }

    fn check_occupied(&mut self, code: ir::Value, exit: Exit) -> Result<(), BackendCompileError> {
        let valid = self.builder.ins().icmp_imm_u(IntCC::NotEqual, code, 0);
        self.guard(JitTrap::Trap, exit, Guard::Require(valid))
    }

    fn extend_element(&mut self, kind: ArrayKind, raw: ir::Value, ty: ir::Type) -> ir::Value {
        if self.builder.func.dfg.value_type(raw) == ty {
            raw
        } else if kind.signed() {
            self.builder.ins().sextend(ty, raw)
        } else {
            self.builder.ins().uextend(ty, raw)
        }
    }

    // Verification fixes the exact element type for both indexed stores
    // and installed Buffer writes. The register can be wider than the
    // value domain. Only a transfer to Runtime needs a full bank word.
    fn store_element(
        &mut self,
        kind: ArrayKind,
        base: ir::Value,
        (ty, value): (ValueType, ir::Value),
    ) -> Result<(), BackendCompileError> {
        if kind == ArrayKind::Unit {
            return Ok(());
        }
        let bits = self.scalar_bits(ty, value);
        let storage = element_type(kind)?;
        let raw = if self.builder.func.dfg.value_type(bits) == storage {
            bits
        } else {
            self.builder.ins().ireduce(storage, bits)
        };
        self.payload_store(base, 0, raw);
        Ok(())
    }
}

fn element_type(kind: ArrayKind) -> Result<ir::Type, BackendCompileError> {
    match kind.width() {
        1 => Ok(types::I8),
        2 => Ok(types::I16),
        4 => Ok(types::I32),
        8 => Ok(types::I64),
        _ => Err(internal_error("unexpected packed element width")),
    }
}

impl BodyLowering<'_> {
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

    fn text_equal(&mut self, a: ir::Value, b: ir::Value, miss: ir::Block) -> ir::Value {
        let [alen, blen] = [a, b].map(|ptr| self.physical_length(ptr, None));
        let done = self.builder.create_block();
        self.builder.append_block_param(done, types::I8);
        let compare = self.builder.create_block();
        let identical = self.builder.ins().icmp(IntCC::Equal, a, b);
        let different = self.builder.ins().icmp(IntCC::NotEqual, alen, blen);
        let easy = self.builder.ins().bor(identical, different);
        self.builder
            .ins()
            .brif(easy, done, &[identical.into()], compare, &[]);
        self.builder.switch_to_block(compare);
        // Literal and sliced text can have distinct addresses. Equal lengths
        // of exactly one permit a byte load from each initialized tail.
        let single = self.builder.create_block();
        let other = self.builder.create_block();
        let byte = self.builder.ins().icmp_imm_u(IntCC::Equal, alen, 1);
        self.builder.ins().brif(byte, single, &[], other, &[]);
        self.builder.switch_to_block(single);
        let [left, right] = [a, b].map(|ptr| {
            self.builder
                .ins()
                .load(types::I8, MemFlagsData::trusted(), ptr, heap::HEADER)
        });
        let same = self.builder.ins().icmp(IntCC::Equal, left, right);
        self.builder.ins().jump(done, &[same.into()]);
        self.builder.switch_to_block(other);
        // Long equal-length strings retain the Runtime poll schedule.
        let short = self.builder.ins().icmp_imm_u(
            IntCC::UnsignedLessThanOrEqual,
            alen,
            heap::TEXT_BATCH_BYTES as i64,
        );
        self.require(short, miss);
        let sig = abi::import_callback(
            self.module,
            &mut self.builder,
            [self.pointer; 3],
            types::I32,
        );
        let function = self.header_word(self.vmctx, offset_of!(JitVmCtx, compare_bytes));
        let [left, right] =
            [a, b].map(|ptr| self.builder.ins().iadd_imm_u(ptr, i64::from(heap::HEADER)));
        let result = self.invoke(sig, function, &[left, right, alen]);
        let value = self.builder.ins().icmp_imm_u(IntCC::Equal, result, 0);
        self.builder.ins().jump(done, &[value.into()]);
        self.builder.switch_to_block(done);
        self.builder.block_params(done)[0]
    }
}
