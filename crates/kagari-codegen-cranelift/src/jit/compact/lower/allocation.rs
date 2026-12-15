//! Initialize verified small tails only after a non-collecting reservation.
use super::{BodyLowering, abi};
use cranelift_codegen::ir::{InstBuilder, MemFlagsData, condcodes::IntCC, types};
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_exec::{
    heap,
    jit::{Allocation, JitVmCtx},
};
use std::mem::offset_of;

impl BodyLowering<'_> {
    pub(super) fn allocate(
        &mut self,
        plan: &Allocation,
        sources: &[u32],
    ) -> Result<(), BackendCompileError> {
        let args = plan.args;
        let ref_base = u32::from(args.ref_base);
        let miss = self.miss_block();
        let flags = MemFlagsData::trusted();
        let reserve = self.header_word(self.vmctx, offset_of!(JitVmCtx, reserve));
        let enabled = self.builder.ins().icmp_imm_u(IntCC::NotEqual, reserve, 0);
        self.require(enabled, miss);
        if plan.requires_host_check {
            self.require_no_host_handles(miss);
        }
        for i in 0..args.roots {
            let word = self.root_input(sources, ref_base, i)?;
            let valid = self.builder.ins().icmp_imm_u(IntCC::NotEqual, word, 0);
            self.require(valid, miss);
        }
        let sig = abi::import_callback(
            self.module,
            &mut self.builder,
            [self.pointer; 2],
            self.pointer,
        );
        let request = self
            .builder
            .ins()
            .iconst(self.pointer, i64::from(plan.request));
        let slot = self.invoke(sig, reserve, &[self.runtime, request]);
        let success = self.builder.ins().icmp_imm_u(IntCC::NotEqual, slot, 0);
        self.require(success, miss);
        // Reservation never moves either bank. No further failure edge
        // until the initialized object is in its destination root.
        let header = self.builder.ins().iconst(types::I64, plan.header as i64);
        self.builder.ins().store(flags, header, slot, 0);
        let mut offset = heap::HEADER;
        for i in 0..args.roots {
            let word = self.root_input(sources, ref_base, i)?;
            self.builder.ins().store(flags, word, slot, offset);
            offset += 8;
        }
        for operand in self.arguments(args.scalars)? {
            let word = self.argument_bits(operand)?;
            self.builder.ins().store(flags, word, slot, offset);
            offset += 8;
        }
        // The result may alias any argument. Commit after the last read.
        self.store_root(plan.dst, slot)?;
        self.retire_staged()?;
        self.recover(miss, |this| {
            this.stage_sources(sources, ref_base)?;
            this.consumer_inputs(args.scalars)?;
            this.effect(plan.pc, [None, None], None)
        })
    }
}
