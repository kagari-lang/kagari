//! Retention checks use independently derived liveness.
#[cfg(test)]
mod tests;

use crate::{
    analysis::FunctionAnalysis,
    function::MirFunction,
    ids::BlockId,
    instruction::Instruction,
    verify::{Context, MirVerificationError, MirVerificationErrorKind as Error, analysis::Budget},
};
use kagari_exec::{abi::representation::ValueType, contracts::ContractError};
use kagari_types::ty::{Ty, TyKind};

// A host-typed heap slot can be a captured cell. At publication and before
// parking, execution must still check actual values, including tuple contents,
// and active loans/guards: a parameter's Host annotation proves no lifetime.
pub(super) fn invalid_retained_slot(physical: ValueType, semantic: Option<&Ty>) -> bool {
    match (physical, semantic.map(Ty::kind)) {
        (ValueType::HostHandle | ValueType::HeapObject, Some(TyKind::Host(_))) => false,
        (ValueType::HostHandle, _) | (_, Some(TyKind::Host(_))) => true,
        _ => false,
    }
}

pub(super) fn verify(
    function: &MirFunction,
    analysis: &FunctionAnalysis,
    context: Context<'_>,
    budget: &mut Budget,
) -> Result<(), MirVerificationError> {
    if !function.effects.may_suspend {
        return Ok(());
    }
    for (block_index, block) in function.blocks.iter().enumerate() {
        let id = BlockId::new(block_index);
        let context = Context {
            block: Some(id),
            ..context
        };
        budget.work(1, context)?;
        let facts = analysis.block(id).expect("verified analysis");
        if !facts.reachable() {
            continue;
        }
        for (index, instruction) in block.instructions.iter().enumerate() {
            let context = Context {
                instruction: Some(index),
                span: Some(block.instruction_spans[index]),
                ..context
            };
            budget.work(1, context)?;
            if !matches!(instruction, Instruction::Await { .. }) {
                continue;
            }
            let live = facts.instruction(index).expect("instruction facts").live();
            budget.work(function.temps.len() + function.locals.len(), context)?;
            if live.temps().any(|temp| {
                invalid_retained_slot(
                    function.temps[temp.index()].ty,
                    function.semantic.registers.get(&temp.index()),
                )
            }) || live.locals().any(|local| {
                invalid_retained_slot(
                    function.locals[local.index()].ty,
                    function.semantic.locals.get(&local.index()),
                )
            }) {
                return Err(
                    context.error(Error::Contract(ContractError::InvalidOperation {
                        reason: "host capability live across await",
                    })),
                );
            }
        }
    }
    Ok(())
}
