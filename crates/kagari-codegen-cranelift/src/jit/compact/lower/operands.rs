//! Outgoing scalar moves capture SSA values. Only an actual transfer
//! to a bank consumer materializes its verified inputs.
use super::{BodyLowering, scalar_type};
use crate::{
    internal_error,
    jit::compact::{banks::offset, check_cancel},
};
use cranelift_codegen::ir::{self, InstBuilder, MemFlagsData, types};
use cranelift_frontend::Variable;
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_exec::{
    abi::representation::ValueType,
    jit::{JitBanks, ScalarSnapshot, ScalarValue, ScalarWindow},
};
use std::{mem::offset_of, ops::Range};

impl BodyLowering<'_> {
    // A partial expansion may use only a small part of the callee.
    // Allocate variables only for captures and joins it actually emits.
    fn capture(&mut self, id: usize) -> Result<(ValueType, Variable), BackendCompileError> {
        if let Some(&var) = self.captured.get(&id) {
            return Ok(var);
        }
        let Some(&ScalarValue::Captured(ty)) = self.arguments.and_then(|ssa| ssa.values.get(id))
        else {
            return Err(internal_error("unknown captured scalar"));
        };
        let var = (ty, self.builder.declare_var(scalar_type(ty)?));
        self.captured.insert(id, var);
        Ok(var)
    }

    /// Each successor parameter has a distinct home. A branch can
    /// supply both arms before selecting one without clobbering inputs.
    pub(super) fn transfer(
        &mut self,
        block: usize,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        let Some(ssa) = self.arguments else {
            return Ok(());
        };
        let start = ssa.transfers.partition_point(|&(pred, ..)| pred < block);
        for &(pred, src, dst) in &ssa.transfers[start..] {
            if pred != block {
                break;
            }
            check_cancel(cancel)?;
            let (_, from) = self.capture(src)?;
            let (_, to) = self.capture(dst)?;
            let value = self.builder.use_var(from);
            self.builder.def_var(to, value);
        }
        Ok(())
    }

    pub(super) fn capture_argument(
        &mut self,
        id: usize,
        src: u32,
    ) -> Result<(), BackendCompileError> {
        let (ty, var) = self.capture(id)?;
        let value = self.read_as(src, ty)?;
        self.builder.def_var(var, value);
        Ok(())
    }

    pub(super) fn arguments(
        &self,
        snapshot: ScalarSnapshot,
    ) -> Result<Range<usize>, BackendCompileError> {
        let count = usize::from(snapshot.count);
        if count == 0 {
            return Ok(0..0);
        }
        let ssa = self
            .arguments
            .ok_or_else(|| internal_error("missing scalar arguments"))?;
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
        let ssa = self.arguments.expect("resolved scalar arguments");
        let id = ssa.operands[operand] as usize;
        match ssa.values[id] {
            ScalarValue::Local(slot) => self.read(u32::from(slot)),
            ScalarValue::Captured(_) => {
                let (ty, var) = self.capture(id)?;
                let value = self.builder.use_var(var);
                Ok((ty, value))
            }
        }
    }

    pub(super) fn argument_bits(
        &mut self,
        operand: usize,
    ) -> Result<ir::Value, BackendCompileError> {
        let (ty, value) = self.argument(operand)?;
        Ok(self.pack_scalar(ty, value))
    }

    pub(super) fn scalar_stage(&mut self) -> ir::Value {
        self.header_word(self.runtime, offset_of!(JitBanks, staged))
    }

    pub(super) fn physical_scalars(&mut self) -> ir::Value {
        self.header_word(self.runtime, offset_of!(JitBanks, scalars))
    }

    fn scalar_bank(&mut self) -> ir::Value {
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

    /// Only a pending frame needs a map of initialized words. Standalone
    /// entries always write directly to an already published scalar bank.
    fn describe_inputs(&mut self, ranges: [ScalarWindow; 2]) {
        if self.out.is_some() {
            return;
        }
        // Private entries are selected only on little-endian 64-bit ISAs.
        let [a, b] = ranges;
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
    }

    pub(super) fn effect_inputs(
        &mut self,
        inputs: [Option<u32>; 2],
    ) -> Result<(), BackendCompileError> {
        let [a, b] = inputs;
        let Some(first) = a.or(b) else { return Ok(()) };
        let second = b.unwrap_or(first);
        let bank = self.scalar_bank();
        let mut ranges = [ScalarWindow::default(); 2];
        for (i, slot) in [first.min(second), first.max(second)]
            .into_iter()
            .enumerate()
        {
            if i == 1 && first == second {
                break;
            }
            let bits = self.read_bits(slot)?;
            self.builder
                .ins()
                .store(MemFlagsData::trusted(), bits, bank, offset(slot, 8)?);
            ranges[i] = ScalarWindow {
                base: slot
                    .try_into()
                    .map_err(|_| internal_error("invalid scalar effect index"))?,
                count: 1,
            };
        }
        self.describe_inputs(ranges);
        Ok(())
    }

    /// A noncollecting leaf borrows only these initialized words. It never
    /// transfers the frame, even when it declines the operation.
    pub(super) fn spill_window(
        &mut self,
        snapshot: ScalarSnapshot,
    ) -> Result<(), BackendCompileError> {
        if snapshot.count == 0 {
            return Ok(());
        }
        let bank = self.scalar_bank();
        for (i, operand) in self.arguments(snapshot)?.enumerate() {
            check_cancel(self.cancel)?;
            let slot = u32::from(snapshot.base) + i as u32;
            let bits = self.argument_bits(operand)?;
            self.builder
                .ins()
                .store(MemFlagsData::trusted(), bits, bank, offset(slot, 8)?);
        }
        Ok(())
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
        self.describe_inputs([ScalarWindow { base, count }, ScalarWindow::default()]);
        Ok(())
    }
}
