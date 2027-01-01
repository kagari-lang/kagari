//! Outgoing scalar moves capture SSA values. Only an actual transfer
//! to a bank consumer materializes its verified inputs.
use super::{BodyLowering, call::stack_words};
use crate::{
    internal_error,
    jit::compact::{banks::offset, check_cancel},
};
use cranelift_codegen::ir::{self, InstBuilder, MemFlagsData, types};
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_exec::{
    abi::representation::ValueType,
    jit::{JitBanks, ScalarSnapshot, ScalarWindow},
    layout::transport::ScalarGroup,
};
use std::{
    cmp::Reverse,
    mem::{offset_of, take},
    ops::Range,
};

impl BodyLowering<'_> {
    pub(super) fn read(
        &mut self,
        index: u32,
    ) -> Result<(ValueType, ir::Value), BackendCompileError> {
        // Definite initialization on reachable paths is proved by Compact verification.
        self.flow.read(&mut self.builder, index)
    }

    pub(super) fn read_as(
        &mut self,
        index: u32,
        expected: ValueType,
    ) -> Result<ir::Value, BackendCompileError> {
        let (ty, value) = self.read(index)?;
        if ty != expected {
            return Err(internal_error("mismatched Compact JIT operand type"));
        }
        Ok(value)
    }

    pub(super) fn write(
        &mut self,
        index: u32,
        ty: ValueType,
        value: ir::Value,
    ) -> Result<(), BackendCompileError> {
        let (slot_ty, var) = self.flow.value(index)?;
        if slot_ty != ty {
            return Err(internal_error("mismatched Compact JIT destination type"));
        }
        self.builder
            .try_def_var(var, value)
            .map_err(|_| internal_error("mismatched CLIF type for Compact JIT destination"))
    }

    // Packed payloads use integer bits of the native register width.
    // Only a Runtime word needs conversion to the full carrier.
    pub(super) fn scalar_bits(&mut self, ty: ValueType, value: ir::Value) -> ir::Value {
        let width = match ty {
            ValueType::F32 => types::I32,
            ValueType::F64 => types::I64,
            _ => return value,
        };
        self.builder
            .ins()
            .bitcast(width, MemFlagsData::new(), value)
    }

    pub(super) fn pack_scalar(&mut self, ty: ValueType, value: ir::Value) -> ir::Value {
        let bits = self.scalar_bits(ty, value);
        match ty {
            ValueType::I64 | ValueType::U64 | ValueType::F64 => bits,
            ValueType::I32 => self.builder.ins().sextend(types::I64, bits),
            ValueType::F32 | ValueType::Unit | ValueType::Bool | ValueType::Char => {
                self.builder.ins().uextend(types::I64, bits)
            }
            _ => unreachable!("only scalar slot types are declared"),
        }
    }

    pub(super) fn arguments(
        &self,
        snapshot: ScalarSnapshot,
    ) -> Result<Range<usize>, BackendCompileError> {
        let count = usize::from(snapshot.count);
        if count == 0 {
            return Ok(0..0);
        }
        let ssa = &self.flow.body.ssa;
        let first = snapshot.first as usize;
        let end = first
            .checked_add(count)
            .filter(|&end| end <= ssa.operands.len())
            .ok_or_else(|| internal_error("incorrect scalar argument range"))?;
        Ok(first..end)
    }

    pub(super) fn argument(
        &mut self,
        operand: usize,
    ) -> Result<(ValueType, ir::Value), BackendCompileError> {
        self.read(self.flow.body.ssa.operands[operand])
    }

    pub(super) fn argument_bits(
        &mut self,
        operand: usize,
    ) -> Result<ir::Value, BackendCompileError> {
        let (ty, value) = self.argument(operand)?;
        Ok(self.pack_scalar(ty, value))
    }

    // Keep frame coordinates even for sparse inputs. Only the described
    // words may be read on entry; outputs become readable on success.
    pub(super) fn reserve_scalars(&mut self) -> Result<(), BackendCompileError> {
        if self.out.is_none() && self.frame.scalars.is_none() {
            let body = self.flow.body;
            let words = body
                .slots
                .len()
                .checked_add(body.outgoing_scalars)
                .filter(|&n| n != 0 && n <= i32::MAX as usize / size_of::<u64>())
                .ok_or_else(|| internal_error("invalid private scalar window"))?;
            self.frame.scalars = Some(stack_words(&mut self.builder, words));
        }
        Ok(())
    }

    pub(super) fn scalar_bank(&mut self) -> ir::Value {
        if self.out.is_some() {
            return self.header_word(self.runtime, offset_of!(JitBanks, scalars));
        }
        let slot = self.frame.scalars.expect("reserved private scalar window");
        self.builder.ins().stack_addr(self.pointer, slot, 0)
    }

    pub(super) fn expose_scalars(&mut self) -> ir::Value {
        let Some(slot) = self.frame.scalars else {
            return self.builder.ins().iconst(self.pointer, 0);
        };
        // Private entries are selected only on little-endian 64-bit ISAs.
        let [a, b] = take(&mut self.frame.inputs);
        let bits = u64::from(a.base)
            | (u64::from(a.count) << 16)
            | (u64::from(b.base) << 32)
            | (u64::from(b.count) << 48);
        let value = self.builder.ins().iconst(types::I64, bits as i64);
        self.builder.ins().store(
            MemFlagsData::trusted(),
            value,
            self.runtime,
            offset_of!(JitBanks, inputs) as i32,
        );
        self.builder.ins().stack_addr(self.pointer, slot, 0)
    }

    pub(super) fn effect_inputs(
        &mut self,
        inputs: [Option<ScalarGroup<u32>>; 2],
    ) -> Result<(), BackendCompileError> {
        let [a, b] = inputs;
        let Some(first) = a.or(b) else { return Ok(()) };
        // A group occupies one contiguous physical range. Its component
        // definitions can be unrelated after SSA renaming. Keep ranges
        // ordered and disjoint so each initialized word transfers once.
        let input = |ids: ScalarGroup<u32>| {
            self.flow.group_types(ids)?;
            Ok::<_, BackendCompileError>((self.flow.scalar_home(ids.as_slice()[0])?, ids))
        };
        let mut pair = [input(first)?, input(b.unwrap_or(first))?];
        pair.sort_unstable_by_key(|&(home, ids)| (home, Reverse(ids.width())));
        self.reserve_scalars()?;
        let bank = self.scalar_bank();
        let mut ranges = [ScalarWindow::default(); 2];
        for (i, (home, ids)) in pair.into_iter().enumerate() {
            if i == 1 {
                let start = usize::from(home - pair[0].0);
                let previous = pair[0].1.as_slice();
                if start < previous.len() {
                    if previous.get(start..start + ids.width()) != Some(ids.as_slice()) {
                        return Err(internal_error("overlapping frame effect inputs"));
                    }
                    break;
                }
            }
            for (lane, &id) in ids.as_slice().iter().enumerate() {
                let bits = self.read_bits(id)?;
                self.builder.ins().store(
                    MemFlagsData::trusted(),
                    bits,
                    bank,
                    offset(u32::from(home) + lane as u32, 8)?,
                );
            }
            ranges[i] = ScalarWindow {
                base: home,
                count: ids.width() as u16,
            };
        }
        self.frame.inputs = ranges;
        Ok(())
    }

    /// A noncollecting leaf borrows only these initialized words. It never
    /// transfers the frame, even when it declines the operation.
    pub(super) fn spill_window(
        &mut self,
        snapshot: ScalarSnapshot,
    ) -> Result<ir::Value, BackendCompileError> {
        if snapshot.count == 0 {
            return Ok(self.builder.ins().iconst(self.pointer, 0));
        }
        let body = self.flow.body;
        let end = usize::from(snapshot.base) + usize::from(snapshot.count);
        if end > body.slots.len().saturating_add(body.outgoing_scalars) {
            return Err(internal_error("invalid scalar snapshot window"));
        }
        self.reserve_scalars()?;
        let bank = self.scalar_bank();
        for (i, operand) in self.arguments(snapshot)?.enumerate() {
            check_cancel(self.cancel)?;
            let slot = u32::from(snapshot.base) + i as u32;
            let bits = self.argument_bits(operand)?;
            self.builder
                .ins()
                .store(MemFlagsData::trusted(), bits, bank, offset(slot, 8)?);
        }
        Ok(self
            .builder
            .ins()
            .iadd_imm_s(bank, i64::from(snapshot.base) * 8))
    }

    pub(super) fn consumer_inputs(
        &mut self,
        snapshot: ScalarSnapshot,
    ) -> Result<(), BackendCompileError> {
        if snapshot.count == 0 {
            return Ok(());
        }
        self.spill_window(snapshot)?;
        let ScalarSnapshot { base, count, .. } = snapshot;
        self.frame.inputs = [ScalarWindow { base, count }, ScalarWindow::default()];
        Ok(())
    }
}
