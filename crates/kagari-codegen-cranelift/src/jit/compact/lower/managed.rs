//! Short, non-collecting accesses to admitted Runtime banks.
//! Never retain a bank base or interior pointer across a stateful callback.
mod enumeration;
mod substitute;

use std::{mem::offset_of, ops::Range};

use cranelift_codegen::ir::{self, InstBuilder, MemFlagsData, condcodes::IntCC, types};
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_exec::{
    abi::representation::ValueType,
    heap::{self, ArrayKind},
    jit::{
        ClosureInputs, FieldLayout, FieldShape, InstalledOp, JitBanks, JitBody, JitVmCtx,
        ScalarOperand, ScalarPrimitive, Transfer,
    },
    numeric_exec::payload::operation::FloatType,
};

use super::{BodyLowering, Inputs, import_callback};
use crate::internal_error;

fn offset(slot: u32, width: u32) -> Result<i32, BackendCompileError> {
    slot.checked_mul(width)
        .and_then(|n| i32::try_from(n).ok())
        .ok_or_else(|| internal_error("Compact bank offset exceeds CLIF range"))
}

// The window belongs to the active body. Its start can be beyond the
// prefix cached in SSA. Check the complete extent before narrowing slots.
pub(super) fn root_window(
    body: &JitBody,
    pointer: ir::Type,
) -> Result<Range<u32>, BackendCompileError> {
    let end = body
        .local_refs
        .checked_add(body.outgoing_refs)
        .and_then(|end| u32::try_from(end).ok())
        .ok_or_else(|| internal_error("invalid Compact JIT root window"))?;
    if let Some(last) = end.checked_sub(1) {
        offset(last, pointer.bytes())?;
    }
    Ok(body.local_refs as u32..end)
}

impl BodyLowering<'_> {
    pub(super) fn bind_array_length(
        &mut self,
        root: u32,
        count: ScalarOperand,
    ) -> Result<(), BackendCompileError> {
        // The sole writer dominates each direct use. Re-executing the
        // constructor in a loop captures the new allocation's count.
        let length = match count {
            ScalarOperand::Slot(slot) => self.read_bits(slot)?,
            ScalarOperand::Immediate(n) => self.builder.ins().iconst(types::I64, i64::from(n)),
        };
        let count = self.builder.declare_var(types::I64);
        self.builder.def_var(count, length);
        if self.region.is_some() || self.array_lengths.insert(root, count).is_some() {
            return Err(internal_error("invalid Compact array binding"));
        }
        Ok(())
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
            import_callback(&mut self.builder, [self.pointer; 2], types::I32)
        });
        let pc = self.builder.ins().iconst(self.pointer, pc as i64);
        let callback = self.header_word(self.vmctx, offset_of!(JitVmCtx, effect));
        let status = self.invoke(signature, callback, &[self.runtime, pc]);
        self.resume(status)?;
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
        self.header_word(self.runtime, offset_of!(JitBanks, scalars))
    }

    pub(super) fn scalar_bank(&mut self) -> ir::Value {
        debug_assert!(self.region.is_none());
        let physical = self.physical_scalars();
        if self.out.is_some() {
            return physical;
        }
        // A private body may have entered from its external C adapter,
        // or published its chain during an earlier stateful transfer.
        let pending = self.header_word(self.runtime, offset_of!(JitBanks, pending));
        let staged = self.scalar_stage();
        self.builder.ins().select(pending, staged, physical)
    }

    fn physical_roots(&mut self) -> ir::Value {
        self.header_word(self.runtime, offset_of!(JitBanks, roots))
    }

    pub(super) fn refresh_roots(&mut self) -> Result<(), BackendCompileError> {
        debug_assert!(self.region.is_none());
        if !self.root_vars.is_empty() {
            let roots = self.physical_roots();
            self.builder.def_var(self.root_base, roots);
            for i in 0..self.root_vars.len() {
                let value = self.bank_word(roots, i as u32)?;
                self.builder.def_var(self.root_vars[i], value);
            }
        }
        Ok(())
    }

    pub(super) fn roots(&mut self) -> ir::Value {
        debug_assert!(self.region.is_none());
        if self.root_vars.is_empty() {
            self.physical_roots()
        } else {
            self.builder.use_var(self.root_base)
        }
    }

    pub(super) fn load_root(&mut self, src: u32) -> Result<ir::Value, BackendCompileError> {
        if let Some(&var) = self.root_vars.get(src as usize) {
            return Ok(self.builder.use_var(var));
        }
        if self.region.is_some() {
            return Err(internal_error("unknown private root"));
        }
        let roots = self.roots();
        self.bank_word(roots, src)
    }

    /// Region outputs follow the typed locals as packed words. A
    /// physical operation can share one bank address across all inputs.
    fn load_staged(
        &mut self,
        bank: &mut Option<ir::Value>,
        slot: u32,
    ) -> Result<ir::Value, BackendCompileError> {
        if self.region.is_some() {
            return self.read_as(slot, ValueType::U64);
        }
        let base = *bank.get_or_insert_with(|| self.scalar_bank());
        self.bank_word(base, slot)
    }

    pub(super) fn input_scalar(
        &mut self,
        inputs: &Inputs,
        bank: &mut Option<ir::Value>,
        base: u32,
        i: u8,
    ) -> Result<ir::Value, BackendCompileError> {
        if let Some(&src) = inputs
            .sources()
            .get(usize::from(inputs.refs) + usize::from(i))
        {
            return self.read_bits(src);
        }
        self.load_staged(bank, base + u32::from(i))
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

    pub(super) fn clear_outgoing(&mut self) -> Result<(), BackendCompileError> {
        let window = self.outgoing_refs.clone();
        if window.is_empty() {
            return Ok(());
        }
        // Wider windows remain legal for bodies using Runtime handoff.
        if window.len() > JitBody::CLEAR_LIMIT {
            return Err(internal_error("oversized Compact JIT root clear"));
        }
        let null = self.builder.ins().iconst(self.pointer, 0);
        for slot in window {
            self.store_root(slot, null)?;
        }
        Ok(())
    }

    pub(super) fn store_root(
        &mut self,
        dst: u32,
        value: ir::Value,
    ) -> Result<(), BackendCompileError> {
        if let Some(&var) = self.root_vars.get(dst as usize) {
            self.builder.def_var(var, value);
            if self.region.is_some() {
                // The same typed parameter may now name a different fixed array.
                if let Some(&count) = self.array_lengths.get(&dst) {
                    let length = self.physical_length(value);
                    self.builder.def_var(count, length);
                }
                return Ok(());
            }
        } else if self.region.is_some() {
            return Err(internal_error("unknown private root"));
        }
        // Allocation and result publication always write through. Only a
        // local copy may wait until the next observable transition.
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
        slot: u32,
        dst: u32,
    ) -> Result<(), BackendCompileError> {
        let miss = self.miss_block();
        let base = self.header_word(self.runtime, offset_of!(JitBanks, static_roots));
        let value = self.bank_word(base, slot)?;
        // A ready value may be an immediate enum. Cold, initializing and
        // failed cells all retain null and need the original effect.
        let ready = self.builder.ins().icmp_imm_u(IntCC::NotEqual, value, 0);
        self.require(ready, miss);
        self.store_root(dst, value)?;
        self.recover(miss, |this| this.effect(pc, [None, None], None))
    }

    pub(super) fn literal(&mut self, dst: u32, index: u32) -> Result<(), BackendCompileError> {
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
        if self.region.is_none() && dst < u32::BITS && self.copies & (1 << dst) != 0 {
            self.builder.def_var(self.root_vars[dst as usize], value);
            return Ok(());
        }
        self.store_root(dst, value)
    }

    // On a path without a copy, the current definition is the original
    // local or a later write-through value. Never publish outgoing slots.
    pub(super) fn publish_copies(&mut self) -> Result<(), BackendCompileError> {
        debug_assert!(self.region.is_none());
        let mut copies = self.copies;
        if copies == 0 {
            return Ok(());
        }
        let base = self.roots();
        while copies != 0 {
            let dst = copies.trailing_zeros();
            copies &= copies - 1;
            let value = self.load_root(dst)?;
            self.store_word(base, dst, value)?;
        }
        Ok(())
    }

    pub(super) fn stage_bank(&mut self, dst: u32, src: u32) -> Result<(), BackendCompileError> {
        let (ty, value) = self.read(src)?;
        let bits = self.pack_scalar(ty, value);
        if self.region.is_some() {
            return self.write(dst, ValueType::U64, bits);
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
        src: u32,
        object: ir::Value,
        offset: i32,
        miss: ir::Block,
    ) -> Result<(), BackendCompileError> {
        let child = self.load_root(src)?;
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
        let offset = displacement(layout, transfer)?;
        let ptr = self.load_root(receiver)?;
        let miss = self.variant_guard(ptr, layout);
        match transfer {
            Transfer::WriteRoot(src) => {
                // Displacement permits a root write only on an ordinary Struct.
                let miss = self.miss_block();
                self.store_edge(src, ptr, offset, miss)?;
                return self.fallback(miss, pc, None, transfer);
            }
            Transfer::ReadRoot(dst) => {
                let value = self.payload_load(types::I64, ptr, offset);
                self.store_root(dst, value)?;
            }
            Transfer::ReadScalar(dst) => {
                let bits = self.payload_load(types::I64, ptr, offset);
                self.write_bits(dst, bits)?;
            }
            Transfer::WriteScalar(src) => {
                let bits = self.read_bits(src)?;
                self.payload_store(ptr, offset, bits);
            }
        }
        if let Some(miss) = miss {
            self.fallback(miss, pc, None, transfer)?;
        }
        Ok(())
    }

    /// A verified interface box and a closure have immutable argument
    /// words after their header. The owner stays rooted during the read.
    fn prefix_word(&mut self, owner: ir::Value, index: u16) -> ir::Value {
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
        inputs: ClosureInputs,
    ) -> Result<(Vec<ir::Value>, Vec<ir::Value>), BackendCompileError> {
        let refs = u16::from(inputs.refs);
        let scalars = u16::from(inputs.scalars);
        if refs + scalars == 0 {
            return Ok((Vec::new(), Vec::new()));
        }
        let ptr = self.load_root(inputs.receiver)?;
        let mut load = |i| self.prefix_word(ptr, i);
        Ok((
            (0..refs).map(&mut load).collect(),
            (refs..refs + scalars).map(load).collect(),
        ))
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
    let write = matches!(transfer, Transfer::WriteScalar(_) | Transfer::WriteRoot(_));
    let reference = matches!(transfer, Transfer::ReadRoot(_) | Transfer::WriteRoot(_));
    let (start, count) = if reference {
        (0, layout.refs)
    } else {
        (layout.refs, layout.scalars)
    };
    let writable =
        layout.shape == FieldShape::Struct || (layout.shape == FieldShape::Cell && !reference);
    if layout.ordinal >= count || (write && !writable) {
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
        let position = self.read_bits(index)?;
        let ptr = self.load_root(receiver)?;
        let length = if let Some(&count) = self.array_lengths.get(&receiver) {
            self.builder.use_var(count)
        } else {
            self.physical_length(ptr)
        };
        let base = self.element(ptr, position, length, kind, miss);
        match transfer {
            Transfer::WriteRoot(src) => self.store_edge(src, base, 0, miss)?,
            Transfer::ReadRoot(dst) => {
                // Fixed arrays are fully initialized. Only Buffer can have holes.
                let child = self.load_element(base, ArrayKind::Ref)?;
                self.store_root(dst, child)?;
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

    // An admitted String owns exactly this many UTF-8 bytes. For
    // arrays and Buffer the same field counts physical elements.
    fn physical_length(&mut self, ptr: ir::Value) -> ir::Value {
        let length =
            self.builder
                .ins()
                .load(types::I32, MemFlagsData::trusted(), ptr, heap::AUX as i32);
        self.builder.ins().uextend(types::I64, length)
    }

    // Verification or an installed primitive fixes the exact array storage.
    // Check even zero-width Unit before addressing any element.
    fn element(
        &mut self,
        ptr: ir::Value,
        position: ir::Value,
        length: ir::Value,
        kind: ArrayKind,
        miss: ir::Block,
    ) -> ir::Value {
        // Negative and high-bit indices fail before any narrowing or scaling.
        let in_range = self
            .builder
            .ins()
            .icmp(IntCC::UnsignedLessThan, position, length);
        self.require(in_range, miss);
        // A zero displacement lets the ISA fold scaling into the memory operation.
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
            let raw = self.payload_load(element_type(kind)?, base, 0);
            self.extend_element(kind, raw)
        })
    }

    pub(super) fn primitive(
        &mut self,
        pc: usize,
        kind: InstalledOp,
        [receiver, index]: [u32; 2],
        inputs: &Inputs,
    ) -> Result<(), BackendCompileError> {
        let miss = self.miss_block();
        let active = self.builder.ins().load(
            types::I8,
            MemFlagsData::trusted(),
            self.vmctx,
            offset_of!(JitVmCtx, installed_primitives) as i32,
        );
        self.require(active, miss);
        let mut bank = None;
        let scalar = match kind {
            InstalledOp::NativeLeaf { slot, dst } => {
                // Inputs already occupy the ordinary call windows. A miss
                // retains both, including the receiver and full-width offsets.
                debug_assert!(self.region.is_none());
                let leaf = self.header_word(self.vmctx, offset_of!(JitVmCtx, native_leaf));
                let enabled = self.builder.ins().icmp_imm_u(IntCC::NotEqual, leaf, 0);
                self.require(enabled, miss);
                let sig = import_callback(
                    &mut self.builder,
                    [self.pointer, types::I32, types::I32, types::I32],
                    self.pointer,
                );
                let [target, refs, scalars] = [slot, receiver, index]
                    .map(|n| self.builder.ins().iconst(types::I32, i64::from(n)));
                let slot = self.invoke(sig, leaf, &[self.runtime, target, refs, scalars]);
                let valid = self.builder.ins().icmp_imm_u(IntCC::NotEqual, slot, 0);
                self.require(valid, miss);
                if let Some(dst) = dst {
                    self.store_root(dst, slot)?;
                }
                None
            }
            InstalledOp::Sqrt(width, dst) => {
                let ty = match width {
                    FloatType::F32 => ValueType::F32,
                    FloatType::F64 => ValueType::F64,
                };
                let bits = self.input_scalar(inputs, &mut bank, index, 0)?;
                let value = self.unpack_scalar(ty, bits)?;
                let result = self.builder.ins().sqrt(value);
                self.write(dst, ty, result)?;
                Some(dst)
            }
            InstalledOp::Scalar(
                ScalarPrimitive::StringLength | ScalarPrimitive::ArrayLength,
                dst,
            ) => {
                let ptr = self.load_root(inputs.root(receiver, 0))?;
                let value = self.physical_length(ptr);
                self.write_bits(dst, value)?;
                Some(dst)
            }
            kind => {
                let ptr = self.load_root(inputs.root(receiver, 0))?;
                let length = self.physical_length(ptr);
                let position = self.input_scalar(inputs, &mut bank, index, 0)?;
                match kind {
                    InstalledOp::Scalar(ScalarPrimitive::Read(element), dst)
                        if !matches!(
                            element,
                            ArrayKind::Ref | ArrayKind::Unit | ArrayKind::Never
                        ) =>
                    {
                        let base = self.element(ptr, position, length, element, miss);
                        let bits = self.load_element(base, element)?;
                        self.write_bits(dst, bits)?;
                        Some(dst)
                    }
                    InstalledOp::ReadRoot(dst) => {
                        let base = self.element(ptr, position, length, ArrayKind::Ref, miss);
                        let edge = self.load_element(base, ArrayKind::Ref)?;
                        // A vacant Buffer slot is a canonical provider error.
                        let valid = self.builder.ins().icmp_imm_u(IntCC::NotEqual, edge, 0);
                        self.require(valid, miss);
                        self.store_root(dst, edge)?;
                        None
                    }
                    InstalledOp::Write(element) => {
                        let base = self.element(ptr, position, length, element, miss);
                        if element == ArrayKind::Ref {
                            // Admission excludes any reachable Host proxy.
                            // Storage and parking checks are both vacuous.
                            self.store_edge(inputs.root(receiver, 1), base, 0, miss)?;
                        } else {
                            let bits = self.input_scalar(inputs, &mut bank, index, 1)?;
                            self.store_element(element, base, bits, miss)?;
                        }
                        None
                    }
                    _ => return Err(internal_error("invalid installed element operation")),
                }
            }
        };
        self.retire_inline()?;
        self.recover(miss, |this| {
            this.stage_sources(inputs.sources(), inputs.refs, [receiver, index], None)?;
            this.call_with_banks(pc, scalar)
        })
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
        let [alen, blen] = [a, b].map(|ptr| self.physical_length(ptr));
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
        let sig = import_callback(&mut self.builder, [self.pointer; 3], types::I32);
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
