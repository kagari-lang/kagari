//! Link provider-qualified imports against carried declarations and witnesses.
use crate::{
    function::MirModule,
    instruction::{CallTarget, Instruction},
};
use kagari_base::{cancellation::CancellationToken, identity::DefinitionKind};
use kagari_exec::{
    abi::representation::ValueType,
    builtin_bridges::RuntimePrimitive,
    declarations::callable::CallableImplementation,
    exec_types::{ConcreteFunctionIdentity, InterfaceTableApplication, PublicItem},
    native_import::{callables::NativeCallableOrigin, foundation::FoundationNative},
    operations::BinaryOp,
};
use kagari_types::{
    language::Protocol,
    ty::{TyKind, matching::matches_except_projections, substitution::TypeTransformError},
};

pub(super) fn validate(
    caller: &MirModule,
    closure: &[&MirModule],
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
                let count = if protocol == Protocol::PartialEq {
                    2
                } else {
                    1
                };
                if facts.len() != count || facts.iter().any(|fact| fact != &facts[0]) {
                    return Ok(false);
                }
                match facts[0] {
                    (
                        ValueType::Unit
                        | ValueType::Bool
                        | ValueType::I32
                        | ValueType::I64
                        | ValueType::U64
                        | ValueType::Str
                        | ValueType::Char,
                        _,
                    ) => {}
                    (ValueType::F32 | ValueType::F64, _) if protocol == Protocol::PartialEq => {}
                    (ValueType::HeapObject, Some(ty))
                        if ty.is_concrete()
                            && matches!(ty.kind(), TyKind::Tuple(_) | TyKind::Enum(_)) => {}
                    _ => return Ok(false),
                }
            }
        }
    }
    if !native_slots_valid(caller, cancel)? {
        return Ok(false);
    }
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
        if !import.matches_application(declaration, cancel)? {
            return Ok(false);
        }
        if let Some(entry) = FoundationNative::for_id(&import.binding)
            && !entry.declaration_matches(declaration)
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
            let Some(target) = module
                .native_targets
                .iter()
                .find(|target| target.instance == target_instance && target.binding == binding)
            else {
                return Ok(false);
            };
            if target.signature.params.len() != method.signature.params.len()
                || !matches_except_projections(
                    &method.signature.return_type,
                    &target.signature.result,
                    cancel,
                )?
            {
                return Ok(false);
            }
            for (declared, actual) in method.signature.params.iter().zip(&target.signature.params) {
                if !matches_except_projections(&declared.ty, actual, cancel)? {
                    return Ok(false);
                }
            }
        }
    }
    Ok(true)
}
