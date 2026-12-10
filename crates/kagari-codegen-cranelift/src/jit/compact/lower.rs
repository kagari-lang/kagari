//! Lower the Compact scalar projection to the J01 entry ABI.
use super::check_cancel;
use crate::internal_error;
use cranelift_codegen::ir::{
    self, AbiParam, InstBuilder, MemFlagsData, condcodes::IntCC, immediates::Ieee64, types,
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_jit::JITModule;
use cranelift_module::{FuncId, Module};
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_exec::{
    abi::{
        compact_native_call::overflow_status, native_call::JIT_STATUS_OK, representation::ValueType,
    },
    jit::{JitVmCtx, ScalarBody, ScalarInstruction, ScalarOperand},
    operations::BinaryOp,
};
use std::mem::{offset_of, size_of};

pub(super) fn define(
    module: &mut JITModule,
    body: &ScalarBody,
    cancel: &CancellationToken,
) -> Result<(FuncId, usize), BackendCompileError> {
    if body.param_count > body.slots.len() {
        return Err(internal_error("Compact JIT parameters exceed slot count"));
    }
    let target = module.target_config();
    let pointer = AbiParam::new(target.pointer_type());
    let status = AbiParam::new(types::I32);
    let mut context = module.make_context();
    context.func.signature.params.extend([pointer; 3]);
    context.func.signature.returns.push(status);
    let mut poll_sig = module.make_signature();
    poll_sig.params.extend([pointer; 2]); // runtime pointer, usize word PC
    poll_sig.returns.push(status);

    let mut frontend = FunctionBuilderContext::new();
    let mut builder = FunctionBuilder::new(&mut context.func, &mut frontend);
    let entry = builder.create_block();
    builder.append_block_params_for_function_params(entry);
    builder.switch_to_block(entry);
    let vmctx = builder.block_params(entry)[0];
    let args = builder.block_params(entry)[1];
    let out = builder.block_params(entry)[2];
    let error = builder.create_block();
    builder.append_block_param(error, types::I32);
    let pointer = target.pointer_type();
    let runtime = builder.ins().load(
        pointer,
        MemFlagsData::trusted(),
        vmctx,
        offset_of!(JitVmCtx, runtime) as i32,
    );
    let poll = builder.ins().load(
        pointer,
        MemFlagsData::trusted(),
        vmctx,
        offset_of!(JitVmCtx, poll) as i32,
    );
    let poll_sig = builder.import_signature(poll_sig);

    let mut lower = BodyLowering {
        builder,
        slots: Vec::with_capacity(body.slots.len()),
        pointer,
        runtime,
        poll,
        poll_sig,
        error,
    };
    for (index, &ty) in body.slots.iter().enumerate() {
        check_cancel(cancel)?;
        let clif_ty = scalar_type(ty)?;
        let value = if index >= body.param_count {
            None
        } else if ty == ValueType::Unit {
            Some(lower.builder.ins().iconst(clif_ty, 0))
        } else {
            let offset = index
                .checked_mul(size_of::<u64>())
                .and_then(|n| i32::try_from(n).ok())
                .ok_or_else(|| internal_error("Compact JIT argument offset exceeds CLIF range"))?;
            let bits = lower
                .builder
                .ins()
                .load(types::I64, MemFlagsData::trusted(), args, offset);
            Some(match ty {
                ValueType::I64 => bits,
                ValueType::F64 => {
                    lower
                        .builder
                        .ins()
                        .bitcast(types::F64, MemFlagsData::new(), bits)
                }
                _ => lower.builder.ins().ireduce(clif_ty, bits),
            })
        };
        lower.slots.push(Slot { ty, value });
    }
    for instruction in &body.instructions {
        check_cancel(cancel)?;
        lower.instruction(instruction)?;
    }
    lower.finish(body.return_pc, body.result, out)?;
    lower.builder.finalize(target);

    check_cancel(cancel)?;
    let id = module
        .declare_anonymous_function(&context.func.signature)
        .map_err(|e| internal_error(format!("declare Compact JIT body: {e}")))?;
    module
        .define_function(id, &mut context)
        .map_err(|e| internal_error(format!("define Compact JIT body: {e}")))?;
    let layout = context
        .compiled_code()
        .and_then(|code| code.buffer.frame_layout())
        .ok_or_else(|| internal_error("compiled Compact JIT frame layout unavailable"))?;
    // Cranelift 0.137's SP-to-FP offset includes spills, callee-save storage,
    // and the outgoing helper argument area. With no tail calls or stack
    // arguments, 128 more bytes cover x86-64/Arm64 linkage, incoming Win64
    // home space, alignment, and inline probe reach. Runtime budgets the Rust
    // helper's own frame(s) separately.
    const ABI_OVERHEAD: usize = 128;
    let stack_bytes = layout.frame_to_fp_offset as usize + ABI_OVERHEAD;
    Ok((id, stack_bytes))
}

struct Slot {
    ty: ValueType,
    value: Option<ir::Value>,
}

struct BodyLowering<'a> {
    builder: FunctionBuilder<'a>,
    slots: Vec<Slot>,
    pointer: ir::Type,
    runtime: ir::Value,
    poll: ir::Value,
    poll_sig: ir::SigRef,
    error: ir::Block,
}

impl BodyLowering<'_> {
    fn instruction(&mut self, instruction: &ScalarInstruction) -> Result<(), BackendCompileError> {
        match *instruction {
            ScalarInstruction::Poll { pc } => self.poll(pc),
            ScalarInstruction::Constant { dst, bits } => {
                let ty = self.slot(dst)?.ty;
                let value = match ty {
                    ValueType::F64 => self.builder.ins().f64const(Ieee64::with_bits(bits)),
                    ValueType::I32 => self
                        .builder
                        .ins()
                        .iconst(types::I32, i64::from(bits as i32)),
                    ValueType::I64 => self.builder.ins().iconst(types::I64, bits as i64),
                    ValueType::Unit if bits == 0 => self.builder.ins().iconst(types::I8, 0),
                    ValueType::Bool if bits <= 1 => {
                        self.builder.ins().iconst(types::I8, bits as i64)
                    }
                    _ => return Err(internal_error("invalid Compact JIT scalar constant")),
                };
                self.write(dst, ty, value)?;
            }
            ScalarInstruction::Copy { dst, src } => {
                let (ty, value) = self.read(src)?;
                self.write(dst, ty, value)?;
            }
            ScalarInstruction::Binary {
                pc,
                op,
                dst,
                lhs,
                ref rhs,
            } => {
                let (ty, value) = self.binary(pc, op, lhs, rhs)?;
                self.write(dst, ty, value)?;
            }
        }
        Ok(())
    }

    fn binary(
        &mut self,
        pc: usize,
        op: BinaryOp,
        lhs: u32,
        rhs: &ScalarOperand,
    ) -> Result<(ValueType, ir::Value), BackendCompileError> {
        let (ty, lhs) = self.read(lhs)?;
        let (rhs_ty, rhs) = match *rhs {
            ScalarOperand::Slot(slot) => self.read(slot)?,
            ScalarOperand::Immediate(value) => (
                ValueType::I32,
                self.builder.ins().iconst(types::I32, i64::from(value)),
            ),
        };
        if ty != rhs_ty {
            return Err(internal_error(
                "mismatched Compact JIT binary operand types",
            ));
        }
        let value = match (ty, op) {
            (ValueType::I32 | ValueType::I64, BinaryOp::Add) => {
                let (value, overflow) = self.builder.ins().sadd_overflow(lhs, rhs);
                self.overflow(pc, overflow)?;
                value
            }
            (ValueType::I32 | ValueType::I64, BinaryOp::Sub) => {
                let (value, overflow) = self.builder.ins().ssub_overflow(lhs, rhs);
                self.overflow(pc, overflow)?;
                value
            }
            (ValueType::I32, BinaryOp::Mul) => {
                let (value, overflow) = self.builder.ins().smul_overflow(lhs, rhs);
                self.overflow(pc, overflow)?;
                value
            }
            (ValueType::I32, BinaryOp::Eq | BinaryOp::Lt) => {
                let condition = if op == BinaryOp::Eq {
                    IntCC::Equal
                } else {
                    IntCC::SignedLessThan
                };
                return Ok((
                    ValueType::Bool,
                    self.builder.ins().icmp(condition, lhs, rhs),
                ));
            }
            (ValueType::F64, BinaryOp::Add) => self.builder.ins().fadd(lhs, rhs),
            (ValueType::F64, BinaryOp::Sub) => self.builder.ins().fsub(lhs, rhs),
            (ValueType::F64, BinaryOp::Mul) => self.builder.ins().fmul(lhs, rhs),
            _ => {
                return Err(BackendCompileError::unsupported(format!(
                    "unsupported Compact JIT operation {op:?} for {ty:?}"
                )));
            }
        };
        Ok((ty, value))
    }

    fn overflow(&mut self, pc: usize, overflow: ir::Value) -> Result<(), BackendCompileError> {
        let status = overflow_status(pc)
            .ok_or_else(|| internal_error("Compact word PC exceeds native status range"))?;
        let status = self.builder.ins().iconst(types::I32, i64::from(status));
        self.stop_if(overflow, status);
        Ok(())
    }

    fn poll(&mut self, pc: usize) {
        let pc = self.builder.ins().iconst(self.pointer, pc as i64);
        let call = self
            .builder
            .ins()
            .call_indirect(self.poll_sig, self.poll, &[self.runtime, pc]);
        let status = self.builder.inst_results(call)[0];
        let failed =
            self.builder
                .ins()
                .icmp_imm_s(IntCC::NotEqual, status, i64::from(JIT_STATUS_OK));
        self.stop_if(failed, status);
    }

    fn stop_if(&mut self, condition: ir::Value, status: ir::Value) {
        let next = self.builder.create_block();
        self.builder
            .ins()
            .brif(condition, self.error, &[status.into()], next, &[]);
        self.builder.switch_to_block(next);
    }

    fn finish(
        &mut self,
        pc: usize,
        result: Option<u32>,
        out: ir::Value,
    ) -> Result<(), BackendCompileError> {
        self.poll(pc);
        if let Some(result) = result {
            let (ty, value) = self.read(result)?;
            let bits = match ty {
                ValueType::Unit | ValueType::Bool => self.builder.ins().uextend(types::I64, value),
                ValueType::I32 => self.builder.ins().sextend(types::I64, value),
                ValueType::I64 => value,
                ValueType::F64 => {
                    self.builder
                        .ins()
                        .bitcast(types::I64, MemFlagsData::new(), value)
                }
                _ => return Err(internal_error("invalid Compact JIT result type")),
            };
            self.builder
                .ins()
                .store(MemFlagsData::trusted(), bits, out, 0);
        }
        let ok = self
            .builder
            .ins()
            .iconst(types::I32, i64::from(JIT_STATUS_OK));
        self.builder.ins().return_(&[ok]);
        self.builder.switch_to_block(self.error);
        let status = self.builder.block_params(self.error)[0];
        self.builder.ins().return_(&[status]);
        self.builder.seal_all_blocks();
        Ok(())
    }

    fn slot(&self, index: u32) -> Result<&Slot, BackendCompileError> {
        self.slots
            .get(index as usize)
            .ok_or_else(|| internal_error("unknown Compact JIT scalar slot"))
    }

    fn read(&self, index: u32) -> Result<(ValueType, ir::Value), BackendCompileError> {
        let slot = self.slot(index)?;
        let value = slot
            .value
            .ok_or_else(|| internal_error("read of undefined Compact JIT scalar slot"))?;
        Ok((slot.ty, value))
    }

    fn write(
        &mut self,
        index: u32,
        ty: ValueType,
        value: ir::Value,
    ) -> Result<(), BackendCompileError> {
        let slot = self
            .slots
            .get_mut(index as usize)
            .filter(|slot| slot.ty == ty)
            .ok_or_else(|| internal_error("unknown or mismatched Compact JIT destination slot"))?;
        slot.value = Some(value);
        Ok(())
    }
}

fn scalar_type(ty: ValueType) -> Result<ir::Type, BackendCompileError> {
    match ty {
        ValueType::Unit | ValueType::Bool => Ok(types::I8),
        ValueType::I32 => Ok(types::I32),
        ValueType::I64 => Ok(types::I64),
        ValueType::F64 => Ok(types::F64),
        _ => Err(BackendCompileError::unsupported(format!(
            "unsupported Compact JIT slot: {ty:?}"
        ))),
    }
}
