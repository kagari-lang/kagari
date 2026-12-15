//! Outgoing scalar moves capture SSA values. Only an actual transfer
//! to a bank consumer materializes its verified inputs.
use super::BodyLowering;
use crate::{
    internal_error,
    jit::compact::{abi, banks::offset, check_cancel},
};
use cranelift_codegen::ir::{self, InstBuilder, MemFlagsData, types};
use cranelift_frontend::FunctionBuilder;
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_exec::{
    abi::representation::ValueType,
    jit::{DirectCall, JitBanks, JitBody, ScalarSnapshot, ScalarWindow},
};
use std::{mem::offset_of, ops::Range};

impl BodyLowering<'_> {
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

    /// Machine calls and expanded regions bind the same evaluated operands.
    /// Only closure fields still arrive as packed words.
    pub(super) fn bind_scalars(
        &mut self,
        site: &DirectCall,
        body: &JitBody,
        captures: &[ir::Value],
        mut bind: impl FnMut(
            &mut FunctionBuilder<'_>,
            u32,
            ir::Value,
        ) -> Result<(), BackendCompileError>,
    ) -> Result<(), BackendCompileError> {
        let operands = self.arguments(site.args.scalars)?;
        if captures.len() + operands.len() != body.param_count
            || body.param_count > usize::from(site.extents[1])
        {
            return Err(internal_error("inconsistent direct scalar arity"));
        }
        let params = body
            .slots
            .get(..body.param_count)
            .ok_or_else(|| internal_error("invalid direct scalar parameters"))?;
        let (prefix, users) = params.split_at(captures.len());
        for (index, (&ty, &bits)) in prefix.iter().zip(captures).enumerate() {
            check_cancel(self.cancel)?;
            let value = abi::unpack_scalar(&mut self.builder, ty, bits)?;
            bind(&mut self.builder, index as u32, value)?;
        }
        for (index, (&ty, operand)) in users.iter().zip(operands).enumerate() {
            check_cancel(self.cancel)?;
            let (actual, value) = self.argument(operand)?;
            if actual != ty {
                return Err(internal_error("mismatched direct scalar parameter"));
            }
            bind(&mut self.builder, (captures.len() + index) as u32, value)?;
        }
        Ok(())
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
        // Pending ranges are ordered by physical bank coordinate. Their
        // definition IDs follow evaluation order and need not be monotonic.
        let input = |id| Ok::<_, BackendCompileError>((self.flow.scalar_home(id)?, id));
        let mut pair = [input(first)?, input(b.unwrap_or(first))?];
        pair.sort_unstable();
        let bank = self.scalar_bank();
        let mut ranges = [ScalarWindow::default(); 2];
        for (i, (home, id)) in pair.into_iter().enumerate() {
            if i == 1 && pair[0].0 == home {
                break;
            }
            let bits = self.read_bits(id)?;
            self.builder.ins().store(
                MemFlagsData::trusted(),
                bits,
                bank,
                offset(u32::from(home), 8)?,
            );
            ranges[i] = ScalarWindow {
                base: home,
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
