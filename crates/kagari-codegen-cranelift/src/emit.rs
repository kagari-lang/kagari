//! MIR-to-CLIF emission for the existing native scalar subset.
use crate::{
    entry, internal_error,
    scalar::{define_value, emit_binary, emit_constant, emit_unary, emit_unit, read_value},
};
use cranelift_module::{FuncId, Module};
use kagari_codegen::{BackendConfiguration, BackendFunctionInput, diagnostic::BackendCompileError};
use kagari_exec::{
    abi::{native::NativeType, native_call::JIT_POLL_EXECUTION_SYMBOL, representation::ValueType},
    ids::FunctionRef,
    native::ExecutableFunctionArtifact,
    operations::{BinaryOp, UnaryOp},
};
use kagari_mir::{
    function::MirFunction,
    instruction::{Instruction, Terminator},
};

pub(super) fn lower<M: Module>(
    module: &mut M,
    configuration: &BackendConfiguration,
    input: BackendFunctionInput<'_>,
) -> Result<(FuncId, ExecutableFunctionArtifact), BackendCompileError> {
    let function = input.function();
    check_subset(function)?;
    let [helper] = input.links().helpers.as_slice() else {
        return Err(internal_error(
            "expected exactly one execution polling helper",
        ));
    };
    if helper.symbol != JIT_POLL_EXECUTION_SYMBOL
        || helper.parameters != [NativeType::Pointer, NativeType::I64]
        || helper.results != [NativeType::I32]
    {
        return Err(internal_error(
            "invalid execution polling helper declaration",
        ));
    }
    let facts = input
        .analysis()
        .block(function.entry)
        .expect("sealed entry facts");
    let block = &function.blocks[function.entry.index()];
    let id = FunctionRef::new(function.id.index());
    let symbol = format!("kagari_native_{}", id.index());
    entry::lower(module, configuration, id, symbol, |builder, abi| {
        let mut values = vec![None; function.temps.len()];
        for (index, instruction) in block.instructions.iter().enumerate() {
            let point = facts
                .instruction(index)
                .expect("sealed point facts")
                .logical_offset();
            abi.poll(builder, point);
            let overflow = if matches!(
                instruction,
                Instruction::Unary {
                    op: UnaryOp::Neg,
                    ..
                } | Instruction::Binary {
                    op: BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul,
                    ..
                }
            ) {
                abi.overflow_at(point)
            } else {
                abi.overflow_block()
            };
            match instruction {
                Instruction::LoadConst { dst, constant } => {
                    let value = emit_constant(builder, constant)?;
                    define_value(&mut values, dst.temp, value)?;
                }
                Instruction::Move { dst, src } => {
                    let value = read_value(&values, src.temp)?;
                    define_value(&mut values, dst.temp, value)?;
                }
                Instruction::Unary { dst, op, operand } => {
                    let value =
                        emit_unary(builder, *op, read_value(&values, operand.temp)?, overflow)?;
                    define_value(&mut values, dst.temp, value)?;
                }
                Instruction::Binary { dst, op, lhs, rhs } => {
                    let value = emit_binary(
                        builder,
                        *op,
                        read_value(&values, lhs.temp)?,
                        read_value(&values, rhs.temp)?,
                        overflow,
                    )?;
                    define_value(&mut values, dst.temp, value)?;
                }
                _ => unreachable!("checked native subset"),
            }
        }
        abi.poll(builder, facts.terminator().logical_offset());
        let Some(Terminator::Return(value)) = &block.terminator else {
            unreachable!("checked scalar return")
        };
        match value {
            Some(value) => read_value(&values, value.temp),
            None => Ok(emit_unit(builder)),
        }
    })
}

fn check_subset(function: &MirFunction) -> Result<(), BackendCompileError> {
    if function.effects.may_suspend {
        return Err(BackendCompileError::unsupported(
            "Cranelift cannot execute resume bodies",
        ));
    }
    let scalar = |ty| matches!(ty, ValueType::Unit | ValueType::Bool | ValueType::I32);
    if !function.params.is_empty() {
        return Err(BackendCompileError::unsupported(
            "Cranelift baseline requires zero arguments",
        ));
    }
    if !scalar(function.return_type)
        || function.locals.iter().any(|l| !scalar(l.ty))
        || function.temps.iter().any(|t| !scalar(t.ty))
    {
        return Err(BackendCompileError::unsupported(
            "Cranelift baseline cannot emit precise stack maps for non-scalar slots",
        ));
    }
    if function.blocks.len() != 1
        || !matches!(
            function.blocks[function.entry.index()].terminator,
            Some(Terminator::Return(_))
        )
    {
        return Err(BackendCompileError::unsupported(
            "Cranelift baseline does not support control flow",
        ));
    }
    for instruction in &function.blocks[function.entry.index()].instructions {
        if !matches!(
            instruction,
            Instruction::LoadConst { .. }
                | Instruction::Move { .. }
                | Instruction::Unary { .. }
                | Instruction::Binary { .. }
        ) {
            return Err(BackendCompileError::unsupported(format!(
                "Cranelift baseline does not support instruction `{instruction:?}`"
            )));
        }
    }
    Ok(())
}
