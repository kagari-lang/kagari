//! Initialize verified small tails only after a non-collecting reservation.
use super::{BodyLowering, abi, preflight::Inputs};
use cranelift_codegen::ir::{Block, InstBuilder, MemFlagsData, Value, condcodes::IntCC, types};
use kagari_codegen::{compact::physical::access, diagnostic::BackendCompileError};
use kagari_exec::{
    heap::{self, ArrayKind},
    jit::{
        Allocation, BitmapSlot, ConstructorKind, JitBanks, JitVmCtx, REPEAT_SLOTS, RepeatSlot,
        preflight::{ENABLED, Shape},
    },
};
use std::mem::offset_of;

struct Bitmap {
    free: Value,
    base: Value,
    live: Value,
    stride: Value,
}

impl BodyLowering<'_> {
    pub(super) fn allocate(&mut self, plan: &Allocation) -> Result<(), BackendCompileError> {
        let site = plan.site;
        let mut args = site.args;
        if !self.plan.may_reserve {
            return self.window_effect(site.pc as usize, args);
        }
        self.stage_constructor(&mut args)?;
        let miss = self.miss_block();
        let flags = MemFlagsData::trusted();
        let mut header = self
            .builder
            .ins()
            .iconst(types::I64, plan.layout.header as i64);
        if site.kind == ConstructorKind::Struct {
            // Reused code can execute under a newer selection. Overflow
            // needs weak metadata, so check before consuming a page slot.
            let epoch = self.builder.ins().uload16(
                types::I64,
                flags.with_readonly(true),
                self.vmctx,
                offset_of!(JitVmCtx, struct_epoch) as i32,
            );
            let inline = self
                .builder
                .ins()
                .icmp_imm_u(IntCC::NotEqual, epoch, i64::from(u16::MAX));
            self.require(inline, miss);
            let tag = self.builder.ins().ishl_imm_u(epoch, (heap::TAG * 8) as i64);
            header = self.builder.ins().bor(header, tag);
        }
        let reserve = self.header_word(self.vmctx, offset_of!(JitVmCtx, reserve));
        self.require(reserve, miss);
        if site.requires_host_check {
            self.require_no_host_handles(miss);
        }
        let claim = self.fixed_claim(site, args, miss)?;
        let slot = self.reserve_slot(plan, reserve, claim.miss);
        // Reservation cannot collect or move either bank. Read the verified
        // inputs once on success, with no failure edge until publication.
        self.builder.ins().store(flags, header, slot, 0);
        let mut offset = heap::HEADER;
        for i in 0..args.roots {
            let word = self.root_input(args, i)?;
            self.builder.ins().store(flags, word, slot, offset);
            offset += 8;
        }
        let words = self.arguments(args.scalars)?;
        if matches!(site.kind, ConstructorKind::GroupArray { .. }) {
            for tag in words.step_by(2) {
                let bits = self.argument_bits(tag + 1)?;
                let ordinal = self.argument_bits(tag)?;
                access::store_wide(self, slot, offset, ordinal, bits);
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
        #[cfg(feature = "jit-dump")]
        self.record_projection(offset_of!(JitBanks, publication_projection));
        self.retire_staged()?;
        self.finish_claim(claim)?;
        self.recover(miss, |this| {
            this.uncovered_claim();
            this.stage_sources(args)?;
            this.consumer_inputs(args.scalars)?;
            this.effect(site.pc as usize, [None, None], None)
        })
    }

    pub(super) fn repeat_scalar(
        &mut self,
        pc: usize,
        dst: u32,
        kind: ArrayKind,
        seed: u32,
        count: u32,
    ) -> Result<(), BackendCompileError> {
        let miss = self.miss_block();
        let callback = self.header_word(self.vmctx, offset_of!(JitVmCtx, repeat_scalar));
        self.require(callback, miss);
        let inputs = [Some(seed), Some(count)];
        let length = self.read_bits(count)?;
        let claim = self.preflight(
            pc,
            Inputs::Repeat(inputs),
            (Shape::Array, kind, length),
            miss,
        )?;
        // A collecting preflight may have relocated both operand homes.
        let bits = self.read_bits(seed)?;
        let length = if ENABLED {
            self.read_bits(count)?
        } else {
            length
        };
        let kind = self.builder.ins().iconst(types::I16, kind as i64);
        let sig = abi::import_callback(
            self.module,
            &mut self.builder,
            [self.pointer, types::I16, types::I64, types::I64],
            self.pointer,
        );
        let result = self.invoke(sig, callback, &[self.runtime, kind, bits, length]);
        self.require(result, claim.miss);
        self.store_root(dst, result)?;
        self.finish_claim(claim)?;
        self.recover(miss, |this| {
            this.uncovered_claim();
            this.effect(pc, inputs, None)
        })
    }

    pub(super) fn repeat_ref(
        &mut self,
        pc: usize,
        dst: u32,
        src: u32,
        count: u32,
        requires_host_check: bool,
    ) -> Result<(), BackendCompileError> {
        let miss = self.miss_block();
        let callback = self.header_word(self.vmctx, offset_of!(JitVmCtx, repeat_ref));
        self.require(callback, miss);
        if requires_host_check {
            self.require_no_host_handles(miss);
        }
        let length = self.read_bits(count)?;
        let claim = self.preflight(
            pc,
            Inputs::Repeat([Some(count), None]),
            (Shape::Array, ArrayKind::Ref, length),
            miss,
        )?;
        let value = self.load_root(src)?;
        let length = if ENABLED {
            self.read_bits(count)?
        } else {
            length
        };
        let ready = self.builder.create_block();
        self.builder.append_block_param(ready, self.pointer);
        let slow = self.miss_block();
        let short =
            self.builder
                .ins()
                .icmp_imm_u(IntCC::UnsignedLessThan, length, REPEAT_SLOTS as i64);
        self.require(short, slow);
        self.require(value, claim.miss);
        let rows = self.header_word(self.vmctx, offset_of!(JitVmCtx, repeat_slots));
        self.require(rows, slow);
        let width = self
            .builder
            .ins()
            .iconst(types::I64, size_of::<RepeatSlot>() as i64);
        let bytes = self.builder.ins().imul(length, width);
        let row = self.builder.ins().iadd(rows, bytes);
        let heap = self.header_word(self.runtime, offset_of!(JitBanks, heap));
        let mut load = |offset: usize| {
            self.builder.ins().uload16(
                types::I64,
                MemFlagsData::trusted().with_readonly(true),
                row,
                offset as i32,
            )
        };
        let stride = load(offset_of!(RepeatSlot, stride));
        let free = load(offset_of!(RepeatSlot, free));
        let base = load(offset_of!(RepeatSlot, base));
        let live = load(offset_of!(RepeatSlot, live));
        #[cfg(feature = "jit-dump")]
        let counter = load(offset_of!(RepeatSlot, counter));
        let bitmap = Bitmap {
            stride,
            free: self.builder.ins().iadd(heap, free),
            base: self.builder.ins().iadd(heap, base),
            live: self.builder.ins().iadd(heap, live),
        };
        let slot = self.take_bit(bitmap, slow, claim.miss);
        #[cfg(feature = "jit-dump")]
        {
            let record = self.builder.create_block();
            let done = self.builder.create_block();
            self.builder.ins().brif(counter, record, &[], done, &[]);
            self.enter_local(record);
            let address = self.builder.ins().iadd(self.runtime, counter);
            let count = self.header_word(address, 0);
            let next = self.builder.ins().iadd_imm_s(count, 1);
            self.builder
                .ins()
                .store(MemFlagsData::trusted(), next, address, 0);
            self.builder.ins().jump(done, &[]);
            self.enter_local(done);
        }
        let header = self.header_word(row, offset_of!(RepeatSlot, header));
        self.builder
            .ins()
            .store(MemFlagsData::trusted(), header, slot, 0);
        // No call, observation or failure between claim and publication.
        let fill = self.builder.create_block();
        self.builder.append_block_param(fill, self.pointer);
        self.builder
            .ins()
            .brif(length, fill, &[length.into()], ready, &[slot.into()]);
        self.builder.switch_to_block(fill);
        let remaining = self.builder.block_params(fill)[0];
        let offset = self.builder.ins().ishl_imm_u(remaining, 3);
        let element = self.builder.ins().iadd(slot, offset);
        self.builder
            .ins()
            .store(MemFlagsData::trusted(), value, element, 0);
        let next = self.builder.ins().iadd_imm_s(remaining, -1);
        self.builder
            .ins()
            .brif(next, fill, &[next.into()], ready, &[slot.into()]);
        self.builder.seal_block(fill);
        self.enter_local(slow);
        let sig = abi::import_callback(
            self.module,
            &mut self.builder,
            [self.pointer, self.pointer, types::I64],
            self.pointer,
        );
        let result = self.invoke(sig, callback, &[self.runtime, value, length]);
        self.require(result, claim.miss);
        self.builder.ins().jump(ready, &[result.into()]);
        self.enter_local(ready);
        let result = self.builder.block_params(ready)[0];
        self.store_root(dst, result)?;
        self.finish_claim(claim)?;
        // Unlike a literal, a repeat uses locals and must preserve any
        // partially staged arguments on both the fast and collecting paths.
        self.recover(miss, |this| {
            this.uncovered_claim();
            this.effect(pc, [Some(count), None], None)
        })
    }

    fn reserve_slot(&mut self, plan: &Allocation, reserve: Value, miss: Block) -> Value {
        let ready = self.builder.create_block();
        self.builder.append_block_param(ready, self.pointer);
        if let Some(layout) = plan.layout.bitmap {
            let slow = self.miss_block();
            if matches!(plan.site.kind, ConstructorKind::Closure(_)) {
                // The linked header names the definition. Only the actor
                // knows whether its binding still selects this image.
                let tag = (plan.layout.header >> (heap::TAG * 8)) as u16;
                let tag = self.builder.ins().iconst(types::I32, i64::from(tag));
                let active = self.current_closure_tag(tag, slow);
                self.require(active, slow);
                #[cfg(feature = "jit-dump")]
                self.record_projection(offset_of!(JitBanks, row_read));
            }
            self.take_fixed_bit(layout, ready, slow, miss);
            self.enter_local(slow);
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
        self.enter_local(ready);
        self.builder.block_params(ready)[0]
    }

    #[cfg(feature = "jit-dump")]
    fn record_projection(&mut self, offset: usize) {
        let generation = self.header_word(self.runtime, offset_of!(JitBanks, projection));
        self.builder.ins().store(
            MemFlagsData::trusted(),
            generation,
            self.runtime,
            offset as i32,
        );
    }

    fn take_bit(&mut self, bitmap: Bitmap, slow: Block, miss: Block) -> Value {
        let flags = MemFlagsData::trusted();
        let free = self.header_word(bitmap.free, 0);
        let dec = self.builder.ins().iadd_imm_s(free, -1);
        let after = self.builder.ins().band(free, dec);
        // Empty and last-bit words both need the class owner.
        self.require(after, slow);
        // A failed charge already proves a miss. Only the original
        // effect can collect or select the correct failure.
        let live = self.header_word(bitmap.live, 0);
        let ceiling = self.header_word(self.runtime, offset_of!(JitBanks, ceiling));
        let stride = bitmap.stride;
        let (next, overflow) = self.builder.ins().uadd_overflow(live, stride);
        let check = self.builder.create_block();
        self.builder.ins().brif(overflow, miss, &[], check, &[]);
        self.enter_local(check);
        let fits = self
            .builder
            .ins()
            .icmp(IntCC::UnsignedLessThanOrEqual, next, ceiling);
        self.require(fits, miss);
        let base = self.header_word(bitmap.base, 0);
        let bit = self.builder.ins().ctz(free);
        let offset = self.builder.ins().imul(bit, stride);
        let slot = self.builder.ins().iadd(base, offset);
        self.builder.ins().store(flags, after, bitmap.free, 0);
        self.builder.ins().store(flags, next, bitmap.live, 0);
        slot
    }

    fn take_fixed_bit(&mut self, layout: BitmapSlot, ready: Block, slow: Block, miss: Block) {
        let heap = self.header_word(self.runtime, offset_of!(JitBanks, heap));
        let bitmap = Bitmap {
            stride: self
                .builder
                .ins()
                .iconst(types::I64, i64::from(layout.stride)),
            free: self.builder.ins().iadd_imm_s(heap, i64::from(layout.free)),
            base: self.builder.ins().iadd_imm_s(heap, i64::from(layout.base)),
            live: self.builder.ins().iadd_imm_s(heap, i64::from(layout.live)),
        };
        let slot = self.take_bit(bitmap, slow, miss);
        let flags = MemFlagsData::trusted();
        if let Some(index) = layout.counter {
            let count = self.header_word(self.runtime, usize::from(index));
            let count = self.builder.ins().iadd_imm_s(count, 1);
            self.builder
                .ins()
                .store(flags, count, self.runtime, i32::from(index));
            #[cfg(feature = "jit-dump")]
            {
                // Snapshot the row read associated with this successful
                // claim. A later empty-word miss can read a newer row.
                let row = self.header_word(self.runtime, offset_of!(JitBanks, row_read));
                self.builder.ins().store(
                    flags,
                    row,
                    self.runtime,
                    offset_of!(JitBanks, closure_projection) as i32,
                );
                self.record_projection(offset_of!(JitBanks, claim_projection));
            }
        }
        self.builder.ins().jump(ready, &[slot.into()]);
    }
}
