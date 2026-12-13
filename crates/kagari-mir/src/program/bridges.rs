//! Verify intrinsic interface shims without treating them as new implementations.
use crate::{
    function::MirModule,
    instruction::{CallTarget, Instruction, OperationResult, Terminator},
};
use kagari_base::{cancellation::CancellationToken, identity::DefinitionKind};
use kagari_exec::exec_types::{GeneratedEntry, PublicItem};
use kagari_types::{
    scalar::BuiltinType,
    ty::{TyKind, substitution::TypeTransformError},
};
use std::collections::HashSet;

pub(crate) fn valid(
    module: &MirModule,
    cancel: &CancellationToken,
) -> Result<bool, TypeTransformError> {
    let mut wrappers = HashSet::new();
    for item in &module.abi.public_items {
        cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
        let PublicItem::InterfaceTable(table) = item else {
            continue;
        };
        if !table.key.is_bridge() {
            continue;
        }
        let TyKind::Trait(interface) = table.trait_type.kind() else {
            return Ok(false);
        };
        for method in &table.methods {
            let Ok(member) =
                interface
                    .declaration
                    .child(DefinitionKind::Method, &method.signature.name, 0)
            else {
                return Ok(false);
            };
            let Some(identity) = table.key.wrapper(&member) else {
                return Ok(false);
            };
            let Some(function) = module
                .functions
                .iter()
                .find(|function| function.instance == identity)
            else {
                return Ok(false);
            };
            let [block] = function.blocks.as_slice() else {
                return Ok(false);
            };
            let count = function.params.len();
            if block.instructions.len() != count + 1 {
                return Ok(false);
            }
            let Instruction::Call { dst, callee, args } = &block.instructions[count] else {
                return Ok(false);
            };
            let result_type = &method.signature.return_type;
            if function.semantic.result.as_ref() != Some(result_type) {
                return Ok(false);
            }
            let forwarded_result = match (dst, &block.terminator) {
                (OperationResult::Value(result), Some(Terminator::Return(Some(value)))) => {
                    value == result
                }
                (OperationResult::DiscardUnit, Some(Terminator::Return(None))) => {
                    matches!(result_type.kind(), TyKind::Builtin(BuiltinType::Unit))
                }
                (OperationResult::Diverges, Some(Terminator::Unreachable)) => {
                    result_type.is_never()
                }
                _ => false,
            };
            let forwarded = args.len() == count
                && block.instructions[..count].iter().zip(args).enumerate().all(|(index, (instruction, arg))| {
                    matches!(instruction, Instruction::LoadLocal { dst, local } if dst == arg && local.index() == index)
                })
                && forwarded_result;
            let target_matches = match callee {
                CallTarget::Function(target) if table.generic_params.is_empty() => module
                    .functions
                    .get(target.index())
                    .filter(|target| target.semantic.result.as_ref() == Some(result_type))
                    .and_then(|target| target.semantic.protocol_adapter.as_ref())
                    .is_some_and(|required| {
                        required.receiver == table.for_type
                            && &required.interface == interface
                            && required.member == member
                            && required.arguments.is_empty()
                    }),
                _ => false,
            };
            if !forwarded || !target_matches {
                return Ok(false);
            }
            wrappers.insert(function.id);
        }
    }
    // A well-formed binder key does not declare a generated body on its own.
    for function in &module.functions {
        cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
        if matches!(
            function.instance.generated.as_deref(),
            Some(GeneratedEntry::BridgeWrapper(_))
        ) && !wrappers.contains(&function.id)
        {
            return Ok(false);
        }
    }
    Ok(true)
}
