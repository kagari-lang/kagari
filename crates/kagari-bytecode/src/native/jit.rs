//! Project sealed Compact bodies into the J01 scalar JIT contract.

use super::scalar::ProjectionError;
use crate::{
    program::{ConstantOperand, SlotType, TypedConstant},
    verify::VerifiedCompactProgram,
    word::{
        DecodedInstruction, Opcode, Operands,
        numeric::{NumericBinaryOp, NumericOp},
    },
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    abi::representation::ValueType,
    ids::FunctionRef,
    jit::{ScalarBody, ScalarInstruction, ScalarOperand},
    operations::BinaryOp,
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

/// Project one synchronous, straight-line, call-free function without references,
/// outgoing windows, or captures. Slots retain Compact scalar-bank order, with
/// the user parameters first in signature order.
///
/// Only Compact `Poll` instructions become poll instructions in the projection.
/// Binary operations and the final return carry their original word-start PCs;
/// the consumer must poll at the return PC before reading the result.
///
/// Returns `Ok(None)` for unsupported bodies, or an error for cancellation or
/// an invalid function reference in the sealed program.
pub fn project(
    program: &VerifiedCompactProgram,
    id: FunctionRef,
    cancel: &CancellationToken,
) -> Result<Option<ScalarBody>, ProjectionError> {
    let check = || cancel.check().map_err(|_| ProjectionError::Cancelled);
    check()?;
    let function = program.function(id).ok_or(ProjectionError::Function(id))?;
    if function.is_async
        || !function.refs.is_empty()
        || function.max_out_refs != 0
        || function.max_out_scalars != 0
        || program
            .closure_entry(id)
            .is_some_and(|entry| !entry.captures().is_empty())
        || scalar_type(&function.signature.result).is_none()
    {
        return Ok(None);
    }
    let (last, body) = program
        .instructions(id)
        .and_then(<[_]>::split_last)
        .ok_or(ProjectionError::Function(id))?;
    let result = match (last.opcode, last.operands) {
        (Opcode::ReturnScalar, Operands::A { a }) => Some(a),
        (Opcode::ReturnUnit, Operands::None) => None,
        _ => return Ok(None),
    };
    // The seal proves the exact parameter prefix in each bank. Restricting every
    // parameter to a materialized scalar makes that prefix the entire input ABI.
    for ty in &function.signature.params {
        check()?;
        if scalar_type(ty).is_none() {
            return Ok(None);
        }
    }
    let mut slots = Vec::with_capacity(function.scalars.len());
    for slot in &function.scalars {
        check()?;
        let SlotType::Value(ty) = slot else {
            return Ok(None);
        };
        let Some(ty) = scalar_type(ty) else {
            return Ok(None);
        };
        slots.push(ty);
    }
    let owner = program
        .owner_module(id)
        .ok_or(ProjectionError::Function(id))?;
    let constants = &program
        .program()
        .modules
        .get(owner.index())
        .ok_or(ProjectionError::Function(id))?
        .constants;
    let mut instructions = Vec::with_capacity(body.len());
    for instruction in body {
        check()?;
        let Some(projected) = project_instruction(instruction, constants, id)? else {
            return Ok(None);
        };
        instructions.push(projected);
    }
    check()?;
    Ok(Some(ScalarBody {
        slots,
        param_count: function.signature.params.len(),
        instructions,
        return_pc: last.start_pc,
        result,
    }))
}

fn scalar_type(ty: &Ty) -> Option<ValueType> {
    match ty.kind() {
        TyKind::Builtin(BuiltinType::Unit) => Some(ValueType::Unit),
        TyKind::Builtin(BuiltinType::Bool) => Some(ValueType::Bool),
        TyKind::Builtin(BuiltinType::I32) => Some(ValueType::I32),
        TyKind::Builtin(BuiltinType::I64) => Some(ValueType::I64),
        TyKind::Builtin(BuiltinType::F64) => Some(ValueType::F64),
        _ => None,
    }
}

fn project_instruction(
    instruction: &DecodedInstruction,
    constants: &[TypedConstant],
    id: FunctionRef,
) -> Result<Option<ScalarInstruction>, ProjectionError> {
    let pc = instruction.start_pc;
    Ok(Some(match (instruction.opcode, instruction.operands) {
        (Opcode::Poll, Operands::None) => ScalarInstruction::Poll { pc },
        (Opcode::LoadImmI, Operands::Imm { dst, imm }) => ScalarInstruction::Constant {
            dst,
            bits: i64::from(imm) as u64,
        },
        (Opcode::LoadConst | Opcode::LoadConstWide, Operands::Index { reg, index }) => {
            let bits = constants
                .get(index as usize)
                .and_then(constant_bits)
                .ok_or(ProjectionError::Function(id))?;
            ScalarInstruction::Constant { dst: reg, bits }
        }
        (Opcode::MoveScalar, Operands::Ab { a, b }) => ScalarInstruction::Copy { dst: a, src: b },
        (opcode, operands) => {
            let Some((op, dst, lhs, rhs)) = binary(opcode, operands) else {
                return Ok(None);
            };
            ScalarInstruction::Binary {
                pc,
                op,
                dst,
                lhs,
                rhs,
            }
        }
    }))
}

fn constant_bits(constant: &TypedConstant) -> Option<u64> {
    match (&constant.value, constant.ty) {
        (ConstantOperand::Unit, BuiltinType::Unit) => Some(0),
        (ConstantOperand::Bool(value), BuiltinType::Bool) => Some(u64::from(*value)),
        (value, ty @ (BuiltinType::I32 | BuiltinType::I64 | BuiltinType::F64)) => {
            value.numeric_payload(ty)
        }
        _ => None,
    }
}

fn binary(opcode: Opcode, operands: Operands) -> Option<(BinaryOp, u32, u32, ScalarOperand)> {
    Some(match (opcode, operands) {
        (
            opcode,
            Operands::Abc {
                a: dst,
                b: lhs,
                c: rhs,
            },
        ) => {
            let op = match opcode {
                Opcode::AddI32 | Opcode::AddI64 => BinaryOp::Add,
                Opcode::SubI32 | Opcode::SubI64 => BinaryOp::Sub,
                Opcode::MulI32 => BinaryOp::Mul,
                Opcode::EqI32 => BinaryOp::Eq,
                Opcode::LtI32 => BinaryOp::Lt,
                _ => return None,
            };
            (op, dst, lhs, ScalarOperand::Slot(rhs))
        }
        (opcode, Operands::AluImm { dst, lhs, imm }) => {
            let op = match opcode {
                Opcode::AddI32Imm => BinaryOp::Add,
                Opcode::SubI32Imm => BinaryOp::Sub,
                Opcode::MulI32Imm => BinaryOp::Mul,
                _ => return None,
            };
            (op, dst, lhs, ScalarOperand::Immediate(imm))
        }
        (
            Opcode::NumericBinary,
            Operands::Numeric {
                dst,
                lhs,
                rhs: Some(rhs),
                op:
                    NumericOp::Binary {
                        op,
                        input,
                        rhs: right,
                    },
            },
        ) if input == right => {
            let op = match (input, op) {
                (BuiltinType::I32 | BuiltinType::I64 | BuiltinType::F64, NumericBinaryOp::Add) => {
                    BinaryOp::Add
                }
                (BuiltinType::I32 | BuiltinType::I64 | BuiltinType::F64, NumericBinaryOp::Sub) => {
                    BinaryOp::Sub
                }
                (BuiltinType::I32 | BuiltinType::F64, NumericBinaryOp::Mul) => BinaryOp::Mul,
                (BuiltinType::I32, NumericBinaryOp::Eq) => BinaryOp::Eq,
                (BuiltinType::I32, NumericBinaryOp::Lt) => BinaryOp::Lt,
                _ => return None,
            };
            (op, dst, lhs, ScalarOperand::Slot(rhs))
        }
        _ => return None,
    })
}
