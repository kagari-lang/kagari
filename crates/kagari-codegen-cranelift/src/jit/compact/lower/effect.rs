//! Run effects against Runtime-owned roots through a native-stack scalar packet.
use super::BodyLowering;
use cranelift_codegen::ir::{
    self, AbiParam, InstBuilder, MemFlagsData, Signature, StackSlotData, StackSlotKind, types,
};
use cranelift_frontend::FunctionBuilder;
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_exec::jit::{ABSENT_SCALAR, EffectScalars, JitVmCtx};
use std::mem::{align_of, offset_of, size_of};

const RESULT_OFFSET: i32 = offset_of!(EffectScalars, result) as i32;

pub(super) struct EffectLowering {
    stack: ir::StackSlot,
    signature: ir::SigRef,
}

impl EffectLowering {
    fn new(builder: &mut FunctionBuilder<'_>, pointer: ir::Type) -> Self {
        let stack = builder.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot,
            size_of::<EffectScalars>() as u32,
            align_of::<EffectScalars>().trailing_zeros() as u8,
        ));
        let mut signature = Signature::new(builder.func.signature.call_conv);
        // Runtime pointer, Compact word PC, and packet pointer.
        signature.params.extend([AbiParam::new(pointer); 3]);
        signature.returns.push(AbiParam::new(types::I32));
        let signature = builder.import_signature(signature);
        Self { stack, signature }
    }
}

impl BodyLowering<'_> {
    pub(super) fn effect(
        &mut self,
        pc: usize,
        inputs: [Option<u32>; 2],
        output: Option<u32>,
    ) -> Result<(), BackendCompileError> {
        let effect = self
            .effects
            .get_or_insert_with(|| EffectLowering::new(&mut self.builder, self.pointer));
        let (stack, signature) = (effect.stack, effect.signature);
        let zero = self.builder.ins().iconst(types::I64, 0);
        for (index, input) in inputs.into_iter().enumerate() {
            let slot = self
                .builder
                .ins()
                .iconst(types::I32, i64::from(input.unwrap_or(ABSENT_SCALAR) as i32));
            let bits = if let Some(input) = input {
                let (ty, value) = self.read(input)?;
                self.pack_scalar(ty, value)
            } else {
                zero
            };
            let slot_offset = offset_of!(EffectScalars, inputs) + index * size_of::<u32>();
            let bits_offset = offset_of!(EffectScalars, values) + index * size_of::<u64>();
            self.builder
                .ins()
                .stack_store(self.pointer, slot, stack, slot_offset as i32);
            self.builder
                .ins()
                .stack_store(self.pointer, bits, stack, bits_offset as i32);
        }
        let output_slot = self.builder.ins().iconst(
            types::I32,
            i64::from(output.unwrap_or(ABSENT_SCALAR) as i32),
        );
        self.builder.ins().stack_store(
            self.pointer,
            output_slot,
            stack,
            offset_of!(EffectScalars, output) as i32,
        );
        self.builder
            .ins()
            .stack_store(self.pointer, zero, stack, RESULT_OFFSET);
        let packet = self.builder.ins().stack_addr(self.pointer, stack, 0);
        let pc = self.builder.ins().iconst(self.pointer, pc as i64);
        let callback = self.builder.ins().load(
            self.pointer,
            MemFlagsData::trusted(),
            self.vmctx,
            offset_of!(JitVmCtx, effect) as i32,
        );
        let call =
            self.builder
                .ins()
                .call_indirect(signature, callback, &[self.runtime, pc, packet]);
        let status = self.builder.inst_results(call)[0];
        self.check_status(status);
        if let Some(dst) = output {
            self.load_scalar_result(dst, stack, RESULT_OFFSET)?;
        }
        Ok(())
    }
}
