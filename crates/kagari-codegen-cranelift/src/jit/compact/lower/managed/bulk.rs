//! Checked root-free slot moves. No address survives a safepoint.
use super::{BodyLowering, abi};
use cranelift_codegen::ir::{InstBuilder, Value, condcodes::IntCC};
use kagari_codegen::{
    compact::physical::{Emit, access},
    diagnostic::BackendCompileError,
};
use kagari_exec::{
    heap::{self, ArrayKind},
    jit::{CallArgs, JitTrap, JitVmCtx},
};
use std::mem::offset_of;

impl BodyLowering<'_> {
    pub(super) fn copy_range(
        &mut self,
        pc: usize,
        args: CallArgs,
        element: ArrayKind,
        within: bool,
    ) -> Result<(), BackendCompileError> {
        let src = self.load_root_at(self.root_input_home(args, 0)?)?;
        let dst = if within {
            src
        } else {
            self.load_root_at(self.root_input_home(args, 1)?)?
        };
        let from = self.argument_bits(self.scalar_input(args.scalars, 0)?)?;
        let to = self.argument_bits(self.scalar_input(args.scalars, 1)?)?;
        let count = self.argument_bits(self.scalar_input(args.scalars, 2)?)?;
        let source_len = access::length(self, src);
        let target_len = if within {
            source_len
        } else {
            access::length(self, dst)
        };
        let bad_src = self.outside_range(source_len, from, count);
        let bad_dst = self.outside_range(target_len, to, count);
        let bad = self.builder.ins().bor(bad_src, bad_dst);
        self.trap_if(bad, pc, JitTrap::ArrayIndexOutOfBounds)?;

        // The checked extents fit the allocated tails, including the
        // one-past address of an empty range. Use memmove even for two
        // Buffer arguments since their roots can alias.
        let width = element.width() as i64;
        let src = self.slot_address(src, from, width);
        let dst = self.slot_address(dst, to, width);
        let bytes = self.builder.ins().imul_imm_u(count, width);
        let leaf = self.header_word(self.vmctx, offset_of!(JitVmCtx, move_bytes));
        let sig = abi::import_callback(
            self.module,
            &mut self.builder,
            [self.pointer; 3],
            self.pointer,
        );
        self.invoke(sig, leaf, &[dst, src, bytes]);
        Ok(())
    }

    fn outside_range(&mut self, len: Value, start: Value, count: Value) -> Value {
        // An overflowing start + count must never appear to fit.
        let past = self
            .builder
            .ins()
            .icmp(IntCC::UnsignedGreaterThan, start, len);
        let left = self.builder.ins().isub(len, start);
        let long = self
            .builder
            .ins()
            .icmp(IntCC::UnsignedGreaterThan, count, left);
        self.builder.ins().bor(past, long)
    }

    fn slot_address(&mut self, root: Value, offset: Value, width: i64) -> Value {
        let base = self.builder.ins().iadd_imm_u(root, i64::from(heap::HEADER));
        let index = self.builder.ins().imul_imm_u(offset, width);
        self.builder.ins().iadd(base, index)
    }
}
