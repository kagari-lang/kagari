//! Short, non-collecting accesses to admitted Runtime banks.
//! Never retain a bank base or interior pointer across a stateful callback.
mod enumeration;
mod substitute;

use std::mem::offset_of;

use cranelift_codegen::ir::{
    self, AbiParam, InstBuilder, MemFlagsData, Signature, condcodes::IntCC, types,
};
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_exec::{
    abi::representation::ValueType,
    heap::{self, ArrayKind},
    jit::{
        ClosureInputs, FieldLayout, FieldShape, InstalledOp, JitBanks, JitVmCtx, ScalarOperand,
        ScalarPrimitive, Transfer,
    },
    numeric_exec::payload::operation::FloatType,
};

use super::BodyLowering;
use crate::internal_error;

/// The live bank owns the allocation across callbacks. Only its nonmoving
/// base and immutable extent are SSA values. Never carry a bank or an
/// interior pointer through a call.
#[derive(Clone, Copy)]
pub(super) enum AllocationValue {
    Struct(ir::Value),
    Array { ptr: ir::Value, length: ir::Value },
}

fn offset(slot: u32, width: u32) -> Result<i32, BackendCompileError> {
    slot.checked_mul(width)
        .and_then(|n| i32::try_from(n).ok())
        .ok_or_else(|| internal_error("Compact bank offset exceeds CLIF range"))
}

impl BodyLowering<'_> {
    pub(super) fn bind_allocation(
        &mut self,
        root: u32,
        length: Option<ScalarOperand>,
    ) -> Result<(), BackendCompileError> {
        // Definite initialization and a sole writer make this instruction
        // dominate every direct use. A new loop iteration executes this
        // load again, even when the previous object escaped through an alias.
        let roots = self.roots();
        let ptr = self.bank_word(roots, root)?;
        let value = match length {
            None => AllocationValue::Struct(ptr),
            Some(count) => {
                let length = match count {
                    ScalarOperand::Slot(slot) => self.read_bits(slot)?,
                    ScalarOperand::Immediate(n) => {
                        self.builder.ins().iconst(types::I64, i64::from(n))
                    }
                };
                AllocationValue::Array { ptr, length }
            }
        };
        if self.region.is_some() || self.allocations.insert(root, value).is_some() {
            return Err(internal_error("invalid Compact allocation binding"));
        }
        Ok(())
    }

    fn allocation_value(&self, root: u32) -> Option<AllocationValue> {
        // Substitutions have a different local numbering space.
        if self.region.is_some() {
            return None;
        }
        self.allocations.get(&root).copied()
    }

    /// A helper borrows the existing live frame. Synchronize only the
    /// scalar slots consumed or defined by this exact verified operation.
    pub(super) fn effect(
        &mut self,
        pc: usize,
        inputs: [Option<u32>; 2],
        output: Option<u32>,
    ) -> Result<(), BackendCompileError> {
        debug_assert!(self.region.is_none());
        for slot in inputs.into_iter().flatten() {
            self.stage_bank(slot, slot)?;
        }
        let signature = *self.effects.get_or_insert_with(|| {
            let mut sig = Signature::new(self.builder.func.signature.call_conv);
            sig.params.extend([AbiParam::new(self.pointer); 2]);
            sig.returns.push(AbiParam::new(types::I32));
            self.builder.import_signature(sig)
        });
        let pc = self.builder.ins().iconst(self.pointer, pc as i64);
        let callback = self.builder.ins().load(
            self.pointer,
            MemFlagsData::trusted(),
            self.vmctx,
            offset_of!(JitVmCtx, effect) as i32,
        );
        let call = self
            .builder
            .ins()
            .call_indirect(signature, callback, &[self.runtime, pc]);
        let status = self.builder.inst_results(call)[0];
        self.check_status(status);
        if let Some(dst) = output {
            // A successful stateful helper has published every pending frame.
            let base = self.physical_scalars();
            let bits =
                self.builder
                    .ins()
                    .load(types::I64, MemFlagsData::trusted(), base, offset(dst, 8)?);
            self.write_bits(dst, bits)?;
        }
        Ok(())
    }

    pub(super) fn scalar_stage(&mut self) -> ir::Value {
        self.builder
            .ins()
            .iadd_imm_s(self.runtime, offset_of!(JitBanks, staged) as i64)
    }

    fn physical_scalars(&mut self) -> ir::Value {
        self.builder.ins().load(
            self.pointer,
            MemFlagsData::trusted(),
            self.runtime,
            offset_of!(JitBanks, scalars) as i32,
        )
    }

    pub(super) fn scalar_bank(&mut self) -> ir::Value {
        let physical = self.physical_scalars();
        if self.out.is_some() {
            return physical;
        }
        // A private body may have entered from its external C adapter,
        // or published its chain during an earlier stateful transfer.
        let pending = self.builder.ins().load(
            self.pointer,
            MemFlagsData::trusted(),
            self.runtime,
            offset_of!(JitBanks, pending) as i32,
        );
        let staged = self.scalar_stage();
        self.builder.ins().select(pending, staged, physical)
    }

    pub(super) fn roots(&mut self) -> ir::Value {
        self.builder.ins().load(
            self.pointer,
            MemFlagsData::trusted(),
            self.runtime,
            offset_of!(JitBanks, roots) as i32,
        )
    }

    pub(super) fn load_root(
        &mut self,
        roots: ir::Value,
        src: u32,
    ) -> Result<ir::Value, BackendCompileError> {
        if let Some(region) = &self.region {
            return Ok(self.builder.use_var(region.roots[src as usize]));
        }
        self.bank_word(roots, src)
    }

    /// The scalar counterpart of load_root for outgoing arguments. A
    /// nested call sees the stage of its immediate caller, never Scratch.
    fn load_staged(
        &mut self,
        bank: ir::Value,
        slot: u32,
    ) -> Result<ir::Value, BackendCompileError> {
        if let Some(region) = &self.region {
            return Ok(self.builder.use_var(region.staged[slot as usize]));
        }
        self.bank_word(bank, slot)
    }

    // Physical storage only. Region arguments go through load_root
    // or load_staged and cannot enter a collecting constructor.
    pub(super) fn bank_word(
        &mut self,
        bank: ir::Value,
        src: u32,
    ) -> Result<ir::Value, BackendCompileError> {
        Ok(self.builder.ins().load(
            self.pointer,
            MemFlagsData::trusted(),
            bank,
            offset(src, self.pointer.bytes())?,
        ))
    }

    pub(super) fn clear_outgoing(
        &mut self,
        roots: ir::Value,
        first: u32,
        count: u8,
    ) -> Result<(), BackendCompileError> {
        if count != 0 {
            let null = self.builder.ins().iconst(self.pointer, 0);
            for i in 0..u32::from(count) {
                self.store_root(roots, first + i, null)?;
            }
        }
        Ok(())
    }

    pub(super) fn store_root(
        &mut self,
        roots: ir::Value,
        dst: u32,
        value: ir::Value,
    ) -> Result<(), BackendCompileError> {
        if let Some(region) = &self.region {
            self.builder.def_var(region.roots[dst as usize], value);
            return Ok(());
        }
        self.builder.ins().store(
            MemFlagsData::trusted(),
            value,
            roots,
            offset(dst, self.pointer.bytes())?,
        );
        Ok(())
    }

    pub(super) fn literal(&mut self, dst: u32, index: u32) -> Result<(), BackendCompileError> {
        let base = self.builder.ins().load(
            self.pointer,
            MemFlagsData::trusted(),
            self.vmctx,
            offset_of!(JitVmCtx, constants) as i32,
        );
        let value = self.builder.ins().load(
            self.pointer,
            MemFlagsData::trusted(),
            base,
            offset(index, 16)? + 8,
        );
        let roots = self.roots();
        self.store_root(roots, dst, value)
    }

    pub(super) fn copy_root(&mut self, dst: u32, src: u32) -> Result<(), BackendCompileError> {
        let roots = self.roots();
        let value = self.load_root(roots, src)?;
        self.store_root(roots, dst, value)
    }

    pub(super) fn stage_bank(&mut self, dst: u32, src: u32) -> Result<(), BackendCompileError> {
        let (ty, value) = self.read(src)?;
        let bits = self.pack_scalar(ty, value);
        if let Some(region) = &self.region {
            self.builder.def_var(region.staged[dst as usize], bits);
            return Ok(());
        }
        let base = self.scalar_bank();
        self.builder
            .ins()
            .store(MemFlagsData::trusted(), bits, base, offset(dst, 8)?);
        Ok(())
    }
}

impl BodyLowering<'_> {
    pub(super) fn require(&mut self, condition: ir::Value, miss: ir::Block) {
        let next = self.builder.create_block();
        self.builder.ins().brif(condition, next, &[], miss, &[]);
        self.builder.switch_to_block(next);
    }

    fn object(
        &mut self,
        roots: ir::Value,
        receiver: u32,
        miss: ir::Block,
    ) -> Result<ir::Value, BackendCompileError> {
        let ptr = self.load_root(roots, receiver)?;
        self.require_object(ptr, miss);
        Ok(ptr)
    }

    fn require_object(&mut self, ptr: ir::Value, miss: ir::Block) {
        let live = self.builder.ins().icmp_imm_u(IntCC::NotEqual, ptr, 0);
        let low = self.builder.ins().band_imm_s(ptr, heap::INLINE as i64);
        let even = self.builder.ins().icmp_imm_u(IntCC::Equal, low, 0);
        let object = self.builder.ins().band(live, even);
        self.require(object, miss);
    }

    fn fallback(
        &mut self,
        miss: ir::Block,
        pc: usize,
        index: Option<u32>,
        transfer: Transfer,
    ) -> Result<(), BackendCompileError> {
        let mut inputs = [index, None];
        let output = match transfer {
            Transfer::WriteScalar(src) => {
                inputs[usize::from(index.is_some())] = Some(src);
                None
            }
            Transfer::ReadScalar(dst) => Some(dst),
            Transfer::ReadRoot(_) | Transfer::WriteRoot(_) => None,
        };
        self.recover(miss, |this| this.effect(pc, inputs, output))
    }

    pub(super) fn write_bits(
        &mut self,
        dst: u32,
        bits: ir::Value,
    ) -> Result<(), BackendCompileError> {
        let (ty, _) = self.slot(dst)?;
        let value = self.unpack_scalar(ty, bits)?;
        self.write(dst, ty, value)
    }

    pub(super) fn read_bits(&mut self, src: u32) -> Result<ir::Value, BackendCompileError> {
        let (ty, value) = self.read(src)?;
        Ok(self.pack_scalar(ty, value))
    }

    fn store_edge(
        &mut self,
        roots: ir::Value,
        src: u32,
        object: ir::Value,
        offset: i32,
        miss: ir::Block,
    ) -> Result<(), BackendCompileError> {
        let child = self.load_root(roots, src)?;
        let present = self.builder.ins().icmp_imm_u(IntCC::NotEqual, child, 0);
        self.require(present, miss);
        self.payload_store(object, offset, child);
        Ok(())
    }

    pub(super) fn field(
        &mut self,
        pc: usize,
        receiver: u32,
        layout: FieldLayout,
        transfer: Transfer,
    ) -> Result<(), BackendCompileError> {
        let miss = self.miss_block();
        let roots = self.roots();
        let exact = match self.allocation_value(receiver) {
            Some(AllocationValue::Struct(ptr)) if layout.shape == FieldShape::Struct => Some(ptr),
            Some(_) => return Err(internal_error("invalid bound field receiver")),
            // A Cell carrier can only be initialized by MakeCell or an
            // exact copy/capture of that carrier. Its value can change.
            None if layout.shape == FieldShape::Cell => Some(self.load_root(roots, receiver)?),
            None => None,
        };
        let (ptr, offset) = match exact {
            Some(ptr) => (ptr, displacement(layout, transfer)?),
            None => {
                let ptr = self.object(roots, receiver, miss)?;
                (ptr, self.field_offset(ptr, layout, transfer, miss)?)
            }
        };
        match transfer {
            Transfer::WriteRoot(src) => self.store_edge(roots, src, ptr, offset, miss)?,
            Transfer::ReadRoot(dst) => {
                let value = self.field_word(ptr, offset);
                self.store_root(roots, dst, value)?;
            }
            Transfer::ReadScalar(dst) => {
                let bits = self.field_word(ptr, offset);
                self.write_bits(dst, bits)?;
            }
            Transfer::WriteScalar(src) => {
                let bits = self.read_bits(src)?;
                self.payload_store(ptr, offset, bits);
            }
        }
        if exact.is_some() && !matches!(transfer, Transfer::WriteRoot(_)) {
            return Ok(());
        }
        self.fallback(miss, pc, None, transfer)
    }

    /// A unique generated constructor or a successful current-image
    /// dispatch fixes the capture counts. The live object can change
    /// on every backedge, even when the target remains the same.
    pub(super) fn captures(
        &mut self,
        roots: ir::Value,
        inputs: ClosureInputs,
    ) -> Result<(Vec<ir::Value>, Vec<ir::Value>), BackendCompileError> {
        let refs = u16::from(inputs.refs);
        let scalars = u16::from(inputs.scalars);
        if refs + scalars == 0 {
            return Ok((Vec::new(), Vec::new()));
        }
        let ptr = self.load_root(roots, inputs.receiver)?;
        let mut load = |i| {
            self.builder.ins().load(
                types::I64,
                MemFlagsData::trusted(),
                ptr,
                heap::HEADER + 8 * i32::from(i),
            )
        };
        Ok((
            (0..refs).map(&mut load).collect(),
            (refs..refs + scalars).map(load).collect(),
        ))
    }

    fn field_offset(
        &mut self,
        ptr: ir::Value,
        layout: FieldLayout,
        transfer: Transfer,
        miss: ir::Block,
    ) -> Result<i32, BackendCompileError> {
        // Read a fully initialized header. Large allocations can still
        // have compact tails. A struct's origin is independent of its shape.
        let header = self
            .builder
            .ins()
            .load(types::I64, MemFlagsData::new(), ptr, 0);
        let write = matches!(transfer, Transfer::WriteScalar(_) | Transfer::WriteRoot(_));
        let flags = heap::STRUCT | heap::TUPLE | if write { heap::IMMORTAL } else { 0 };
        let mut mask = !0xff_i64 | i64::from(flags);
        let shape = match layout.shape {
            FieldShape::Struct => {
                mask &= !(0xffff << 16);
                i64::from(heap::STRUCT)
            }
            FieldShape::Tuple => i64::from(heap::TUPLE),
            FieldShape::Variant(tag) => i64::from(tag) << 16,
            FieldShape::Cell => return Err(internal_error("unexpected dynamic cell layout")),
        };
        let expected = (i64::from(layout.refs) << 32)
            | (i64::from(layout.scalars) << 48)
            | (i64::from(heap::FIELDS) << 8)
            | shape;
        let shape = self.builder.ins().band_imm_s(header, mask);
        let valid = self.builder.ins().icmp_imm_s(IntCC::Equal, shape, expected);
        self.require(valid, miss);
        displacement(layout, transfer)
    }
}

fn displacement(layout: FieldLayout, transfer: Transfer) -> Result<i32, BackendCompileError> {
    let write = matches!(transfer, Transfer::WriteScalar(_) | Transfer::WriteRoot(_));
    let reference = matches!(transfer, Transfer::ReadRoot(_) | Transfer::WriteRoot(_));
    let (start, count) = if reference {
        (0, layout.refs)
    } else {
        (layout.refs, layout.scalars)
    };
    if layout.ordinal >= count || (layout.shape == FieldShape::Tuple && write) {
        return Err(internal_error("invalid managed field transfer"));
    }
    Ok(heap::HEADER + 8 * (i32::from(start) + i32::from(layout.ordinal)))
}

impl BodyLowering<'_> {
    pub(super) fn array(
        &mut self,
        pc: usize,
        receiver: u32,
        index: u32,
        kind: ArrayKind,
        transfer: Transfer,
    ) -> Result<(), BackendCompileError> {
        if kind == ArrayKind::Never
            || (kind == ArrayKind::Ref)
                != matches!(transfer, Transfer::ReadRoot(_) | Transfer::WriteRoot(_))
        {
            return Err(internal_error("invalid managed array transfer"));
        }
        let miss = self.miss_block();
        let roots = self.roots();
        let position = self.read_bits(index)?;
        let base = match self.allocation_value(receiver) {
            Some(AllocationValue::Array { ptr, length }) => {
                let valid = self
                    .builder
                    .ins()
                    .icmp(IntCC::UnsignedLessThan, position, length);
                self.require(valid, miss);
                self.element_address(ptr, position, kind)
            }
            None => {
                let ptr = self.object(roots, receiver, miss)?;
                self.element(ptr, position, kind, miss)
            }
            _ => return Err(internal_error("invalid bound array receiver")),
        };
        match transfer {
            Transfer::WriteRoot(src) => self.store_edge(roots, src, base, 0, miss)?,
            Transfer::ReadRoot(dst) => {
                let child = self
                    .builder
                    .ins()
                    .load(self.pointer, MemFlagsData::trusted(), base, 0);
                let present = self.builder.ins().icmp_imm_u(IntCC::NotEqual, child, 0);
                self.require(present, miss);
                self.store_root(roots, dst, child)?;
            }
            Transfer::ReadScalar(dst) => {
                let bits = self.load_element(base, kind)?;
                self.write_bits(dst, bits)?;
            }
            Transfer::WriteScalar(src) => {
                let bits = self.read_bits(src)?;
                self.store_element(kind, base, bits, miss)?;
            }
        }
        self.fallback(miss, pc, Some(index), transfer)
    }

    fn element(
        &mut self,
        ptr: ir::Value,
        position: ir::Value,
        kind: ArrayKind,
        miss: ir::Block,
    ) -> ir::Value {
        let header = self
            .builder
            .ins()
            .load(types::I64, MemFlagsData::new(), ptr, 0);
        let shape = self.builder.ins().band_imm_u(header, 0xffff_ff00_i64);
        let expected = (i64::from(kind as u16) << 16) | (i64::from(heap::ARRAY) << 8);
        let valid = self.builder.ins().icmp_imm_u(IntCC::Equal, shape, expected);
        let length = self.builder.ins().ushr_imm_u(header, 32);
        // Negative and high-bit indices fail before any narrowing or scaling.
        let in_range = self
            .builder
            .ins()
            .icmp(IntCC::UnsignedLessThan, position, length);
        let valid = self.builder.ins().band(valid, in_range);
        self.require(valid, miss);
        self.element_address(ptr, position, kind)
    }

    // After full-width admission, return the complete address for this
    // access. A zero displacement lets the ISA fold scaling into the memory
    // operation. Unit has no payload and never dereferences the result.
    fn element_address(
        &mut self,
        ptr: ir::Value,
        position: ir::Value,
        kind: ArrayKind,
    ) -> ir::Value {
        let width = kind.width();
        if width == 0 {
            ptr
        } else {
            let offset = self
                .builder
                .ins()
                .ishl_imm_u(position, i64::from(width.trailing_zeros()));
            let data = self.builder.ins().iadd_imm_s(ptr, i64::from(heap::HEADER));
            self.builder.ins().iadd(data, offset)
        }
    }

    fn load_element(
        &mut self,
        base: ir::Value,
        kind: ArrayKind,
    ) -> Result<ir::Value, BackendCompileError> {
        Ok(if kind.width() == 0 {
            self.builder.ins().iconst(types::I64, 0)
        } else {
            let raw =
                self.builder
                    .ins()
                    .load(element_type(kind)?, MemFlagsData::trusted(), base, 0);
            self.extend_element(kind, raw)
        })
    }

    pub(super) fn primitive(
        &mut self,
        pc: usize,
        kind: InstalledOp,
        [receiver, index]: [u32; 2],
        first_out: u32,
        clear: u8,
    ) -> Result<(), BackendCompileError> {
        let miss = self.miss_block();
        let active = self.builder.ins().load(
            types::I8,
            MemFlagsData::trusted(),
            self.vmctx,
            offset_of!(JitVmCtx, installed_primitives) as i32,
        );
        self.require(active, miss);
        let roots = self.roots();
        let scalar = match kind {
            InstalledOp::NativeLeaf { slot, dst } => {
                // Inputs already occupy the ordinary call windows. A miss
                // retains both, including the receiver and full-width offsets.
                debug_assert!(self.region.is_none());
                let leaf = self.builder.ins().load(
                    self.pointer,
                    MemFlagsData::trusted(),
                    self.vmctx,
                    offset_of!(JitVmCtx, native_leaf) as i32,
                );
                let enabled = self.builder.ins().icmp_imm_u(IntCC::NotEqual, leaf, 0);
                self.require(enabled, miss);
                let mut sig = Signature::new(self.builder.func.signature.call_conv);
                sig.params.push(AbiParam::new(self.pointer));
                sig.params.extend([AbiParam::new(types::I32); 3]);
                sig.returns.push(AbiParam::new(self.pointer));
                let sig = self.builder.import_signature(sig);
                let [target, refs, scalars] = [slot, receiver, index]
                    .map(|n| self.builder.ins().iconst(types::I32, i64::from(n)));
                let call = self.builder.ins().call_indirect(
                    sig,
                    leaf,
                    &[self.runtime, target, refs, scalars],
                );
                let slot = self.builder.inst_results(call)[0];
                let valid = self.builder.ins().icmp_imm_u(IntCC::NotEqual, slot, 0);
                self.require(valid, miss);
                if let Some(dst) = dst {
                    self.store_root(roots, dst, slot)?;
                }
                None
            }
            InstalledOp::Sqrt(width, dst) => {
                let ty = match width {
                    FloatType::F32 => ValueType::F32,
                    FloatType::F64 => ValueType::F64,
                };
                let bank = self.scalar_bank();
                let bits = self.load_staged(bank, index)?;
                let value = self.unpack_scalar(ty, bits)?;
                let result = self.builder.ins().sqrt(value);
                self.write(dst, ty, result)?;
                Some(dst)
            }
            InstalledOp::Scalar(
                kind @ (ScalarPrimitive::StringLength | ScalarPrimitive::ArrayLength),
                dst,
            ) => {
                let ptr = self.object(roots, receiver, miss)?;
                let expected = if kind == ScalarPrimitive::StringLength {
                    heap::STRING
                } else {
                    heap::ARRAY
                };
                let actual = self.builder.ins().load(
                    types::I8,
                    MemFlagsData::trusted(),
                    ptr,
                    heap::KIND as i32,
                );
                let valid =
                    self.builder
                        .ins()
                        .icmp_imm_u(IntCC::Equal, actual, i64::from(expected));
                self.require(valid, miss);
                let length = self.builder.ins().load(
                    types::I32,
                    MemFlagsData::trusted(),
                    ptr,
                    heap::AUX as i32,
                );
                let value = self.builder.ins().uextend(types::I64, length);
                self.write_bits(dst, value)?;
                Some(dst)
            }
            kind => {
                let ptr = self.object(roots, receiver, miss)?;
                let bank = self.scalar_bank();
                let position = self.load_staged(bank, index)?;
                match kind {
                    InstalledOp::Scalar(ScalarPrimitive::Read(element), dst)
                        if !matches!(
                            element,
                            ArrayKind::Ref | ArrayKind::Unit | ArrayKind::Never
                        ) =>
                    {
                        let base = self.element(ptr, position, element, miss);
                        let bits = self.load_element(base, element)?;
                        self.write_bits(dst, bits)?;
                        Some(dst)
                    }
                    InstalledOp::ReadRoot(dst) => {
                        let base = self.element(ptr, position, ArrayKind::Ref, miss);
                        let edge = self.load_element(base, ArrayKind::Ref)?;
                        // A vacant Buffer slot is a canonical provider error.
                        let valid = self.builder.ins().icmp_imm_u(IntCC::NotEqual, edge, 0);
                        self.require(valid, miss);
                        self.store_root(roots, dst, edge)?;
                        None
                    }
                    InstalledOp::Write(element) => {
                        let base = self.element(ptr, position, element, miss);
                        if element == ArrayKind::Ref {
                            // Admission excludes any reachable Host proxy.
                            // Storage and parking checks are both vacuous.
                            self.store_edge(roots, receiver + 1, base, 0, miss)?;
                        } else {
                            let bits = self.load_staged(bank, index + 1)?;
                            self.store_element(element, base, bits, miss)?;
                        }
                        None
                    }
                    _ => return Err(internal_error("invalid installed element operation")),
                }
            }
        };
        self.clear_outgoing(roots, first_out, clear)?;
        self.recover(miss, |this| this.call_with_banks(pc, scalar))
    }

    fn extend_element(&mut self, kind: ArrayKind, raw: ir::Value) -> ir::Value {
        if kind.width() == 8 {
            raw
        } else if kind.signed() {
            self.builder.ins().sextend(types::I64, raw)
        } else {
            self.builder.ins().uextend(types::I64, raw)
        }
    }

    fn store_element(
        &mut self,
        kind: ArrayKind,
        base: ir::Value,
        bits: ir::Value,
        miss: ir::Block,
    ) -> Result<(), BackendCompileError> {
        // Preserve the Runtime store contract after the index check.
        let raw = match kind {
            ArrayKind::Unit | ArrayKind::Bool => {
                let valid = self.builder.ins().icmp_imm_u(
                    IntCC::UnsignedLessThanOrEqual,
                    bits,
                    i64::from(kind == ArrayKind::Bool),
                );
                self.require(valid, miss);
                if kind == ArrayKind::Unit {
                    return Ok(());
                }
                self.builder.ins().ireduce(types::I8, bits)
            }
            ArrayKind::Char => {
                let valid =
                    self.builder
                        .ins()
                        .icmp_imm_u(IntCC::UnsignedLessThanOrEqual, bits, 0x10ffff);
                let relative = self.builder.ins().iadd_imm_s(bits, -0xd800);
                let scalar = self.builder.ins().icmp_imm_u(
                    IntCC::UnsignedGreaterThanOrEqual,
                    relative,
                    0x800,
                );
                let valid = self.builder.ins().band(valid, scalar);
                self.require(valid, miss);
                self.builder.ins().ireduce(types::I32, bits)
            }
            ArrayKind::I64 | ArrayKind::U64 | ArrayKind::F64 => bits,
            _ => {
                let raw = self.builder.ins().ireduce(element_type(kind)?, bits);
                // Canonical signed i32 and f32 bits are guaranteed by pack_scalar.
                if !matches!(kind, ArrayKind::I32 | ArrayKind::F32) {
                    let roundtrip = self.extend_element(kind, raw);
                    let valid = self.builder.ins().icmp(IntCC::Equal, bits, roundtrip);
                    self.require(valid, miss);
                }
                raw
            }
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
        let roots = self.roots();
        let (same, miss) = if text {
            let miss = self.miss_block();
            let a = self.object(roots, left, miss)?;
            let b = self.object(roots, right, miss)?;
            (self.text_equal(a, b, miss), Some(miss))
        } else {
            let a = self.load_root(roots, left)?;
            let b = self.load_root(roots, right)?;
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
        let [alen, blen] = [a, b].map(|ptr| {
            let kind =
                self.builder
                    .ins()
                    .load(types::I8, MemFlagsData::trusted(), ptr, heap::KIND as i32);
            let valid = self
                .builder
                .ins()
                .icmp_imm_u(IntCC::Equal, kind, i64::from(heap::STRING));
            self.require(valid, miss);
            self.builder
                .ins()
                .load(types::I32, MemFlagsData::trusted(), ptr, heap::AUX as i32)
        });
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
        // Long equal-length strings retain the Runtime poll schedule.
        let short = self.builder.ins().icmp_imm_u(
            IntCC::UnsignedLessThanOrEqual,
            alen,
            heap::TEXT_BATCH_BYTES as i64,
        );
        self.require(short, miss);
        let mut sig = Signature::new(self.builder.func.signature.call_conv);
        sig.params.extend([AbiParam::new(self.pointer); 3]);
        sig.returns.push(AbiParam::new(types::I32));
        let sig = self.builder.import_signature(sig);
        let function = self.builder.ins().load(
            self.pointer,
            MemFlagsData::trusted(),
            self.vmctx,
            offset_of!(JitVmCtx, equal_bytes) as i32,
        );
        let [left, right] =
            [a, b].map(|ptr| self.builder.ins().iadd_imm_u(ptr, i64::from(heap::HEADER)));
        let len = self.builder.ins().uextend(self.pointer, alen);
        let call = self
            .builder
            .ins()
            .call_indirect(sig, function, &[left, right, len]);
        let result = self.builder.inst_results(call)[0];
        let value = self.builder.ins().ireduce(types::I8, result);
        self.builder.ins().jump(done, &[value.into()]);
        self.builder.switch_to_block(done);
        self.builder.block_params(done)[0]
    }
}
