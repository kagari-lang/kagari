//! Reads borrow immutable flat text only until this operation returns.
use super::{BodyLowering, abi};
use cranelift_codegen::ir::{InstBuilder, MemFlagsData, Value, condcodes::IntCC, types};
use kagari_codegen::{
    compact::physical::{Emit, access},
    diagnostic::BackendCompileError,
};
use kagari_exec::{
    heap,
    jit::{
        CallArgs, JitTrap, JitVmCtx,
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
                    self.builder.switch_to_block(inside);
                    let byte = self.text_byte(bytes, index);
                    let boundary =
                        self.builder
                            .ins()
                            .icmp_imm_s(IntCC::SignedGreaterThanOrEqual, byte, -64);
                    self.builder.ins().jump(done, &[boundary.into()]);
                    self.builder.switch_to_block(done);
                    self.builder.block_params(done)[0]
                }
            }
        };
        let bits = self.builder.ins().uextend(types::I64, result);
        self.write_bits(dst, bits)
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
        self.builder
            .ins()
            .brif(fits, compare, &[], done, &[fits.into()]);
        self.builder.switch_to_block(compare);
        let source = if suffix {
            let offset = self.builder.ins().isub(len, size);
            self.builder.ins().iadd(bytes, offset)
        } else {
            bytes
        };
        let sig = abi::import_callback(
            self.module,
            &mut self.builder,
            [self.pointer; 3],
            types::I32,
        );
        let leaf = self.header_word(self.vmctx, offset_of!(JitVmCtx, compare_bytes));
        let cmp = self.invoke(sig, leaf, &[source, pattern, size]);
        let same = self.builder.ins().icmp_imm_u(IntCC::Equal, cmp, 0);
        self.builder.ins().jump(done, &[same.into()]);
        self.builder.switch_to_block(done);
        self.builder.block_params(done)[0]
    }
}
