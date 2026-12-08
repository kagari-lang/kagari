//! Private native lift of verified Compact instructions.
#[cfg(test)]
mod tests;

use crate::{
    CraneliftBackend, entry, internal_error, jit,
    scalar::{LoweredValue, ScalarType, emit_binary, emit_unit},
};
use cranelift_frontend::{FunctionBuilder, Variable};
use cranelift_module::{FuncId, Module};
use kagari_bytecode::{
    compact::{
        program::{SlotType, TypedConstant},
        verify::VerifiedCompactProgram,
        word::{DecodedInstruction, Opcode, Operands},
    },
    instruction::ConstantOperand,
};
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_exec::{
    abi::compact_native_call::overflow_status,
    ids::FunctionRef,
    native::{ExecutableFunctionArtifact, NativeCompilationProduct},
    operations::BinaryOp,
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

fn compile(
    backend: &CraneliftBackend,
    program: &VerifiedCompactProgram,
    id: FunctionRef,
) -> Result<NativeCompilationProduct, BackendCompileError> {
    jit::compile(backend.isa.clone(), |module| {
        lower(module, backend, program, id)
    })
}

fn lower<M: Module>(
    module: &mut M,
    backend: &CraneliftBackend,
    program: &VerifiedCompactProgram,
    id: FunctionRef,
) -> Result<(FuncId, ExecutableFunctionArtifact), BackendCompileError> {
    let function = program
        .function(id)
        .ok_or_else(|| internal_error("unknown compact function"))?;
    let code = program
        .instructions(id)
        .expect("sealed compact instructions");
    if function.is_async
        || program.closure_entry(id).is_some()
        || !function.signature.params.is_empty()
    {
        return Err(BackendCompileError::unsupported(
            "compact native lift requires a synchronous zero-argument non-closure function",
        ));
    }
    if !function.refs.is_empty() || function.max_out_refs != 0 || function.max_out_scalars != 0 {
        return Err(BackendCompileError::unsupported(
            "compact native lift does not support reference slots or outgoing windows",
        ));
    }
    scalar_type(&function.signature.result)?;
    let (terminator, body) = code
        .split_last()
        .expect("sealed compact body has a terminator");
    if !matches!(terminator.opcode, Opcode::ReturnScalar | Opcode::ReturnUnit) {
        return Err(unsupported_instruction(terminator));
    }
    let constants = &program
        .program()
        .modules
        .iter()
        .find(|module| &module.identity == function.identity.module())
        .expect("sealed compact function owner")
        .constants;
    let symbol = format!("kagari_compact_{}", id.index());
    entry::lower(
        module,
        &backend.configuration,
        id,
        symbol,
        |builder, abi| {
            let slots = function
                .scalars
                .iter()
                .map(|slot| {
                    let SlotType::Value(ty) = slot else {
                        unreachable!("sealed scalar bank contains values, not cells")
                    };
                    let ty = scalar_type(ty)?;
                    Ok(ScalarSlot {
                        ty,
                        variable: builder.declare_var(ty.clif_type()),
                    })
                })
                .collect::<Result<Vec<_>, BackendCompileError>>()?;
            for instruction in body {
                lower_instruction(builder, abi, &slots, constants, instruction)?;
            }
            abi.poll(builder, terminator.start_pc);
            match (terminator.opcode, terminator.operands) {
                (Opcode::ReturnScalar, Operands::A { a }) => Ok(slots[a as usize].read(builder)),
                (Opcode::ReturnUnit, Operands::None) => Ok(emit_unit(builder)),
                _ => unreachable!("sealed scalar return operands"),
            }
        },
    )
}

fn scalar_type(ty: &Ty) -> Result<ScalarType, BackendCompileError> {
    match ty.kind() {
        TyKind::Builtin(BuiltinType::I32) => Ok(ScalarType::I32),
        TyKind::Builtin(BuiltinType::Bool) => Ok(ScalarType::Bool),
        TyKind::Builtin(BuiltinType::Unit) => Ok(ScalarType::Unit),
        _ => Err(BackendCompileError::unsupported(format!(
            "compact native lift does not support scalar type `{}`",
            ty.display_name()
        ))),
    }
}

#[derive(Clone, Copy)]
struct ScalarSlot {
    ty: ScalarType,
    variable: Variable,
}

impl ScalarSlot {
    fn read(self, builder: &mut FunctionBuilder<'_>) -> LoweredValue {
        self.ty.value(builder.use_var(self.variable))
    }

    fn define(self, builder: &mut FunctionBuilder<'_>, value: LoweredValue) {
        debug_assert_eq!(self.ty, value.ty);
        builder.def_var(self.variable, value.payload);
    }
}

fn lower_instruction(
    builder: &mut FunctionBuilder<'_>,
    abi: &mut entry::ScalarEntry,
    slots: &[ScalarSlot],
    constants: &[TypedConstant],
    instruction: &DecodedInstruction,
) -> Result<(), BackendCompileError> {
    let slot = |index: u32| slots[index as usize];
    let pc = instruction.start_pc;
    let (dst, value) = match (instruction.opcode, instruction.operands) {
        (Opcode::Poll, Operands::None) => {
            abi.poll(builder, pc);
            return Ok(());
        }
        (Opcode::LoadImmI, Operands::Imm { dst, imm }) => {
            (slot(dst), slot(dst).ty.constant(builder, i64::from(imm)))
        }
        (Opcode::LoadConst | Opcode::LoadConstWide, Operands::Index { reg, index }) => {
            let value = match constants[index as usize].value {
                ConstantOperand::Unit => 0,
                ConstantOperand::Bool(value) => i64::from(value),
                ConstantOperand::I32(value) => i64::from(value),
                _ => unreachable!("sealed constant has the supported destination's exact type"),
            };
            let dst = slot(reg);
            (dst, dst.ty.constant(builder, value))
        }
        (Opcode::MoveScalar, Operands::Ab { a, b }) => (slot(a), slot(b).read(builder)),
        (
            op @ (Opcode::AddI32
            | Opcode::SubI32
            | Opcode::MulI32
            | Opcode::AddI32Imm
            | Opcode::SubI32Imm
            | Opcode::MulI32Imm
            | Opcode::EqI32
            | Opcode::LtI32),
            operands,
        ) => {
            let (dst, lhs, rhs) = match operands {
                Operands::Abc { a, b, c } => (a, slot(b).read(builder), slot(c).read(builder)),
                Operands::AluImm { dst, lhs, imm } => (
                    dst,
                    slot(lhs).read(builder),
                    ScalarType::I32.constant(builder, i64::from(imm)),
                ),
                _ => unreachable!("sealed i32 binary operands"),
            };
            let op = match op {
                Opcode::AddI32 | Opcode::AddI32Imm => BinaryOp::Add,
                Opcode::SubI32 | Opcode::SubI32Imm => BinaryOp::Sub,
                Opcode::MulI32 | Opcode::MulI32Imm => BinaryOp::Mul,
                Opcode::EqI32 => BinaryOp::Eq,
                Opcode::LtI32 => BinaryOp::Lt,
                _ => unreachable!(),
            };
            let checked = matches!(op, BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul);
            let overflow = if checked {
                let status = overflow_status(pc).ok_or_else(|| {
                    internal_error("Compact overflow word PC exceeds status range")
                })?;
                abi.compact_overflow_at(builder, pc, status)
            } else {
                abi.overflow_block().into()
            };
            let value = emit_binary(builder, op, lhs, rhs, overflow)?;
            if checked {
                // Like the Compact VM, trap before a new cancellation check can
                // mask overflow. Poll only on the successful path, before commit.
                abi.poll(builder, pc);
            }
            (slot(dst), value)
        }
        _ => return Err(unsupported_instruction(instruction)),
    };
    dst.define(builder, value);
    Ok(())
}

fn unsupported_instruction(instruction: &DecodedInstruction) -> BackendCompileError {
    BackendCompileError::unsupported(format!(
        "compact native lift does not support {} at word PC {} in a straight-line scalar function",
        instruction.opcode, instruction.start_pc
    ))
}
