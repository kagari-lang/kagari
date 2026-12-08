//! Scalar legalization for the existing Unit/Bool/i32 native subset.
use crate::internal_error;
use cranelift_codegen::ir::{self, InstBuilder, MemFlagsData, condcodes::IntCC, types};
use cranelift_frontend::FunctionBuilder;
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_mir::{ids::TempId, instruction::Constant};
use std::mem::offset_of;
use {
    kagari_exec::abi::native_call::{
        JIT_STATUS_OK, JIT_VALUE_TAG_BOOL, JIT_VALUE_TAG_I32, JIT_VALUE_TAG_UNIT, JitValue,
    },
    kagari_exec::operations::{BinaryOp, UnaryOp},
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

pub(super) fn emit_constant(
    builder: &mut FunctionBuilder<'_>,
    constant: &Constant,
) -> Result<LoweredValue, BackendCompileError> {
    match constant {
        Constant::Unit => Ok(emit_unit(builder)),
        Constant::Bool(value) => Ok(ScalarType::Bool.constant(builder, i64::from(*value))),
        Constant::I32(value) => Ok(ScalarType::I32.constant(builder, i64::from(*value))),
        unsupported => Err(BackendCompileError::unsupported(format!(
            "Cranelift baseline does not support constant `{unsupported:?}`"
        ))),
    }
}

pub(super) fn emit_unit(builder: &mut FunctionBuilder<'_>) -> LoweredValue {
    ScalarType::Unit.constant(builder, 0)
}

pub(super) fn emit_unary(
    builder: &mut FunctionBuilder<'_>,
    op: UnaryOp,
    operand: LoweredValue,
    overflow_block: ir::Block,
) -> Result<LoweredValue, BackendCompileError> {
    match (op, operand.ty) {
        (UnaryOp::Neg, ScalarType::I32) => {
            let operand = builder.ins().sextend(types::I64, operand.payload);
            let payload = builder.ins().ineg(operand);
            Ok(checked_i32(builder, payload, overflow_block.into()))
        }
        (UnaryOp::Not, ScalarType::Bool) => {
            let is_false = builder.ins().icmp_imm_s(IntCC::Equal, operand.payload, 0);
            Ok(ScalarType::Bool.value(is_false))
        }
        _ => Err(BackendCompileError::unsupported(format!(
            "Cranelift baseline does not support unary `{op:?}` for {:?}",
            operand.ty
        ))),
    }
}

pub(super) enum OverflowEdge {
    Trap(ir::Block),
    #[cfg(test)]
    Status(ir::Block, ir::Value),
}

impl From<ir::Block> for OverflowEdge {
    fn from(block: ir::Block) -> Self {
        Self::Trap(block)
    }
}

pub(super) fn emit_binary(
    builder: &mut FunctionBuilder<'_>,
    op: BinaryOp,
    lhs: LoweredValue,
    rhs: LoweredValue,
    overflow: impl Into<OverflowEdge>,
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
            return Ok(checked_i32(builder, payload, overflow.into()));
        }
        BinaryOp::Eq if lhs.ty == rhs.ty => IntCC::Equal,
        BinaryOp::NotEq if lhs.ty == rhs.ty => IntCC::NotEqual,
        BinaryOp::Lt if both_i32 => IntCC::SignedLessThan,
        BinaryOp::Gt if both_i32 => IntCC::SignedGreaterThan,
        BinaryOp::Le if both_i32 => IntCC::SignedLessThanOrEqual,
        BinaryOp::Ge if both_i32 => IntCC::SignedGreaterThanOrEqual,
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
    match edge {
        OverflowEdge::Trap(block) => builder.ins().brif(overflow, block, &[], next, &[]),
        #[cfg(test)]
        OverflowEdge::Status(block, status) => {
            builder
                .ins()
                .brif(overflow, block, &[status.into()], next, &[])
        }
    };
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

pub(super) fn read_value(
    values: &[Option<LoweredValue>],
    id: TempId,
) -> Result<LoweredValue, BackendCompileError> {
    values
        .get(id.index())
        .and_then(|value| *value)
        .ok_or_else(|| internal_error(format!("missing lowered SSA value {}", id.index())))
}

pub(super) fn define_value(
    values: &mut [Option<LoweredValue>],
    id: TempId,
    value: LoweredValue,
) -> Result<(), BackendCompileError> {
    match values.get_mut(id.index()) {
        Some(slot @ None) => {
            *slot = Some(value);
            Ok(())
        }
        _ => Err(internal_error(format!(
            "invalid SSA definition {}",
            id.index()
        ))),
    }
}
