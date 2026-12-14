//! Initialize verified small tails only after a non-collecting reservation.
use super::BodyLowering;
use cranelift_codegen::ir::{
    AbiParam, InstBuilder, MemFlagsData, Signature, condcodes::IntCC, types,
};
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_exec::{
    heap,
    jit::{Allocation, JitVmCtx},
};
use std::mem::offset_of;

impl BodyLowering<'_> {
    pub(super) fn allocate(&mut self, plan: &Allocation) -> Result<(), BackendCompileError> {
        let miss = self.builder.create_block();
        self.builder.set_cold_block(miss);
        let join = self.builder.create_block();
        let flags = MemFlagsData::trusted();
        let reserve = self.builder.ins().load(
            self.pointer,
            flags,
            self.vmctx,
            offset_of!(JitVmCtx, reserve) as i32,
        );
        let enabled = self.builder.ins().icmp_imm_u(IntCC::NotEqual, reserve, 0);
        self.require(enabled, miss);
        for i in 0..plan.counts[0] {
            let word = self.load_root(plan.bases[0] + u32::from(i))?;
            let valid = self.builder.ins().icmp_imm_u(IntCC::NotEqual, word, 0);
            self.require(valid, miss);
        }
        let mut signature = Signature::new(self.builder.func.signature.call_conv);
        signature.params.extend([AbiParam::new(self.pointer); 2]);
        signature.returns.push(AbiParam::new(self.pointer));
        let sig = self.builder.import_signature(signature);
        let request = self
            .builder
            .ins()
            .iconst(self.pointer, i64::from(plan.request));
        let call = self
            .builder
            .ins()
            .call_indirect(sig, reserve, &[self.runtime, request]);
        let slot = self.builder.inst_results(call)[0];
        let success = self.builder.ins().icmp_imm_u(IntCC::NotEqual, slot, 0);
        self.require(success, miss);
        // Reservation never moves either bank. No further failure edge
        // until the initialized object is in its destination root.
        let header = self.builder.ins().iconst(types::I64, plan.header as i64);
        self.builder.ins().store(flags, header, slot, 0);
        let mut offset = heap::HEADER;
        for (bank, count) in plan.counts.iter().copied().enumerate() {
            if count == 0 {
                continue;
            }
            let base = if bank == 0 {
                self.roots()
            } else {
                self.scalar_bank()
            };
            for index in 0..count {
                let word = self.bank_word(base, plan.bases[bank] + u32::from(index))?;
                self.builder.ins().store(flags, word, slot, offset);
                offset += 8;
            }
        }
        self.store_root(plan.dst, slot)?;
        self.clear_outgoing(plan.first_out, plan.clear)?;
        self.builder.ins().jump(join, &[]);
        self.builder.switch_to_block(miss);
        self.effect(plan.pc, [None, None], None)?;
        self.builder.ins().jump(join, &[]);
        self.builder.switch_to_block(join);
        Ok(())
    }
}
