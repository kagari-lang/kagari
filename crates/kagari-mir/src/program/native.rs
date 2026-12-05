//! Link provider-qualified imports against carried declarations and witnesses.
use crate::{
    function::MirModule,
    instruction::{CallTarget, ConstructionTarget as MirConstruction, Instruction},
    program::shared,
    verify::ValidatedMirModule,
};
use kagari_base::{cancellation::CancellationToken, identity::DefinitionKind};
use kagari_exec::{
    builtin_bridges::RuntimePrimitive,
    call_contracts::witness::OperationWitness,
    declarations::callable::CallableImplementation,
    exec_types::{
        ConcreteFunctionIdentity, InterfaceTableApplication, PublicItem, proofs::ProofCatalog,
    },
    native_import::{callables::NativeCallableOrigin, foundation::FoundationNative},
    operations::BinaryOp,
};
use kagari_types::{
    callable::Signature,
    language::Protocol,
    ty::{
        GenericParam,
        substitution::{TypeSubstitution, TypeTransformError},
    },
};

use std::collections::HashSet;

pub(super) fn validate(
    caller: &MirModule,
    closure: &[&ValidatedMirModule],
    catalog: &ProofCatalog<'_>,
    cancel: &CancellationToken,
) -> Result<bool, TypeTransformError> {
    for function in &caller.functions {
        for instruction in function.blocks.iter().flat_map(|block| &block.instructions) {
            let primitive = match instruction {
                Instruction::Binary {
                    op: BinaryOp::Eq | BinaryOp::NotEq,
                    lhs,
                    rhs,
                    ..
                } => Some((Protocol::PartialEq, vec![*lhs, *rhs])),
                Instruction::Call {
                    callee:
                        CallTarget::RuntimePrimitive(
                            primitive @ (RuntimePrimitive::ValueEq | RuntimePrimitive::ValueHash),
                        ),
                    args,
                    ..
                } => Some((
                    if *primitive == RuntimePrimitive::ValueEq {
                        Protocol::PartialEq
                    } else {
                        Protocol::Hash
                    },
                    args.to_vec(),
                )),
                _ => None,
            };
            if let Some((protocol, args)) = primitive {
                let facts = args
                    .iter()
                    .map(|value| {
                        (
                            value.ty,
                            function.semantic.registers.get(&value.temp.index()),
                        )
                    })
                    .collect::<Vec<_>>();
                if !catalog.primitive_comparison_valid(protocol, &facts, cancel)? {
                    return Ok(false);
                }
            }
            if let Instruction::MakeInterface {
                target: MirConstruction::Bound(required),
                ..
            } = instruction
            {
                let Some(body) = function.semantic.generic.as_ref() else {
                    return Ok(false);
                };
                if !required.bound_valid(catalog, &body.parameters, &body.bounds, cancel)? {
                    return Ok(false);
                }
            }
            if let Instruction::MakeInterface {
                target:
                    MirConstruction::Declared {
                        implementation,
                        arguments,
                        ..
                    },
                ..
            } = instruction
            {
                let body = function.semantic.generic.as_ref();
                let Some(table) = closure
                    .iter()
                    .filter(|owner| implementation.module() == &owner.identity)
                    .flat_map(|owner| &owner.abi.public_items)
                    .find_map(|item| match item {
                        PublicItem::InterfaceTable(table) if table.key == *implementation => table
                            .instantiate(
                                arguments,
                                body.map_or(&[], |body| body.parameters.as_slice()),
                            ),
                        _ => None,
                    })
                else {
                    return Ok(false);
                };
                for bound in &table.bounds {
                    if !catalog.constraints_hold(
                        &bound.ty,
                        &bound.constraints,
                        body.map_or(&[], |body| body.bounds.as_slice()),
                        cancel,
                    )? {
                        return Ok(false);
                    }
                }
            }
            if let Instruction::Call {
                callee: CallTarget::InterfaceMethod(call),
                ..
            } = instruction
            {
                let Some(contract) = catalog.trait_contract(&call.interface.declaration) else {
                    return Ok(false);
                };
                let body = function.semantic.generic.as_ref();
                if !call.check(
                    contract,
                    catalog,
                    body.map_or(&[], |body| body.parameters.as_slice()),
                    body.map_or(&[], |body| body.bounds.as_slice()),
                    cancel,
                )? {
                    return Ok(false);
                }
            }
        }

        if let Some(required) = &function.semantic.protocol_adapter
            && catalog
                .implicit_callable_signature(
                    required,
                    function
                        .semantic
                        .generic
                        .as_ref()
                        .map_or(&[], |body| body.bounds.as_slice()),
                    cancel,
                )?
                .is_none()
        {
            return Ok(false);
        }
    }
    if !native_slots_valid(caller, catalog, cancel)? {
        return Ok(false);
    }
    if !shared::valid(caller, closure, catalog, cancel)? {
        return Ok(false);
    }
    if caller
        .abi
        .native_declarations
        .iter()
        .flat_map(|declaration| &declaration.callable_requirements)
        .any(|required| !catalog.callable_requirement_valid(required))
    {
        return Ok(false);
    }
    let mut checked_paths = HashSet::new();
    for import in caller.native_applications() {
        if !FoundationNative::import_allowed(import, &caller.identity) {
            return Ok(false);
        }
        let Some(owner) = closure
            .iter()
            .find(|owner| import.instance.declaration.module() == &owner.identity)
        else {
            return Ok(false);
        };
        let Some(declaration) = owner
            .abi
            .native_declarations
            .iter()
            .find(|declaration| declaration.declaration == import.instance.declaration)
        else {
            return Ok(false);
        };
        if !import.matches_declaration(declaration, catalog, cancel)?
            || (declaration.path_operation.is_some()
                && checked_paths.insert(&declaration.declaration)
                && declaration
                    .validate_path_operation(&caller.external_types)
                    .is_err())
        {
            return Ok(false);
        }
        if let Some(entry) = FoundationNative::for_id(&import.binding)
            && (!entry.declaration_matches(declaration)
                || !entry.schema_matches(&owner.identity, &owner.abi.public_items))
        {
            return Ok(false);
        }
    }
    for operation in caller.operation_witnesses() {
        let OperationWitness::SharedAdapter(adapter) = operation else {
            continue;
        };
        let Some((body, required, signature)) = adapter.template() else {
            return Ok(false);
        };
        let Some(target) = closure
            .iter()
            .find(|owner| adapter.call.instance.module() == &owner.identity)
            .and_then(|owner| {
                owner
                    .functions
                    .iter()
                    .find(|function| function.instance == adapter.call.instance)
            })
        else {
            return Ok(false);
        };
        if target.semantic.generic.as_ref() != Some(&body)
            || target.semantic.protocol_adapter.as_ref() != Some(&required)
            || target.semantic.params.len() != signature.params.len()
            || signature
                .params
                .iter()
                .enumerate()
                .any(|(index, ty)| target.semantic.params.get(&index) != Some(ty))
            || target.semantic.result.as_ref() != Some(&signature.result)
        {
            return Ok(false);
        }
    }
    for callable in caller.selected_callables() {
        if let CallableImplementation::Native(binding) = &callable.implementation
            && !closure
                .iter()
                .flat_map(|owner| &owner.native_targets)
                .any(|target| {
                    target.instance == callable.instance
                        && &target.binding == binding
                        && target.signature == callable.signature
                })
        {
            return Ok(false);
        }
        if callable.implementation == CallableImplementation::Script {
            let Some(target) = closure
                .iter()
                .find(|owner| callable.instance.module() == &owner.identity)
                .and_then(|owner| {
                    owner
                        .functions
                        .iter()
                        .find(|function| function.instance == callable.instance)
                })
            else {
                return Ok(false);
            };
            let marker_valid = match callable.origin {
                NativeCallableOrigin::Implementation => target.semantic.protocol_adapter.is_none(),
                NativeCallableOrigin::ProtocolAdapter => {
                    target.semantic.protocol_adapter.as_ref() == Some(&callable.requirement)
                }
            };
            if !marker_valid
                || target.params.len() != callable.signature.params.len()
                || target.semantic.params.len() != callable.signature.params.len()
                || callable
                    .signature
                    .params
                    .iter()
                    .enumerate()
                    .any(|(index, ty)| target.semantic.params.get(&index) != Some(ty))
                || target.semantic.result.as_ref() != Some(&callable.signature.result)
            {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

fn native_slots_valid(
    module: &MirModule,
    catalog: &ProofCatalog<'_>,
    cancel: &CancellationToken,
) -> Result<bool, TypeTransformError> {
    let base = module
        .abi
        .public_items
        .iter()
        .filter_map(|item| match item {
            PublicItem::InterfaceTable(table) if table.generic_params.is_empty() => {
                Some(InterfaceTableApplication {
                    key: table.key.clone(),
                    arguments: vec![],
                })
            }
            _ => None,
        });
    for instance in base.chain(module.interface_instances.iter().cloned()) {
        cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
        if instance.key.module() != &module.identity {
            continue;
        }
        let Some(template) = module.abi.public_items.iter().find_map(|item| match item {
            PublicItem::InterfaceTable(table) if table.key == instance.key => Some(table),
            _ => None,
        }) else {
            return Ok(false);
        };
        if template.key.is_bridge()
            || instance.arguments.is_empty() && !template.generic_params.is_empty()
        {
            continue;
        }
        let Some(table) = template.instantiate(&instance.arguments, &template.generic_params)
        else {
            return Ok(false);
        };
        for method in &table.methods {
            if !method.signature.generic_params.is_empty() {
                continue;
            }
            let declaration = instance
                .key
                .authored()
                .ok_or(TypeTransformError::InvalidContract)?
                .child(DefinitionKind::Method, &method.signature.name, 0)
                .map_err(|_| TypeTransformError::InvalidContract)?;
            let signature = Signature {
                params: method
                    .signature
                    .params
                    .iter()
                    .map(|param| catalog.normalize(&param.ty, cancel))
                    .collect::<Result<_, _>>()?,
                result: catalog.normalize(&method.signature.return_type, cancel)?,
            };
            let mut assumptions = table.bounds.clone();
            assumptions.extend(method.signature.bounds.clone());
            let (target_instance, binding) = match &method.implementation {
                CallableImplementation::Native(binding) => (
                    ConcreteFunctionIdentity {
                        generated: None,
                        declaration,
                        arguments: instance.arguments.clone(),
                    },
                    binding.clone(),
                ),
                _ => continue,
            };
            let mut found = false;
            for target in &module.native_targets {
                if target.instance.declaration != target_instance.declaration
                    || target.binding != binding
                {
                    continue;
                }
                let Some(body) = &target.generic else {
                    found |= target.instance == target_instance && target.signature == signature;
                    continue;
                };
                if body.parameters.len() != target_instance.arguments.len()
                    || target.instance.arguments
                        != body
                            .parameters
                            .iter()
                            .map(GenericParam::as_type)
                            .collect::<Vec<_>>()
                {
                    continue;
                }
                let mut substitution = TypeSubstitution::default();
                for (parameter, argument) in body.parameters.iter().zip(&target_instance.arguments)
                {
                    substitution.bind(&parameter.owner, parameter.position, argument);
                }
                let actual = Signature {
                    params: target
                        .signature
                        .params
                        .iter()
                        .map(|ty| catalog.normalize(&substitution.apply(ty, cancel)?, cancel))
                        .collect::<Result<_, _>>()?,
                    result: catalog.normalize(
                        &substitution.apply(&target.signature.result, cancel)?,
                        cancel,
                    )?,
                };
                if actual != signature {
                    continue;
                }
                let mut valid = true;
                for bound in substitution.apply_bounds(&body.bounds, cancel)? {
                    valid &= catalog.constraints_hold(
                        &bound.ty,
                        &bound.constraints,
                        &assumptions,
                        cancel,
                    )?;
                }
                found |= valid;
            }
            if !found {
                return Ok(false);
            }
        }
    }
    Ok(true)
}
