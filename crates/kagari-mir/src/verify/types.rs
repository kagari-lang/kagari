//! Exact MIR slot types are independent of their physical value carriers.
use crate::{
    function::{MirFunction, MirTy},
    ids::{LocalId, TempId},
    instruction::{CallTarget, Instruction, MirValue, Terminator},
    verify::{Context, MirVerificationError, MirVerificationErrorKind as Error},
};
use kagari_exec::{
    abi::representation::{ValueType, semantic_representation},
    contracts::ContractError,
};

pub(super) fn verify_frame(
    function: &MirFunction,
    context: Context<'_>,
) -> Result<(), MirVerificationError> {
    for (index, local) in function.locals.iter().enumerate() {
        context.check_cancel()?;
        let id = LocalId::new(index);
        if local.ty == ValueType::Never && index >= function.params.len()
            || function
                .local_type(id)
                .is_none_or(|ty| !matches_slot(ty, local.ty))
        {
            return Err(context.error(Error::InvalidLocal(id)));
        }
    }
    for index in function
        .semantic
        .locals
        .keys()
        .chain(function.carriers.locals.keys())
    {
        context.check_cancel()?;
        if *index >= function.locals.len() {
            return Err(context.error(Error::InvalidLocal(LocalId::new(*index))));
        }
    }
    for index in function
        .semantic
        .registers
        .keys()
        .chain(function.carriers.registers.keys())
    {
        context.check_cancel()?;
        let id = TempId::new(*index);
        if function.temps.get(*index).is_none_or(|slot| {
            function
                .temp_type(id)
                .is_none_or(|ty| !matches_slot(ty, slot.ty))
        }) {
            return Err(context.error(Error::InvalidTemp(id)));
        }
    }
    for (index, param) in function.params.iter().enumerate() {
        context.check_cancel()?;
        if function.semantic.params.get(&index)
            != function.semantic.locals.get(&param.local.index())
        {
            return Err(context.error(Error::InvalidParameterLayout));
        }
    }
    if function.semantic.params.len() != function.params.len()
        || function
            .semantic
            .result
            .as_ref()
            .is_some_and(|ty| semantic_representation(ty) != function.return_type)
    {
        return Err(context.error(Error::InvalidParameterLayout));
    }
    Ok(())
}

fn matches_slot(ty: MirTy<'_>, representation: ValueType) -> bool {
    ty.representation() == representation
        && !matches!(ty, MirTy::Cell(payload) if payload.is_never())
}

pub(super) fn value(
    function: &MirFunction,
    value: MirValue,
    context: Context<'_>,
) -> Result<(), MirVerificationError> {
    if function.temp_type(value.temp).is_none() {
        return Err(context.error(Error::InvalidTemp(value.temp)));
    }
    Ok(())
}

pub(super) fn verify_instruction(
    function: &MirFunction,
    instruction: &Instruction,
    operands: &[MirValue],
    output: Option<MirValue>,
    context: Context<'_>,
) -> Result<(), MirVerificationError> {
    for operand in operands.iter().copied().chain(output) {
        value(function, operand, context)?;
    }
    let ty = |value: MirValue| function.temp_type(value.temp);
    let same = match *instruction {
        Instruction::LoadLocal { dst, local } => ty(dst) == function.local_type(local),
        Instruction::StoreLocal { local, src } => ty(src) == function.local_type(local),
        Instruction::Move { dst, src } => ty(dst) == ty(src),
        Instruction::MakeCell { dst, value } => cell_payload(ty(dst), ty(value)),
        Instruction::ReadCell { dst, cell } => cell_payload(ty(cell), ty(dst)),
        Instruction::WriteCell { cell, value } => cell_payload(ty(cell), ty(value)),
        _ => {
            // Ordinary operations cannot define a cell. Only capture construction
            // and positional transport may consume one without unwrapping it.
            !output.is_some_and(|dst| matches!(ty(dst), Some(MirTy::Cell(_))))
                && (matches!(
                    instruction,
                    Instruction::MakeClosure { .. }
                        | Instruction::MakeFuture { .. }
                        | Instruction::Call {
                            callee: CallTarget::Function(_),
                            ..
                        }
                ) || operands
                    .iter()
                    .all(|&input| !matches!(ty(input), Some(MirTy::Cell(_)))))
        }
    };
    if !same {
        return Err(
            context.error(Error::Contract(ContractError::InvalidOperation {
                reason: "MIR storage transfer has incompatible semantic types",
            })),
        );
    }
    Ok(())
}

pub(super) fn verify_terminator(
    function: &MirFunction,
    terminator: &Terminator,
    value: MirValue,
    context: Context<'_>,
) -> Result<(), MirVerificationError> {
    let actual = function.temp_type(value.temp);
    if !matches!(actual, Some(MirTy::Value(_)))
        || matches!(terminator, Terminator::Return(_))
            && function
                .semantic
                .result
                .as_ref()
                .is_some_and(|ty| actual != Some(MirTy::Value(ty)))
    {
        return Err(
            context.error(Error::Contract(ContractError::InvalidOperation {
                reason: "MIR terminator has incompatible semantic type",
            })),
        );
    }
    Ok(())
}

fn cell_payload(cell: Option<MirTy<'_>>, value: Option<MirTy<'_>>) -> bool {
    matches!((cell, value), (Some(MirTy::Cell(a)), Some(MirTy::Value(b))) if a == b)
}
