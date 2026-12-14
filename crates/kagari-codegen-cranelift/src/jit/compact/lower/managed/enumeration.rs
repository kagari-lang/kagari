//! Exact enum carriers. Only boxed constructors need allocation and a poll.
use cranelift_codegen::ir::{self, InstBuilder, MemFlagsData, condcodes::IntCC, types};
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_exec::{
    heap,
    jit::{EnumInput, EnumOp, TagStorage},
};

use super::{BodyLowering, offset};

impl BodyLowering<'_> {
    pub(in crate::jit::compact::lower) fn enumeration(
        &mut self,
        pc: usize,
        dst: u32,
        op: EnumOp,
    ) -> Result<(), BackendCompileError> {
        let roots = self.roots();
        if let EnumOp::Construct {
            tag,
            payload,
            first_out,
            clear,
        } = op
        {
            // Staged values are canonical and the verifier limits immediate
            // domains to i32::MIN..=u32::MAX. No operation here can collect.
            let prefix = heap::INLINE | (usize::from(tag) << heap::TAG_SHIFT);
            let word = match payload {
                EnumInput::Empty => self.builder.ins().iconst(self.pointer, prefix as i64),
                EnumInput::Direct(slot) => self.load_root(roots, slot)?,
                EnumInput::Scalar(slot) => {
                    let bank = self.scalar_bank();
                    let bits = self.builder.ins().load(
                        types::I64,
                        MemFlagsData::trusted(),
                        bank,
                        offset(slot, 8)?,
                    );
                    let high = self
                        .builder
                        .ins()
                        .ishl_imm_u(bits, i64::from(heap::PAYLOAD_SHIFT));
                    self.builder
                        .ins()
                        .bor_imm_u(high, (prefix | heap::HAS_PAYLOAD) as i64)
                }
            };
            self.store_root(roots, dst, word)?;
            if clear != 0 {
                let null = self.builder.ins().iconst(self.pointer, 0);
                for i in 0..u32::from(clear) {
                    self.store_root(roots, first_out + i, null)?;
                }
            }
            return Ok(());
        }
        let miss = self.builder.create_block();
        self.builder.set_cold_block(miss);
        let output = match op {
            EnumOp::Construct { .. } => unreachable!(),
            EnumOp::Direct { receiver } => {
                let object = self.object(roots, receiver, miss)?;
                self.store_root(roots, dst, object)?;
                None
            }
            EnumOp::Scalar { receiver, tag } => {
                let word = self.load_root(roots, receiver)?;
                let prefix =
                    heap::INLINE | heap::HAS_PAYLOAD | (usize::from(tag) << heap::TAG_SHIFT);
                let mask = (1_i64 << heap::PAYLOAD_SHIFT) - 1;
                let low = self.builder.ins().band_imm_u(word, mask);
                let valid = self
                    .builder
                    .ins()
                    .icmp_imm_u(IntCC::Equal, low, prefix as i64);
                self.require(valid, miss);
                let bits = self
                    .builder
                    .ins()
                    .sshr_imm_u(word, i64::from(heap::PAYLOAD_SHIFT));
                self.write_bits(dst, bits)?;
                Some(dst)
            }
            EnumOp::Tag {
                receiver,
                storage,
                variants,
                expected,
            } => {
                let word = self.load_root(roots, receiver)?;
                let tag = self.enum_tag(word, storage, miss);
                let valid = self.builder.ins().icmp_imm_u(
                    IntCC::UnsignedLessThan,
                    tag,
                    i64::from(variants),
                );
                self.require(valid, miss);
                let bits = if let Some(expected) = expected {
                    let matched =
                        self.builder
                            .ins()
                            .icmp_imm_u(IntCC::Equal, tag, i64::from(expected));
                    self.builder.ins().uextend(types::I64, matched)
                } else {
                    tag
                };
                self.write_bits(dst, bits)?;
                Some(dst)
            }
        };
        self.missed_effect(miss, pc, [None, None], output)
    }

    fn enum_tag(&mut self, word: ir::Value, storage: TagStorage, miss: ir::Block) -> ir::Value {
        let flag = self.builder.ins().band_imm_u(word, heap::INLINE as i64);
        let inline = self.builder.ins().icmp_imm_u(IntCC::NotEqual, flag, 0);
        let shifted = self
            .builder
            .ins()
            .ushr_imm_u(word, i64::from(heap::TAG_SHIFT));
        let tag = self.builder.ins().band_imm_u(shifted, i64::from(u16::MAX));
        if storage == TagStorage::Immediate {
            self.require(inline, miss);
            return tag;
        }
        let live = self.builder.ins().icmp_imm_u(IntCC::NotEqual, word, 0);
        self.require(live, miss);
        if let TagStorage::Direct(ordinal) = storage {
            // A direct ordinal can never be an empty immediate.
            let distinct = self
                .builder
                .ins()
                .icmp_imm_u(IntCC::NotEqual, tag, i64::from(ordinal));
            let object = self.builder.ins().icmp_imm_u(IntCC::Equal, flag, 0);
            let valid = self.builder.ins().bor(object, distinct);
            self.require(valid, miss);
            let direct = self.builder.ins().iconst(types::I64, i64::from(ordinal));
            return self.builder.ins().select(inline, tag, direct);
        }
        let boxed = self.builder.create_block();
        let join = self.builder.create_block();
        self.builder.append_block_param(join, types::I64);
        self.builder
            .ins()
            .brif(inline, join, &[tag.into()], boxed, &[]);
        self.builder.switch_to_block(boxed);
        let ordinal =
            self.builder
                .ins()
                .load(types::I16, MemFlagsData::trusted(), word, heap::TAG as i32);
        let wide = self.builder.ins().uextend(types::I64, ordinal);
        self.builder.ins().jump(join, &[wide.into()]);
        self.builder.switch_to_block(join);
        self.builder.block_params(join)[0]
    }
}
