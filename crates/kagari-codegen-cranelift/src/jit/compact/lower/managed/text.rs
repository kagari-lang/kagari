//! Reads borrow immutable flat text only until the next collecting transfer.
use super::{BodyLowering, Inputs, abi};
use cranelift_codegen::ir::{Block, InstBuilder, MemFlagsData, Value, condcodes::IntCC, types};
use kagari_codegen::{
    compact::physical::{Emit, access},
    diagnostic::BackendCompileError,
};
use kagari_exec::{
    heap::{self, ArrayKind},
    jit::{
        CallArgs, JitTrap, JitVmCtx,
        preflight::Shape,
        text::{CharQuery, TextQuery},
    },
};
use std::mem::offset_of;

impl BodyLowering<'_> {
    pub(super) fn char_query(
        &mut self,
        query: CharQuery,
        args: CallArgs,
        dst: u32,
    ) -> Result<(), BackendCompileError> {
        let ch = self.argument_bits(self.scalar_input(args.scalars, 0)?)?;
        let thresholds: &[i64] = match query {
            CharQuery::Code => return self.write_bits(dst, ch),
            CharQuery::Utf8 => &[0x80, 0x800, 0x10000],
            CharQuery::Utf16 => &[0x10000],
            CharQuery::Ascii(&[lo, hi]) => {
                let low = self.builder.ins().iconst(types::I64, lo as i64);
                let high = self.builder.ins().iconst(types::I64, hi as i64);
                let first = self
                    .builder
                    .ins()
                    .icmp_imm_u(IntCC::UnsignedLessThan, ch, 64);
                let word = self.builder.ins().select(first, low, high);
                // Cranelift masks shifts to six bits. Reject aliases above DEL.
                let shifted = self.builder.ins().ushr(word, ch);
                let ascii = self
                    .builder
                    .ins()
                    .icmp_imm_u(IntCC::UnsignedLessThan, ch, 128);
                let mask = self.builder.ins().uextend(types::I64, ascii);
                let hit = self.builder.ins().band(shifted, mask);
                return self.write_bits(dst, hit);
            }
        };
        let mut width = self.builder.ins().iconst(types::I64, 1);
        for &threshold in thresholds {
            let at_least =
                self.builder
                    .ins()
                    .icmp_imm_u(IntCC::UnsignedGreaterThanOrEqual, ch, threshold);
            let extra = self.builder.ins().uextend(types::I64, at_least);
            width = self.builder.ins().iadd(width, extra);
        }
        self.write_bits(dst, width)
    }

    fn text_input(
        &mut self,
        args: CallArgs,
        index: u16,
    ) -> Result<(Value, Value), BackendCompileError> {
        let home = self.root_input_home(args, index)?;
        let ptr = self.load_root_at(home)?;
        let len = access::length(self, ptr);
        let bytes = self.builder.ins().iadd_imm_u(ptr, i64::from(heap::HEADER));
        Ok((bytes, len))
    }

    pub(super) fn text_query(
        &mut self,
        pc: usize,
        query: TextQuery,
        args: CallArgs,
        dst: u32,
    ) -> Result<(), BackendCompileError> {
        let (bytes, len) = self.text_input(args, 0)?;
        let result = match query {
            TextQuery::Empty => self.builder.ins().icmp_imm_u(IntCC::Equal, len, 0),
            TextQuery::StartsWith | TextQuery::EndsWith => {
                let (pattern, size) = self.text_input(args, 1)?;
                self.affix(bytes, len, pattern, size, query == TextQuery::EndsWith)
            }
            TextQuery::Count => {
                let leaf = self.header_word(self.vmctx, offset_of!(JitVmCtx, count_chars));
                let sig = abi::import_callback(
                    self.module,
                    &mut self.builder,
                    [self.pointer; 2],
                    types::I64,
                );
                let count = self.invoke(sig, leaf, &[bytes, len]);
                return self.write_bits(dst, count);
            }
            TextQuery::Char => {
                let index = self.argument_bits(self.scalar_input(args.scalars, 0)?)?;
                let leaf = self.header_word(self.vmctx, offset_of!(JitVmCtx, decode_char));
                let sig = abi::import_callback(
                    self.module,
                    &mut self.builder,
                    [self.pointer, self.pointer, types::I64],
                    types::I64,
                );
                let ch = self.invoke(sig, leaf, &[bytes, len, index]);
                let bad = self.builder.ins().icmp_imm_s(IntCC::Equal, ch, -1);
                self.trap_if(bad, pc, JitTrap::InvalidStringOffset)?;
                return self.write_bits(dst, ch);
            }
            TextQuery::Byte | TextQuery::Boundary => {
                let index = self.argument_bits(self.scalar_input(args.scalars, 0)?)?;
                let outside =
                    self.builder
                        .ins()
                        .icmp(IntCC::UnsignedGreaterThanOrEqual, index, len);
                if query == TextQuery::Byte {
                    self.trap_if(outside, pc, JitTrap::InvalidStringOffset)?;
                    self.text_byte(bytes, index)
                } else {
                    // End is a boundary, larger offsets are false. Neither may load.
                    let end = self.builder.ins().icmp(IntCC::Equal, index, len);
                    let done = self.builder.create_block();
                    self.builder.append_block_param(done, types::I8);
                    let inside = self.builder.create_block();
                    self.builder
                        .ins()
                        .brif(outside, done, &[end.into()], inside, &[]);
                    self.enter_local(inside);
                    let byte = self.text_byte(bytes, index);
                    let boundary = self.starts_character(byte);
                    self.builder.ins().jump(done, &[boundary.into()]);
                    self.enter_local(done);
                    self.builder.block_params(done)[0]
                }
            }
        };
        let bits = self.builder.ins().uextend(types::I64, result);
        self.write_bits(dst, bits)
    }

    fn starts_character(&mut self, byte: Value) -> Value {
        self.builder
            .ins()
            .icmp_imm_s(IntCC::SignedGreaterThanOrEqual, byte, -64)
    }

    pub(super) fn compare_text(
        &mut self,
        args: CallArgs,
        dst: u32,
        words: [usize; 3],
        miss: Block,
    ) -> Result<(), BackendCompileError> {
        let active = self.header_word(self.vmctx, offset_of!(JitVmCtx, unit_leaf));
        self.require(active, miss);
        let (a, alen) = self.text_input(args, 0)?;
        let (b, blen) = self.text_input(args, 1)?;
        let size = self.builder.ins().umin(alen, blen);
        // Replay long prefixes before reading any bytes. Runtime owns polling.
        let short = self.builder.ins().icmp_imm_u(
            IntCC::UnsignedLessThanOrEqual,
            size,
            heap::TEXT_BATCH_BYTES as i64,
        );
        self.require(short, miss);

        // String lengths are zero-extended u32 values.
        let lengths = self.builder.ins().isub(alen, blen);
        let compare = self.builder.create_block();
        let done = self.builder.create_block();
        self.builder.append_block_param(done, types::I64);
        self.builder
            .ins()
            .brif(size, compare, &[], done, &[lengths.into()]);
        self.enter_local(compare);
        let cmp = self.compare_bytes(a, b, size);
        let bytes = self.builder.ins().sextend(types::I64, cmp);
        let order = self.builder.ins().select(cmp, bytes, lengths);
        self.builder.ins().jump(done, &[order.into()]);
        self.enter_local(done);
        let result = self.builder.block_params(done)[0];
        let negative = self
            .builder
            .ins()
            .icmp_imm_s(IntCC::SignedLessThan, result, 0);
        let [less, equal, greater] =
            words.map(|word| self.builder.ins().iconst(self.pointer, word as i64));
        let different = self.builder.ins().select(negative, less, greater);
        let root = self.builder.ins().select(result, different, equal);
        self.store_root(dst, root)
    }

    pub(super) fn short_slice(
        &mut self,
        pc: usize,
        args: CallArgs,
        dst: u32,
        miss: Block,
    ) -> Result<(), BackendCompileError> {
        let table = self.header_word(self.vmctx, offset_of!(JitVmCtx, short_text));
        self.require(table, miss);
        let (bytes, len) = self.text_input(args, 0)?;
        let start = self.argument_bits(self.scalar_input(args.scalars, 0)?)?;
        let end = self.argument_bits(self.scalar_input(args.scalars, 1)?)?;
        let ordered = self
            .builder
            .ins()
            .icmp(IntCC::UnsignedLessThanOrEqual, start, end);
        self.require(ordered, miss);
        let within = self
            .builder
            .ins()
            .icmp(IntCC::UnsignedLessThanOrEqual, end, len);
        self.require(within, miss);

        // The end position is an empty slice and has no readable byte.
        let inside = self.builder.create_block();
        let done = self.builder.create_block();
        self.builder.append_block_param(done, self.pointer);
        let empty = self
            .builder
            .ins()
            .iconst(self.pointer, heap::EMPTY_LITERAL as i64);
        let last = self.builder.ins().icmp(IntCC::Equal, start, len);
        self.builder
            .ins()
            .brif(last, done, &[empty.into()], inside, &[]);
        self.enter_local(inside);
        let width = self.builder.ins().isub(end, start);
        let short = self
            .builder
            .ins()
            .icmp_imm_u(IntCC::UnsignedLessThanOrEqual, width, 1);
        let byte = self.text_byte(bytes, start);
        let boundary = self.starts_character(byte);
        let literal = self.builder.create_block();
        let copy = self.builder.create_block();
        self.builder.ins().brif(short, literal, &[], copy, &[]);
        self.enter_local(literal);
        let zero = self.builder.ins().icmp_imm_u(IntCC::Equal, width, 0);
        let ascii = self
            .builder
            .ins()
            .icmp_imm_s(IntCC::SignedGreaterThanOrEqual, byte, 0);
        let valid = self.builder.ins().select(zero, boundary, ascii);
        self.require(valid, miss);
        let code = self.builder.ins().uextend(self.pointer, byte);
        let index = self.builder.ins().select(zero, empty, code);
        self.builder.ins().jump(done, &[index.into()]);

        self.enter_local(done);
        let index = self.builder.block_params(done)[0];
        let offset = self
            .builder
            .ins()
            .imul_imm_u(index, heap::SHORT_LITERAL_STRIDE as i64);
        let text = self.builder.ins().iadd(table, offset);
        self.store_root(dst, text)?;
        let join = self.continuation();
        self.builder.ins().jump(join, &[]);

        // Invalid endpoints replay at the original call before any claim
        // or stress ordinal. Only an interior end has a readable byte.
        self.enter_local(copy);
        self.require(boundary, miss);
        let check = self.builder.create_block();
        let valid = self.builder.create_block();
        let at_end = self.builder.ins().icmp(IntCC::Equal, end, len);
        self.builder.ins().brif(at_end, valid, &[], check, &[]);
        self.enter_local(check);
        let byte = self.text_byte(bytes, end);
        let boundary = self.starts_character(byte);
        self.builder.ins().brif(boundary, valid, &[], miss, &[]);
        self.enter_local(valid);
        let leaf = self.header_word(self.vmctx, offset_of!(JitVmCtx, copy_slice));
        self.require(leaf, miss);
        let allocate = self.miss_block();
        let claim = self.preflight(
            pc,
            Inputs::Window(args),
            (Shape::StringSlice, ArrayKind::Unit, width),
            allocate,
        )?;
        // The source may be the last use of a staged argument. Reacquire
        // it after the collecting edge before deriving an interior pointer.
        let root = self.root_input(args, 0)?;
        let base = self.builder.ins().iadd_imm_u(root, i64::from(heap::HEADER));
        let source = self.builder.ins().iadd(base, start);
        let sig = abi::import_callback(
            self.module,
            &mut self.builder,
            [self.pointer; 3],
            self.pointer,
        );
        let result = self.invoke(sig, leaf, &[self.runtime, source, width]);
        self.require(result, claim.miss);
        self.store_root(dst, result)?;
        self.finish_claim(claim)?;
        self.recover(allocate, |this| this.window_effect(pc, args))?;
        self.builder.ins().jump(join, &[]);
        self.enter_local(join);
        Ok(())
    }

    fn text_byte(&mut self, bytes: Value, index: Value) -> Value {
        let ptr = self.builder.ins().iadd(bytes, index);
        self.builder
            .ins()
            .load(types::I8, MemFlagsData::trusted(), ptr, 0)
    }

    fn affix(
        &mut self,
        bytes: Value,
        len: Value,
        pattern: Value,
        size: Value,
        suffix: bool,
    ) -> Value {
        let fits = self
            .builder
            .ins()
            .icmp(IntCC::UnsignedLessThanOrEqual, size, len);
        let compare = self.builder.create_block();
        let done = self.builder.create_block();
        self.builder.append_block_param(done, types::I8);
        let no = self.builder.ins().iconst(types::I8, 0);
        self.builder
            .ins()
            .brif(fits, compare, &[], done, &[no.into()]);
        self.enter_local(compare);
        let source = if suffix {
            let offset = self.builder.ins().isub(len, size);
            self.builder.ins().iadd(bytes, offset)
        } else {
            bytes
        };
        self.bytes_equal(source, pattern, size, done)
    }

    pub(super) fn text_equal(&mut self, a: Value, b: Value, miss: Block) -> Value {
        let done = self.builder.create_block();
        self.builder.append_block_param(done, types::I8);
        // Keep predicates on their branches. Passing the identity test to
        // the join forces a boolean to stay live across the header loads.
        let compare = self.builder.create_block();
        let lengths = self.builder.create_block();
        let identical = self.builder.ins().icmp(IntCC::Equal, a, b);
        let yes = self.builder.ins().iconst(types::I8, 1);
        self.builder
            .ins()
            .brif(identical, done, &[yes.into()], lengths, &[]);
        self.enter_local(lengths);
        let [alen, blen] = [a, b].map(|ptr| access::length(self, ptr));
        let different = self.builder.ins().icmp(IntCC::NotEqual, alen, blen);
        let no = self.builder.ins().iconst(types::I8, 0);
        self.builder
            .ins()
            .brif(different, done, &[no.into()], compare, &[]);
        self.enter_local(compare);
        // Literal and sliced text can have distinct addresses. Equal lengths
        // of exactly one permit a byte load from each initialized tail.
        let single = self.builder.create_block();
        // Favor the one-byte path. Keep the wider poll check out of line.
        let other = self.miss_block();
        let byte = self.builder.ins().icmp_imm_u(IntCC::Equal, alen, 1);
        self.builder.ins().brif(byte, single, &[], other, &[]);
        self.enter_local(single);
        let [left, right] = [a, b].map(|ptr| {
            self.builder
                .ins()
                .load(types::I8, MemFlagsData::trusted(), ptr, heap::HEADER)
        });
        let same = self.builder.ins().icmp(IntCC::Equal, left, right);
        self.builder.ins().jump(done, &[same.into()]);
        self.enter_local(other);
        // Long equal-length strings retain the Runtime poll schedule.
        let short = self.builder.ins().icmp_imm_u(
            IntCC::UnsignedLessThanOrEqual,
            alen,
            heap::TEXT_BATCH_BYTES as i64,
        );
        self.require(short, miss);
        let [left, right] =
            [a, b].map(|ptr| self.builder.ins().iadd_imm_u(ptr, i64::from(heap::HEADER)));
        self.bytes_equal(left, right, alen, done)
    }

    // Both callers have proved that each pointer covers size bytes.
    // Keep the non-collecting call off the inline comparison path.
    fn bytes_equal(&mut self, source: Value, pattern: Value, size: Value, done: Block) -> Value {
        // Unsigned (size - 8) <= 8 admits exactly 8..=16. The two
        // words can overlap. Suffix starts and tails can be unaligned.
        let words = self.builder.create_block();
        let general = self.miss_block();
        let tail = self.builder.ins().iadd_imm_s(size, -8);
        let pair = self
            .builder
            .ins()
            .icmp_imm_u(IntCC::UnsignedLessThanOrEqual, tail, 8);
        self.builder.ins().brif(pair, words, &[], general, &[]);
        self.enter_local(words);
        let [a, b] = [source, pattern].map(|ptr| {
            let end = self.builder.ins().iadd(ptr, tail);
            [ptr, end].map(|addr| {
                self.builder
                    .ins()
                    .load(types::I64, MemFlagsData::new().with_notrap(), addr, 0)
            })
        });
        let first = self.builder.ins().bxor(a[0], b[0]);
        let last = self.builder.ins().bxor(a[1], b[1]);
        let diff = self.builder.ins().bor(first, last);
        let same = self.builder.ins().icmp_imm_u(IntCC::Equal, diff, 0);
        self.builder.ins().jump(done, &[same.into()]);

        self.enter_local(general);
        let cmp = self.compare_bytes(source, pattern, size);
        let same = self.builder.ins().icmp_imm_u(IntCC::Equal, cmp, 0);
        self.builder.ins().jump(done, &[same.into()]);
        self.enter_local(done);
        self.builder.block_params(done)[0]
    }

    fn compare_bytes(&mut self, source: Value, pattern: Value, size: Value) -> Value {
        let sig = abi::import_callback(
            self.module,
            &mut self.builder,
            [self.pointer; 3],
            types::I32,
        );
        let leaf = self.header_word(self.vmctx, offset_of!(JitVmCtx, compare_bytes));
        self.invoke(sig, leaf, &[source, pattern, size])
    }
}
