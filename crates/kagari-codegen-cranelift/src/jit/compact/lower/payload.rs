//! Committed payload traffic and the common cold edge to Runtime.
use super::{BodyLowering, abi, emit::int_type};
use cranelift_codegen::ir::{self, InstBuilder, MemFlagsData, types};
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::{
    compact::physical::{
        Emit,
        memory::{Area, Effect, Load, Memory, Receiver, Recovery},
    },
    diagnostic::BackendCompileError,
};
use kagari_exec::jit::{CallArgs, JitBody, JitVmCtx, ScalarOperand};
use std::mem::offset_of;

impl<'a> BodyLowering<'a> {
    pub(super) fn miss_block(&mut self) -> ir::Block {
        let miss = self.builder.create_block();
        self.builder.set_cold_block(miss);
        miss
    }

    pub(super) fn recover(
        &mut self,
        miss: ir::Block,
        fallback: impl FnOnce(&mut Self) -> Result<(), BackendCompileError>,
    ) -> Result<(), BackendCompileError> {
        let join = self.continuation();
        self.builder.ins().jump(join, &[]);
        self.enter_local(miss);
        // Clear before reconstructing the original call or constructor
        // operands. A later effect must preserve every staged argument.
        self.prepare_outgoing()?;
        fallback(self)?;
        self.builder.ins().jump(join, &[]);
        self.enter_local(join);
        Ok(())
    }
}

fn flags(area: Area) -> MemFlagsData {
    if matches!(area, Area::Unaligned) {
        MemFlagsData::new().with_notrap()
    } else {
        MemFlagsData::trusted()
    }
}

impl Memory for BodyLowering<'_> {
    type Miss = ir::Block;

    fn body(&self) -> &JitBody {
        self.flow.body
    }

    fn direct_heap(&self) -> bool {
        self.plan.direct_heap
    }

    fn direct_window(&self) -> bool {
        self.plan.direct_heap
    }

    fn consume(
        &mut self,
        pc: usize,
        args: CallArgs,
        _: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        self.window_effect(pc, args)
    }

    fn retire(&mut self) -> Result<(), BackendCompileError> {
        self.retire_staged()
    }

    fn root(&mut self, id: u32) -> Result<Self::V, BackendCompileError> {
        self.load_root(id)
    }

    fn set_root(&mut self, id: u32, word: Self::V) -> Result<(), BackendCompileError> {
        let word = self.resize(word, self.pointer.bits(), false);
        self.store_root(id, word)
    }

    fn bind_immediate(&mut self, id: u32, fields: [Self::V; 2]) {
        self.flow.bind_immediate(id, fields);
    }

    fn immediate(&self, id: u32) -> Option<[Self::V; 2]> {
        self.flow.immediate(id)
    }

    fn root_arg(&mut self, args: CallArgs, index: u16) -> Result<Self::V, BackendCompileError> {
        self.root_input(args, index)
    }

    fn bound_length(&mut self, owner: Receiver) -> Result<Option<Self::V>, BackendCompileError> {
        let root = match owner {
            Receiver::Local(id) => id,
            Receiver::Window(args) => {
                let Some(&id) = args.root_values(&self.flow.body.ssa.operands).first() else {
                    return Ok(None);
                };
                id
            }
        };
        let count = self
            .plan
            .guards
            .array_length(root)
            .or_else(|| self.explicit_lengths.get(&root).copied());
        match count {
            Some(ScalarOperand::Slot(id)) => self.read_bits(id).map(Some),
            Some(ScalarOperand::Immediate(n)) => {
                Ok(Some(self.builder.ins().iconst(types::I64, i64::from(n))))
            }
            None => Ok(None),
        }
    }

    fn address(
        &mut self,
        _: usize,
        base: Self::V,
        start: i32,
        index: Self::V,
        stride: usize,
    ) -> Self::V {
        // Translate the byte stride into a CLIF address scale. The
        // shared memory operation has already checked the index.
        let offset = if stride.is_power_of_two() {
            self.builder
                .ins()
                .ishl_imm_u(index, i64::from(stride.trailing_zeros()))
        } else {
            self.builder.ins().imul_imm_u(index, stride as i64)
        };
        let data = if start == 0 {
            base
        } else {
            self.builder.ins().iadd_imm_s(base, i64::from(start))
        };
        self.builder.ins().iadd(data, offset)
    }

    fn load(&mut self, ptr: Self::V, load: Load) -> Self::V {
        self.builder
            .ins()
            .load(int_type(load.bits), flags(load.area), ptr, load.offset)
    }

    fn store(&mut self, ptr: Self::V, offset: i32, area: Area, value: Self::V) {
        self.builder.ins().store(flags(area), value, ptr, offset);
    }

    fn when(&mut self, condition: Self::V, cold: bool, emit: impl FnOnce(&mut Self)) {
        let run = self.builder.create_block();
        let join = self.builder.create_block();
        if cold {
            self.builder.set_cold_block(run);
        }
        self.builder.ins().brif(condition, run, &[], join, &[]);
        self.enter_local(run);
        emit(self);
        self.builder.ins().jump(join, &[]);
        self.enter_local(join);
    }

    fn remember(&mut self, parent: Self::V) {
        let callback = self.header_word(self.vmctx, offset_of!(JitVmCtx, remember));
        let sig = abi::import_callback(self.module, &mut self.builder, [self.pointer; 2], None);
        let call = self
            .builder
            .ins()
            .call_indirect(sig, callback, &[self.runtime, parent]);
        if let Some(maps) = self.output.maps() {
            maps.helper(self.builder.func, call);
        }
    }

    fn load_or(&mut self, condition: Self::V, ptr: Self::V, load: Load, other: Self::V) -> Self::V {
        let read = self.builder.create_block();
        let join = self.builder.create_block();
        self.builder.append_block_param(join, types::I64);
        self.builder
            .ins()
            .brif(condition, read, &[], join, &[other.into()]);
        self.enter_local(read);
        let raw = self.load(ptr, load);
        let word = self.resize(raw, 64, false);
        self.builder.ins().jump(join, &[word.into()]);
        self.enter_local(join);
        self.builder.block_params(join)[0]
    }

    fn cold(&mut self) -> Self::Miss {
        self.miss_block()
    }

    fn require(&mut self, condition: Self::V, miss: Self::Miss) {
        self.require(condition, miss)
    }

    fn effect_at(
        &mut self,
        miss: Recovery<Self::Miss>,
        effect: Effect,
    ) -> Result<(), BackendCompileError> {
        let emit = |this: &mut Self| this.frame_effect(effect.pc, effect.inputs, effect.output);
        if let Recovery::Retry(miss) | Recovery::Inactive(miss) = miss {
            self.recover(miss, emit)
        } else {
            self.prepare_outgoing()?;
            emit(self)
        }
    }
}
