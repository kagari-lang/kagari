//! Initialize verified small tails only after a non-collecting reservation.
use super::{BodyLowering, abi};
use cranelift_codegen::ir::{Block, InstBuilder, MemFlagsData, Value, condcodes::IntCC, types};
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_exec::{
    heap::{self, ArrayKind},
    jit::{Allocation, BitmapSlot, ConstructorKind, JitBanks, JitVmCtx},
};
use std::mem::offset_of;

impl BodyLowering<'_> {
    pub(super) fn allocate(&mut self, plan: &Allocation) -> Result<(), BackendCompileError> {
        let site = plan.site;
        let args = site.args;
        if let Some(group) = self.field_group(site.dst)? {
            for i in 0..args.roots {
                let word = self.root_input(args, i)?;
                self.builder
                    .def_var(self.fields[group][usize::from(i)], word);
            }
            for (i, operand) in self.arguments(args.scalars)?.enumerate() {
                let word = self.argument_bits(operand)?;
                self.builder
                    .def_var(self.fields[group][usize::from(args.roots) + i], word);
            }
            return self.retire_staged();
        }
        if !self.plan.may_reserve {
            return self.window_effect(site.pc as usize, args);
        }
        let miss = self.miss_block();
        let flags = MemFlagsData::trusted();
        let slot = self.reserve_slot(plan, miss, self.region.is_none());
        // Reservation cannot collect or move either bank. Read the verified
        // inputs once on success, with no failure edge until publication.
        let header = self
            .builder
            .ins()
            .iconst(types::I64, plan.layout.header as i64);
        self.builder.ins().store(flags, header, slot, 0);
        let mut offset = heap::HEADER;
        for i in 0..args.roots {
            let word = self.root_input(args, i)?;
            self.builder.ins().store(flags, word, slot, offset);
            offset += 8;
        }
        let words = self.arguments(args.scalars)?;
        if site.kind == ConstructorKind::WideArray {
            for tag in words.step_by(2) {
                let bits = self.argument_bits(tag + 1)?;
                let ordinal = self.argument_bits(tag)?;
                let byte = self.occupied_tag(ordinal);
                self.builder
                    .ins()
                    .store(MemFlagsData::new().with_notrap(), bits, slot, offset);
                self.builder.ins().store(flags, byte, slot, offset + 8);
                offset += ArrayKind::Wide.width() as i32;
            }
        } else {
            for operand in words {
                let word = self.argument_bits(operand)?;
                self.builder.ins().store(flags, word, slot, offset);
                offset += 8;
            }
        }
        // The result may alias any argument. Commit after the last read.
        self.store_root(site.dst, slot)?;
        self.retire_staged()?;
        self.recover(miss, |this| {
            this.stage_sources(args)?;
            this.consumer_inputs(args.scalars)?;
            this.effect(site.pc as usize, [None, None], None)
        })
    }

    pub(super) fn repeat_ref(
        &mut self,
        pc: usize,
        dst: u32,
        src: u32,
        count: u32,
    ) -> Result<(), BackendCompileError> {
        let miss = self.miss_block();
        let callback = self.header_word(self.vmctx, offset_of!(JitVmCtx, repeat_ref));
        self.require(callback, miss);
        self.require_no_host_handles(miss);
        let value = self.load_root(src)?;
        let length = self.read_bits(count)?;
        let sig = abi::import_callback(
            self.module,
            &mut self.builder,
            [self.pointer, self.pointer, types::I64],
            self.pointer,
        );
        let result = self.invoke(sig, callback, &[self.runtime, value, length]);
        self.require(result, miss);
        self.store_root(dst, result)?;
        // Unlike a literal, a repeat uses locals and must preserve any
        // partially staged arguments on both the fast and collecting paths.
        self.recover(miss, |this| this.effect(pc, [Some(count), None], None))
    }

    pub(super) fn materialize_fields(
        &mut self,
        plan: &Allocation,
        dst: u32,
        words: &[Value],
        miss: Block,
    ) -> Result<(), BackendCompileError> {
        let slot = self.reserve_slot(plan, miss, false);
        let flags = MemFlagsData::trusted();
        let header = self
            .builder
            .ins()
            .iconst(types::I64, plan.layout.header as i64);
        self.builder.ins().store(flags, header, slot, 0);
        for (i, &word) in words.iter().enumerate() {
            self.builder
                .ins()
                .store(flags, word, slot, heap::HEADER + i as i32 * 8);
        }
        self.store_root(dst, slot)
    }

    fn reserve_slot(&mut self, plan: &Allocation, miss: Block, inline_bitmap: bool) -> Value {
        let reserve = self.header_word(self.vmctx, offset_of!(JitVmCtx, reserve));
        self.require(reserve, miss);
        if plan.site.requires_host_check {
            self.require_no_host_handles(miss);
        }

        let ready = self.builder.create_block();
        self.builder.append_block_param(ready, self.pointer);
        // Keep the bitmap sequence at the defining site. Expanded
        // constructors share the leaf instead of cloning it into callers.
        if inline_bitmap && let Some(layout) = plan.layout.bitmap {
            self.take_bit(layout, ready, miss);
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
            .iconst(self.pointer, i64::from(plan.layout.request));
        let slot = self.invoke(sig, reserve, &[self.runtime, request]);
        self.builder
            .ins()
            .brif(slot, ready, &[slot.into()], miss, &[]);
        self.builder.switch_to_block(ready);
        self.builder.block_params(ready)[0]
    }

    fn take_bit(&mut self, layout: BitmapSlot, ready: Block, miss: Block) {
        let slow = self.builder.create_block();
        self.builder.set_cold_block(slow);
        let flags = MemFlagsData::trusted();
        let heap = self.header_word(self.runtime, offset_of!(JitBanks, heap));
        let free = self.header_word(heap, usize::from(layout.free));
        let dec = self.builder.ins().iadd_imm_s(free, -1);
        let after = self.builder.ins().band(free, dec);
        // Empty and last-bit words both need the class owner.
        self.require(after, slow);
        // A failed charge already proves a miss. Only the original
        // effect can collect or select the correct failure.
        let live = self.header_word(heap, usize::from(layout.live));
        let ceiling = self.header_word(self.runtime, offset_of!(JitBanks, ceiling));
        let stride = self
            .builder
            .ins()
            .iconst(types::I64, i64::from(layout.stride));
        let (next, overflow) = self.builder.ins().uadd_overflow(live, stride);
        let check = self.builder.create_block();
        self.builder.ins().brif(overflow, miss, &[], check, &[]);
        self.builder.switch_to_block(check);
        let fits = self
            .builder
            .ins()
            .icmp(IntCC::UnsignedLessThanOrEqual, next, ceiling);
        self.require(fits, miss);
        let base = self.header_word(heap, usize::from(layout.base));
        let bit = self.builder.ins().ctz(free);
        let offset = self.builder.ins().imul(bit, stride);
        let slot = self.builder.ins().iadd(base, offset);
        self.builder
            .ins()
            .store(flags, after, heap, i32::from(layout.free));
        self.builder
            .ins()
            .store(flags, next, heap, i32::from(layout.live));
        if let Some(index) = layout.counter {
            let count = self.header_word(self.runtime, usize::from(index));
            let count = self.builder.ins().iadd_imm_s(count, 1);
            self.builder
                .ins()
                .store(flags, count, self.runtime, i32::from(index));
        }
        self.builder.ins().jump(ready, &[slot.into()]);
        self.builder.switch_to_block(slow);
    }
}
