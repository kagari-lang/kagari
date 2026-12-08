//! Project checked Compact scalar facts without making backends depend on Bytecode.
use crate::{
    compact::{
        program::{SlotType, TypedConstant},
        verify::VerifiedCompactProgram,
        word::{DecodedInstruction, Opcode, Operands},
    },
    instruction::ConstantOperand,
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    abi::{native_call::JitValue, representation::ValueType},
    ids::FunctionRef,
    operations::BinaryOp,
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ProjectionError {
    #[error("unknown Compact function {0:?}")]
    Function(FunctionRef),
    #[error(
        "Compact native lift requires a synchronous zero-argument non-closure function with no reference slots or outgoing windows"
    )]
    Abi,
    #[error("Compact native lift does not support scalar type `{0}`")]
    Type(String),
    #[error(
        "Compact native lift does not support {opcode} at word PC {pc} in a straight-line scalar function"
    )]
    Instruction { opcode: Opcode, pc: usize },
    #[error("Compact scalar projection cancelled")]
    Cancelled,
}

type BinarySink<S, E> = fn(&mut S, usize, BinaryOp, u32, u32, Result<u32, i32>) -> Result<(), E>;

/// A compile-time receiver for already checked scalar operations. The binary RHS
/// is `Ok(slot)` for a scalar home or `Err(immediate)` for an i32 literal.
pub struct ScalarSink<S, E> {
    pub slot: fn(&mut S, ValueType) -> Result<(), E>,
    pub poll: fn(&mut S, usize) -> Result<(), E>,
    pub constant: fn(&mut S, u32, JitValue) -> Result<(), E>,
    pub copy: fn(&mut S, u32, u32) -> Result<(), E>,
    pub binary: BinarySink<S, E>,
    pub reject: fn(ProjectionError) -> E,
}

/// Replay the selected sealed body to a backend. Each slot is declared in
/// bank order; instructions follow execution order. Returns `(word_pc, slot)`
/// for the final return, with `None` for `ReturnUnit`. A sink must discard any
/// partial output on error. Deployment separately admits the emitted metadata.
pub fn project<S, E>(
    program: &VerifiedCompactProgram,
    id: FunctionRef,
    cancel: &CancellationToken,
    state: &mut S,
    sink: &ScalarSink<S, E>,
) -> Result<(usize, Option<u32>), E> {
    let reject = sink.reject;
    let check = || {
        cancel
            .check()
            .map_err(|_| reject(ProjectionError::Cancelled))
    };
    check()?;
    let function = program
        .function(id)
        .ok_or_else(|| reject(ProjectionError::Function(id)))?;
    if function.is_async
        || program.closure_entry(id).is_some()
        || !function.signature.params.is_empty()
        || !function.refs.is_empty()
        || function.max_out_refs != 0
        || function.max_out_scalars != 0
    {
        return Err(reject(ProjectionError::Abi));
    }
    scalar_type(&function.signature.result).map_err(reject)?;
    let (last, body) = program
        .instructions(id)
        .expect("sealed body")
        .split_last()
        .expect("sealed terminator");
    let result = match (last.opcode, last.operands) {
        (Opcode::ReturnScalar, Operands::A { a }) => Some(a),
        (Opcode::ReturnUnit, Operands::None) => None,
        _ => return Err(reject(unsupported(last))),
    };
    let owner = program.owner_module(id).expect("sealed function owner");
    let constants = &program.program().modules[owner.index()].constants;
    for slot in &function.scalars {
        check()?;
        let SlotType::Value(ty) = slot else {
            return Err(reject(ProjectionError::Abi));
        };
        (sink.slot)(state, scalar_type(ty).map_err(reject)?)?;
    }
    for instruction in body {
        check()?;
        project_instruction(instruction, constants, state, sink)?;
    }
    Ok((last.start_pc, result))
}

fn scalar_type(ty: &Ty) -> Result<ValueType, ProjectionError> {
    match ty.kind() {
        TyKind::Builtin(BuiltinType::I32) => Ok(ValueType::I32),
        TyKind::Builtin(BuiltinType::Bool) => Ok(ValueType::Bool),
        TyKind::Builtin(BuiltinType::Unit) => Ok(ValueType::Unit),
        _ => Err(ProjectionError::Type(ty.display_name())),
    }
}

fn project_instruction<S, E>(
    instruction: &DecodedInstruction,
    constants: &[TypedConstant],
    state: &mut S,
    sink: &ScalarSink<S, E>,
) -> Result<(), E> {
    let pc = instruction.start_pc;
    match (instruction.opcode, instruction.operands) {
        (Opcode::Poll, Operands::None) => return (sink.poll)(state, pc),
        (Opcode::LoadImmI, Operands::Imm { dst, imm }) => {
            return (sink.constant)(state, dst, JitValue::i32(imm));
        }
        (Opcode::LoadConst | Opcode::LoadConstWide, Operands::Index { reg, index }) => {
            let value = match constants[index as usize].value {
                ConstantOperand::Unit => JitValue::unit(),
                ConstantOperand::Bool(value) => JitValue::bool(value),
                ConstantOperand::I32(value) => JitValue::i32(value),
                _ => return Err((sink.reject)(unsupported(instruction))),
            };
            return (sink.constant)(state, reg, value);
        }
        (Opcode::MoveScalar, Operands::Ab { a, b }) => return (sink.copy)(state, a, b),
        _ => {}
    }
    let op = match instruction.opcode {
        Opcode::AddI32 | Opcode::AddI32Imm => BinaryOp::Add,
        Opcode::SubI32 | Opcode::SubI32Imm => BinaryOp::Sub,
        Opcode::MulI32 | Opcode::MulI32Imm => BinaryOp::Mul,
        Opcode::EqI32 => BinaryOp::Eq,
        Opcode::LtI32 => BinaryOp::Lt,
        _ => return Err((sink.reject)(unsupported(instruction))),
    };
    let (dst, lhs, rhs) = match instruction.operands {
        Operands::Abc { a, b, c } => (a, b, Ok(c)),
        Operands::AluImm { dst, lhs, imm } => (dst, lhs, Err(imm)),
        _ => return Err((sink.reject)(unsupported(instruction))),
    };
    (sink.binary)(state, pc, op, dst, lhs, rhs)
}

fn unsupported(instruction: &DecodedInstruction) -> ProjectionError {
    ProjectionError::Instruction {
        opcode: instruction.opcode,
        pc: instruction.start_pc,
    }
}
