//! Validate serialized semantic types independently of display strings.

use crate::exec_types::bridges::InterfaceTableKey;
use crate::exec_types::{identity::last_segment, inherent::InherentMethods};
use kagari_types::{
    ownership::owns_inherent_methods,
    scalar::BuiltinType,
    ty::{
        GenericParam, NominalTy, Ty, TyKind,
        substitution::{TypeSubstitution, substitute_impl_outputs},
        validation::{Parameters, bounds_valid, parameters, type_valid},
    },
    visibility::Visibility,
};
pub mod private_types;
use crate::declarations::verify::{
    function_valid, scalar_const_valid, trait_valid, type_definition_valid,
};
use crate::{
    exec_types::{InterfaceTable, PublicItem, TraitContract},
    layout::LayoutValidationError,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};

use crate::declarations::{
    FnDecl, TraitDef, TypeDefKind, callable::CallableImplementation, native::method_context_valid,
    ownership::ReceiverOwners,
};
use std::{
    collections::{HashMap, HashSet},
    iter,
};

/// Borrowed lookup results for this exact, checked public ABI.
#[derive(Debug, Default)]
pub struct Methods<'a> {
    pub inherent: InherentMethods<'a>,
    pub tables: HashMap<&'a InterfaceTableKey, &'a InterfaceTable>,
}

pub fn validate<'a>(
    items: &'a [PublicItem],
    module: &ModuleIdentity,
    cancel: &CancellationToken,
) -> Result<Methods<'a>, LayoutValidationError> {
    let mut inherent = InherentMethods::new();
    let invalid = || LayoutValidationError::Invalid;
    let root = DefinitionId::root((module).clone())
        .ok()
        .ok_or_else(invalid)?;
    let mut aggregate_names = HashSet::new();
    let mut traits = HashMap::new();
    let mut interface_identities = HashSet::new();
    let mut tables = HashMap::new();
    let receivers = ReceiverOwners::from_types(items.iter().filter_map(|item| match item {
        PublicItem::Type(ty) => Some((module, ty)),
        _ => None,
    }))
    .map_err(|_| invalid())?;
    for item in items {
        cancel
            .check()
            .map_err(|_| LayoutValidationError::Cancelled)?;
        let valid = match item {
            PublicItem::Function(function) => (root)
                .child(DefinitionKind::Function, &function.signature.name, 0)
                .ok()
                .is_some_and(|id| function_valid(function, &id, &Parameters::new(), None, cancel)),
            PublicItem::Static(value) => {
                value.supplier == *module
                    && value.visibility == Visibility::Public
                    && value.valid(cancel)
            }
            PublicItem::Const(value) => {
                type_valid(&value.ty, &Parameters::new(), None, cancel)
                    && if value.ty == Ty::builtin(BuiltinType::Char)
                        || value.value.starts_with("const-v1:char:")
                    {
                        scalar_const_valid(&value.ty, &value.value)
                    } else {
                        true
                    }
            }
            PublicItem::Type(ty) => {
                let kind = ty.kind.definition_kind();
                let Some(owner) = (root).child(kind, &ty.name, 0).ok() else {
                    return Err(invalid());
                };
                aggregate_names.insert(&ty.name)
                    // Interface fields are frontend facts until native field adapters exist.
                    && (!matches!(ty.kind, TypeDefKind::NativeStorage(_)) || ty.fields.is_empty())
                    && type_definition_valid(ty, &owner, cancel)
            }
            PublicItem::Trait(ty) => {
                traits.insert(ty.name.as_str(), ty).is_none()
                    && (root)
                        .child(DefinitionKind::Trait, &ty.name, 0)
                        .ok()
                        .is_some_and(|id| trait_valid(ty, &id, cancel))
            }
            PublicItem::InherentTable(table) => {
                let owner = &table.declaration;
                let params = (interface_identities.insert(owner) && {
                    let view = &owner;
                    view.module() == module
                        && view.depth() == 1
                        && last_segment(view).is_some_and(|part| {
                            part.kind == DefinitionKind::Impl && part.name.is_empty()
                        })
                })
                .then(|| parameters(&table.generic_params, owner, &Parameters::new()))
                .flatten();
                params.is_some_and(|params| {
                    !table.methods.is_empty()
                        && owns_inherent_methods(module, receivers.owner(&table.for_type))
                        && bounds_valid(&table.bounds, &params, cancel)
                        && type_valid(&table.for_type, &params, None, cancel)
                        && table.methods.iter().all(|method| {
                            inherent
                                .insert(
                                    (owner, &method.signature.name),
                                    (&table.generic_params, method),
                                )
                                .is_none()
                                && method.signature.params.first().is_none_or(|receiver| {
                                    receiver.name != "self" || receiver.ty == table.for_type
                                })
                                && (owner)
                                    .child(DefinitionKind::Method, &method.signature.name, 0)
                                    .ok()
                                    .is_some_and(|id| {
                                        function_valid(method, &id, &params, None, cancel)
                                            && method_context_valid(
                                                method,
                                                &table.for_type,
                                                None,
                                                &table.generic_params,
                                                !table.bounds.is_empty(),
                                            )
                                    })
                        })
                })
            }
            PublicItem::InterfaceTable(table) => {
                table.key.module() == module
                    && match &table.key {
                        InterfaceTableKey::Authored(owner) => {
                            interface_identities.insert(owner)
                                && interface_placement_valid(owner)
                                && authored_interface_valid(table, owner, cancel)
                        }
                        InterfaceTableKey::Intrinsic(key) => {
                            closed_bridge_valid(table, &key.receiver, &key.interface, cancel)
                        }
                    }
                    && tables.insert(&table.key, table.as_ref()).is_none()
            }
        };
        if !valid {
            cancel
                .check()
                .map_err(|_| LayoutValidationError::Cancelled)?;
            return Err(invalid());
        }
    }
    for item in items {
        cancel
            .check()
            .map_err(|_| LayoutValidationError::Cancelled)?;
        let PublicItem::InterfaceTable(table) = item else {
            continue;
        };
        let TyKind::Trait(instance) = table.trait_type.kind() else {
            return Err(invalid());
        };
        let declaration = &instance.declaration;
        if declaration.module() != module {
            continue;
        }
        if declaration.depth() != 1
            || !last_segment(declaration)
                .is_some_and(|part| part.kind == DefinitionKind::Trait && part.occurrence == 0)
        {
            return Err(invalid());
        }
        let Some(trait_name) = last_segment(declaration).map(|part| part.name) else {
            return Err(invalid());
        };
        let Some(interface) = traits.get(trait_name) else {
            // Private traits are absent from the public ABI table.
            continue;
        };
        if !interface_contract_matches(table, interface, cancel) {
            cancel
                .check()
                .map_err(|_| LayoutValidationError::Cancelled)?;
            return Err(invalid());
        }
    }
    Ok(Methods { inherent, tables })
}

fn interface_placement_valid(owner: &DefinitionId) -> bool {
    owner.depth() == 1
        && last_segment(owner)
            .is_some_and(|part| part.kind == DefinitionKind::Impl && part.name.is_empty())
}

fn closed_bridge_valid(
    table: &InterfaceTable,
    receiver: &Ty,
    interface: &NominalTy,
    cancel: &CancellationToken,
) -> bool {
    let params = Parameters::new();
    table.generic_params.is_empty()
        && table.bounds.is_empty()
        && table.method_origins.is_empty()
        && table.associated_consts.is_empty()
        && receiver.is_concrete()
        && table.trait_type.is_concrete()
        && type_valid(receiver, &params, None, cancel)
        && type_valid(&table.trait_type, &params, None, cancel)
        // A bounded operand in each comparison bounds the structural work.
        && table.for_type == *receiver
        && matches!(table.trait_type.kind(), TyKind::Trait(actual) if actual == interface)
        && table.methods.iter().all(|method| {
            method.implementation == CallableImplementation::Script
                && method.signature.generic_params.is_empty()
                && interface
                    .declaration
                    .child(DefinitionKind::Method, &method.signature.name, 0)
                    .ok()
                    .is_some_and(|id| function_valid(method, &id, &params, None, cancel))
        })
}

fn authored_interface_valid(
    table: &InterfaceTable,
    owner: &DefinitionId,
    cancel: &CancellationToken,
) -> bool {
    let Some(params) = parameters(&table.generic_params, owner, &Parameters::new()) else {
        return false;
    };
    let mut consts = HashSet::new();
    let mut methods = HashSet::new();
    table.associated_consts.iter().all(|member| {
        !member.name.is_empty()
            && consts.insert(&member.name)
            && scalar_const_valid(&member.ty, &member.value)
    }) && table.method_origins.len() <= table.methods.len()
        && bounds_valid(&table.bounds, &params, cancel)
        && matches!((table.trait_type).kind(), TyKind::Trait(_))
        && type_valid(&table.trait_type, &params, None, cancel)
        && type_valid(&table.for_type, &params, None, cancel)
        && table.methods.iter().all(|method| {
            methods.insert(&method.signature.name)
                && method_context_valid(
                    method,
                    &table.for_type,
                    Some(&table.trait_type),
                    &table.generic_params,
                    !table.bounds.is_empty(),
                )
                && owner
                    .child(DefinitionKind::Method, &method.signature.name, 0)
                    .ok()
                    .is_some_and(|id| function_valid(method, &id, &params, None, cancel))
        })
}

pub fn validate_trait_contracts(
    contracts: &[TraitContract],
    items: &[PublicItem],
    module: &ModuleIdentity,
    cancel: &CancellationToken,
) -> Result<(), LayoutValidationError> {
    let mut traits = HashMap::new();
    for contract in contracts {
        cancel
            .check()
            .map_err(|_| LayoutValidationError::Cancelled)?;
        let id = &contract.declaration;
        if (id).module() != module
            || traits
                .insert(contract.abi.name.as_str(), Some(contract))
                .is_some()
            || !trait_valid(&contract.abi, id, cancel)
        {
            return Err(LayoutValidationError::Invalid);
        }
    }
    for item in items {
        if let PublicItem::Trait(public) = item
            && traits.insert(public.name.as_str(), None).is_some()
        {
            return Err(LayoutValidationError::Invalid);
        }
    }
    for item in items {
        cancel
            .check()
            .map_err(|_| LayoutValidationError::Cancelled)?;
        let PublicItem::InterfaceTable(table) = item else {
            continue;
        };
        let TyKind::Trait(instance) = table.trait_type.kind() else {
            return Err(LayoutValidationError::Invalid);
        };
        let declaration = &instance.declaration;
        if declaration.module() != module {
            continue;
        }
        let Some(contract) = declaration.name().and_then(|name| traits.get(name)) else {
            return Err(LayoutValidationError::Invalid);
        };
        let Some(contract) = contract else {
            // The public ABI already checked this table.
            continue;
        };
        if contract.declaration != *declaration {
            return Err(LayoutValidationError::Invalid);
        }
        if !interface_contract_matches(table, &contract.abi, cancel) {
            cancel
                .check()
                .map_err(|_| LayoutValidationError::Cancelled)?;
            return Err(LayoutValidationError::Invalid);
        }
    }
    Ok(())
}

pub fn interface_contract_matches(
    table: &InterfaceTable,
    interface: &TraitDef,
    cancel: &CancellationToken,
) -> bool {
    let TyKind::Trait(instance) = table.trait_type.kind() else {
        return false;
    };
    interface_constants_match(table, interface)
        && instance.arguments.len() == interface.generic_params.len()
        && instance.associated_types.len()
            == interface
                .associated_types
                .iter()
                .filter(|member| member.generic_params.is_empty())
                .count()
        && interface
            .associated_types
            .iter()
            .filter(|member| member.generic_params.is_empty())
            .all(|member| instance.associated_types.contains_key(&member.declaration))
        && methods_match(table, interface, instance, cancel)
}

pub fn interface_constants_match(table: &InterfaceTable, interface: &TraitDef) -> bool {
    {
        let mut names = HashSet::new();
        table.associated_consts.iter().all(|member| {
            names.insert(&member.name)
                && interface.associated_consts.iter().any(|declared| {
                    last_segment(&declared.declaration).is_some_and(|part| part.name == member.name)
                        && declared.ty == member.ty
                        && scalar_const_valid(&member.ty, &member.value)
                })
        }) && interface.associated_consts.iter().all(|member| {
            member.default_value.is_some()
                || table.associated_consts.iter().any(|actual| {
                    last_segment(&member.declaration).is_some_and(|part| part.name == actual.name)
                })
        })
    }
}

fn methods_match(
    table: &InterfaceTable,
    interface: &TraitDef,
    instance: &NominalTy,
    cancel: &CancellationToken,
) -> bool {
    if table.methods.len() != interface.methods.len() {
        return false;
    }
    let mut methods = HashMap::new();
    for declared in &interface.methods {
        if cancel.check().is_err()
            || methods
                .insert(declared.signature.name.as_str(), (declared, None))
                .is_some()
        {
            return false;
        }
    }
    // Equal lengths and one match per name also prove completeness.
    for method in &table.methods {
        let Some((declared, actual)) = methods.get_mut(method.signature.name.as_str()) else {
            return false;
        };
        if cancel.check().is_err()
            || actual.replace(method).is_some()
            || !same_method_contract(declared, method, instance, table, cancel)
        {
            return false;
        }
    }
    table.method_origins.iter().all(|origin| {
        let Some(name) = last_segment(&origin.placement) else {
            return false;
        };
        // The parent and occurrence are fixed. Consuming the match rejects duplicate origins.
        let Some((declared, Some(actual))) = methods.remove(name.name) else {
            return false;
        };
        cancel.check().is_ok()
            && name.kind == DefinitionKind::Method
            && name.occurrence == 0
            && table
                .key
                .authored()
                .is_some_and(|id| origin.placement.parent() == Some(id))
            && instance
                .declaration
                .child(DefinitionKind::Method, name.name, 0)
                .ok()
                .as_ref()
                == Some(&origin.authored)
            && declared.implementation == CallableImplementation::Script
            && actual.implementation == declared.implementation
    })
}

fn same_method_contract(
    declared: &FnDecl,
    implemented: &FnDecl,
    instance: &NominalTy,
    table: &InterfaceTable,
    cancel: &CancellationToken,
) -> bool {
    if matches!(implemented.implementation, CallableImplementation::Required)
        || declared.signature.generic_params.len() != implemented.signature.generic_params.len()
        || declared.signature.params.len() != implemented.signature.params.len()
    {
        return false;
    }
    let actual_parameters = implemented
        .signature
        .generic_params
        .iter()
        .map(GenericParam::as_type)
        .collect::<Vec<_>>();
    let mut parameters = TypeSubstitution::for_owner(&instance.declaration, &instance.arguments);
    for (expected, actual) in declared
        .signature
        .generic_params
        .iter()
        .zip(&actual_parameters)
    {
        parameters.bind(&expected.owner, expected.position, actual);
    }
    parameters.bind_receiver(&instance.declaration, &table.for_type);
    let actual = |ty: &Ty| substitute_impl_outputs(ty, instance, &table.for_type, cancel);
    let expected = |ty: &Ty| actual(&parameters.apply(ty, cancel)?);
    let signatures = iter::once(expected(&declared.signature.return_type))
        .chain(iter::once(actual(&implemented.signature.return_type)))
        .chain(declared.signature.params.iter().map(|p| expected(&p.ty)))
        .chain(implemented.signature.params.iter().map(|p| actual(&p.ty)))
        .collect::<Result<Vec<_>, _>>();
    let Ok(signatures) = signatures else {
        return false;
    };
    // Open projections carry no runtime authority. Physical slot checks
    // compare the closed signature of each selected body independently.
    let equivalent = |left: &Ty, right: &Ty| {
        left == right || left.contains_projection() || right.contains_projection()
    };
    cancel.check().is_ok()
        && equivalent(&signatures[0], &signatures[1])
        && declared
            .signature
            .params
            .iter()
            .zip(&implemented.signature.params)
            .enumerate()
            .all(|(index, (left, right))| {
                cancel.check().is_ok()
                    && left.mutable == right.mutable
                    && equivalent(
                        &signatures[2 + index],
                        &signatures[2 + declared.signature.params.len() + index],
                    )
            })
}

#[cfg(test)]
mod tests;
