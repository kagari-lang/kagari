//! Scalar legalization for the existing Unit/Bool/i32 native subset.
use crate::internal_error;
use cranelift_codegen::ir::{self, InstBuilder, MemFlagsData, condcodes::IntCC, types};
use cranelift_frontend::FunctionBuilder;
use kagari_codegen::diagnostic::BackendCompileError;
use std::mem::offset_of;
use {
    kagari_exec::abi::native_call::{
        JIT_STATUS_OK, JIT_VALUE_TAG_BOOL, JIT_VALUE_TAG_I32, JIT_VALUE_TAG_UNIT, JitValue,
    },
    kagari_exec::operations::BinaryOp,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ScalarType {
    Unit,
    Bool,
    I32,
}

impl ScalarType {
    pub(super) fn clif_type(self) -> ir::Type {
        match self {
            Self::Unit | Self::Bool => types::I8,
            Self::I32 => types::I32,
        }
    }

    pub(super) fn value(self, payload: ir::Value) -> LoweredValue {
        LoweredValue { ty: self, payload }
    }

    pub(super) fn constant(self, builder: &mut FunctionBuilder<'_>, value: i64) -> LoweredValue {
        self.value(builder.ins().iconst(self.clif_type(), value))
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct LoweredValue {
    pub(super) ty: ScalarType,
    pub(super) payload: ir::Value,
}

pub(super) fn emit_resource_check(
    builder: &mut FunctionBuilder<'_>,
    poll: (ir::SigRef, ir::Value),
    runtime_ptr: ir::Value,
    helper_error_block: ir::Block,
    offset: usize,
) {
    let offset = builder.ins().iconst(types::I64, offset as i64);
    let call = builder
        .ins()
        .call_indirect(poll.0, poll.1, &[runtime_ptr, offset]);
    let status = builder.inst_results(call)[0];
    let ok = builder
        .ins()
        .icmp_imm_s(IntCC::Equal, status, i64::from(JIT_STATUS_OK));
    let continue_block = builder.create_block();
    builder.ins().brif(
        ok,
        continue_block,
        &[],
        helper_error_block,
        &[status.into()],
    );
    builder.switch_to_block(continue_block);
}

pub(super) fn emit_unit(builder: &mut FunctionBuilder<'_>) -> LoweredValue {
    ScalarType::Unit.constant(builder, 0)
}

pub(super) struct OverflowEdge(pub(super) ir::Block, pub(super) ir::Value);

pub(super) fn emit_binary(
    builder: &mut FunctionBuilder<'_>,
    op: BinaryOp,
    lhs: LoweredValue,
    rhs: LoweredValue,
    overflow: Option<OverflowEdge>,
) -> Result<LoweredValue, BackendCompileError> {
    let both_i32 = lhs.ty == ScalarType::I32 && rhs.ty == ScalarType::I32;
    let condition = match op {
        BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul if both_i32 => {
            let lhs = builder.ins().sextend(types::I64, lhs.payload);
            let rhs = builder.ins().sextend(types::I64, rhs.payload);
            let payload = match op {
                BinaryOp::Add => builder.ins().iadd(lhs, rhs),
                BinaryOp::Sub => builder.ins().isub(lhs, rhs),
                BinaryOp::Mul => builder.ins().imul(lhs, rhs),
                _ => unreachable!(),
            };
            let edge = overflow.ok_or_else(|| internal_error("missing scalar overflow status"))?;
            return Ok(checked_i32(builder, payload, edge));
        }
        BinaryOp::Eq if lhs.ty == rhs.ty => IntCC::Equal,
        BinaryOp::Lt if both_i32 => IntCC::SignedLessThan,
        _ => {
            return Err(BackendCompileError::unsupported(format!(
                "Cranelift baseline does not support binary `{op:?}` for {:?} and {:?}",
                lhs.ty, rhs.ty
            )));
        }
    };
    Ok(ScalarType::Bool.value(builder.ins().icmp(condition, lhs.payload, rhs.payload)))
}

fn checked_i32(
    builder: &mut FunctionBuilder<'_>,
    value: ir::Value,
    edge: OverflowEdge,
) -> LoweredValue {
    // Inputs are sign-extended i32. Their sum, difference, product and negation
    // fit i64, so checking the widened result detects each i32 overflow before
    // any later instruction can observe it or hide it through another operation.
    let below = builder
        .ins()
        .icmp_imm_s(IntCC::SignedLessThan, value, i64::from(i32::MIN));
    let above = builder
        .ins()
        .icmp_imm_s(IntCC::SignedGreaterThan, value, i64::from(i32::MAX));
    let overflow = builder.ins().bor(below, above);
    let next = builder.create_block();
    let OverflowEdge(block, status) = edge;
    builder
        .ins()
        .brif(overflow, block, &[status.into()], next, &[]);
    builder.switch_to_block(next);
    ScalarType::I32.value(builder.ins().ireduce(types::I32, value))
}

pub(super) fn emit_store_result(
    builder: &mut FunctionBuilder<'_>,
    result_ptr: ir::Value,
    value: LoweredValue,
) {
    let flags = MemFlagsData::new();
    let (tag, payload) = match value.ty {
        ScalarType::Unit => (
            JIT_VALUE_TAG_UNIT,
            builder.ins().uextend(types::I64, value.payload),
        ),
        ScalarType::Bool => (
            JIT_VALUE_TAG_BOOL,
            builder.ins().uextend(types::I64, value.payload),
        ),
        ScalarType::I32 => (
            JIT_VALUE_TAG_I32,
            builder.ins().sextend(types::I64, value.payload),
        ),
    };
    let tag = builder.ins().iconst(types::I8, i64::from(tag));
    builder
        .ins()
        .store(flags, tag, result_ptr, offset_of!(JitValue, tag) as i32);
    builder.ins().store(
        flags,
        payload,
        result_ptr,
        offset_of!(JitValue, payload) as i32,
    );
}
