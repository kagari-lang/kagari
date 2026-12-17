//! Outgoing scalar moves capture SSA values. Only an actual transfer
//! to a bank consumer materializes its verified inputs.
use super::BodyLowering;
use crate::{
    internal_error,
    jit::compact::{abi, banks::offset, check_cancel},
};
use cranelift_codegen::ir::{self, InstBuilder, MemFlagsData, types};
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_exec::{
    abi::representation::ValueType,
    jit::{DirectCall, JitBanks, JitBody, ScalarSnapshot, ScalarWindow},
    layout::transport::ScalarGroup,
};
use std::{cmp::Reverse, mem::offset_of, ops::Range};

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
        implicit: usize,
        captures: &[ir::Value],
        mut bind: impl FnMut(ValueType, ir::Value) -> Result<(), BackendCompileError>,
    ) -> Result<(), BackendCompileError> {
        let operands = self.arguments(site.args.scalars)?;
        if implicit + captures.len() + operands.len() != body.param_count {
            return Err(internal_error("inconsistent direct scalar arity"));
        }
        let params = body
            .slots
            .get(implicit..body.param_count)
            .ok_or_else(|| internal_error("invalid direct scalar parameters"))?;
        let (prefix, users) = params.split_at(captures.len());
        for (&ty, &bits) in prefix.iter().zip(captures) {
            check_cancel(self.cancel)?;
            let value = abi::unpack_scalar(&mut self.builder, ty, bits)?;
            bind(ty, value)?;
        }
        for (&ty, operand) in users.iter().zip(operands) {
            check_cancel(self.cancel)?;
            let (actual, value) = self.argument(operand)?;
            if actual != ty {
                return Err(internal_error("mismatched direct scalar parameter"));
            }
            bind(ty, value)?;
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
        let pending = self.pending_depth();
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
        inputs: [Option<ScalarGroup<u32>>; 2],
    ) -> Result<(), BackendCompileError> {
        let [a, b] = inputs;
        let Some(first) = a.or(b) else { return Ok(()) };
        // A group occupies one contiguous physical range. Its component
        // definitions can be unrelated after SSA renaming. Keep ranges
        // ordered and disjoint for overlapping pending frame publication.
        let input = |ids: ScalarGroup<u32>| {
            self.flow.group_types(ids)?;
            Ok::<_, BackendCompileError>((self.flow.scalar_home(ids.as_slice()[0])?, ids))
        };
        let mut pair = [input(first)?, input(b.unwrap_or(first))?];
        pair.sort_unstable_by_key(|&(home, ids)| (home, Reverse(ids.width())));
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
        self.describe_inputs(ranges);
        Ok(())
    }

    /// A noncollecting leaf borrows only these initialized words. It never
    /// transfers the frame, even when it declines the operation.
    pub(super) fn spill_window(
        &mut self,
        snapshot: ScalarSnapshot,
    ) -> Result<ir::Value, BackendCompileError> {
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
        self.describe_inputs([ScalarWindow { base, count }, ScalarWindow::default()]);
        Ok(())
    }
}
