//! Verify intrinsic interface shims without treating them as new implementations.
use crate::{
    function::MirModule,
    instruction::{CallTarget, Instruction, Terminator},
};
use kagari_base::{cancellation::CancellationToken, identity::DefinitionKind};
use kagari_exec::{
    call_contracts::adapter::SharedAdapterWitness,
    exec_types::{GeneratedEntry, PublicItem},
};
use kagari_types::{
    language::operation::NativeCallableRequirement,
    ty::{
        GenericParam, TyKind,
        binder::{BinderOwner, TupleBinderRole},
        substitution::TypeTransformError,
    },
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
            let Instruction::Call {
                dst: Some(result),
                callee,
                args,
            } = &block.instructions[count]
            else {
                return Ok(false);
            };
            let forwarded = args.len() == count
                && block.instructions[..count].iter().zip(args).enumerate().all(|(index, (instruction, arg))| {
                    matches!(instruction, Instruction::LoadLocal { dst, local } if dst == arg && local.index() == index)
                })
                && matches!(&block.terminator, Some(Terminator::Return(Some(value))) if value == result);
            let target_matches = match (callee, &function.semantic.generic) {
                (CallTarget::Function(target), None) if table.generic_params.is_empty() => module
                    .functions
                    .get(target.index())
                    .filter(|target| target.semantic.generic.is_none())
                    .and_then(|target| target.semantic.protocol_adapter.as_ref())
                    .is_some_and(|required| {
                        required.receiver == table.for_type
                            && &required.interface == interface
                            && required.member == member
                            && required.arguments.is_empty()
                    }),
                (CallTarget::Shared(call), Some(body)) => {
                    let Some(owner) = table.wrapper_binder(&member) else {
                        return Ok(false);
                    };
                    if body.parameters.len() != table.generic_params.len()
                        || !body.parameters.iter().enumerate().all(|(position, param)| {
                            param.owner == owner && param.position == position
                        })
                    {
                        return Ok(false);
                    }
                    let arguments: Vec<_> =
                        body.parameters.iter().map(GenericParam::as_type).collect();
                    let Some(applied) = table.instantiate(&arguments, &body.parameters) else {
                        return Ok(false);
                    };
                    let TyKind::Trait(interface) = applied.trait_type.into_kind() else {
                        return Ok(false);
                    };
                    let witness = SharedAdapterWitness {
                        requirement: NativeCallableRequirement {
                            receiver: applied.for_type,
                            interface,
                            member,
                            arguments: Vec::new(),
                        },
                        call: (**call).clone(),
                    };
                    let Some((generic, required, _)) = witness.template() else {
                        return Ok(false);
                    };
                    module
                        .functions
                        .iter()
                        .find(|target| target.instance == call.instance)
                        .is_some_and(|target| {
                            target.semantic.generic.as_ref() == Some(&generic)
                                && target.semantic.protocol_adapter.as_ref() == Some(&required)
                        })
                }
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
        let semantic = &function.semantic;
        if let Some(BinderOwner::Tuple(tuple)) = semantic
            .generic
            .as_ref()
            .and_then(|body| body.parameters.first())
            .map(|parameter| &parameter.owner)
        {
            let admitted = match tuple.role {
                TupleBinderRole::Helper => semantic.protocol_adapter.is_some(),
                TupleBinderRole::Wrapper(_) => wrappers.contains(&function.id),
                TupleBinderRole::Table => false,
            };
            if !admitted {
                return Ok(false);
            }
        }
    }
    Ok(true)
}
