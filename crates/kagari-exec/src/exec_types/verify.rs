//! Validate serialized semantic types independently of display strings.

use crate::exec_types::bridges::InterfaceTableKey;
use crate::exec_types::identity::last_segment;
use kagari_types::{
    ownership::owns_inherent_methods,
    scalar::BuiltinType,
    ty::{
        GenericParam, NominalTy, Ty, TyKind,
        matching::{ImplementationPattern, projection_output},
        substitution::{
            TypeSubstitution, TypeTransformError, normalize_projections, substitute_impl_outputs,
        },
        validation::{Parameters, bounds_valid, parameters, type_valid},
    },
    visibility::Visibility,
};
pub mod private_types;
use crate::declarations::verify::{
    function_valid, scalar_const_valid, trait_reference_valid, trait_valid, type_definition_valid,
};
use crate::{
    exec_types::{InterfaceTable, PublicItem, TraitContract},
    layout::LayoutValidationError,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};

use crate::{
    declarations::{
        FnDecl, TraitDef, TypeDefKind, callable::CallableImplementation,
        native::method_context_valid, ownership::ReceiverOwners,
    },
    decode_limits,
};
use std::{
    collections::{BTreeMap, HashSet},
    iter,
};

pub fn validate(
    items: &[PublicItem],
    module: &ModuleIdentity,
    cancel: &CancellationToken,
) -> Result<(), LayoutValidationError> {
    let invalid = || LayoutValidationError::Invalid;
    let root = DefinitionId::root((module).clone())
        .ok()
        .ok_or_else(invalid)?;
    let mut aggregate_names = HashSet::new();
    let mut trait_names = HashSet::new();
    let mut interface_identities = HashSet::new();
    let mut bridge_keys = HashSet::new();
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
                trait_names.insert(&ty.name)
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
                    let mut names = HashSet::new();
                    !table.methods.is_empty()
                        && owns_inherent_methods(module, receivers.owner(&table.for_type))
                        && bounds_valid(&table.bounds, &params, cancel)
                        && type_valid(&table.for_type, &params, None, cancel)
                        && table.methods.iter().all(|method| {
                            names.insert(&method.signature.name)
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
                                && bridge_keys.insert(&table.key)
                        }
                    }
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
        let Some(PublicItem::Trait(interface)) = items
            .iter()
            .find(|item| matches!(item, PublicItem::Trait(ty) if ty.name == trait_name))
        else {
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
    Ok(())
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
        && table.associated_type_families.is_empty()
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
        && families_valid(table, &params, cancel)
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

/// Validate exact foreign source requirements without granting native trait authority.
pub fn validate_trait_references(
    references: &[TraitContract],
    module: &ModuleIdentity,
    cancel: &CancellationToken,
) -> Result<(), LayoutValidationError> {
    if references.len() > decode_limits::MAX_NESTED_RECORDS {
        return Err(LayoutValidationError::Invalid);
    }
    let mut identities = HashSet::new();
    for reference in references {
        cancel
            .check()
            .map_err(|_| LayoutValidationError::Cancelled)?;
        if !identities.insert(reference.declaration.clone())
            || !trait_reference_valid(&reference.abi, &reference.declaration, module, cancel)
        {
            return Err(LayoutValidationError::Invalid);
        }
    }
    Ok(())
}

/// Compare requirements with actual reachable defining modules, including private traits.
pub fn trait_references_match<'a>(
    references: &[TraitContract],
    lookup: impl Fn(DefinitionId) -> Option<&'a TraitDef>,
    cancel: &CancellationToken,
) -> Result<bool, LayoutValidationError> {
    for reference in references {
        cancel
            .check()
            .map_err(|_| LayoutValidationError::Cancelled)?;
        if lookup(reference.declaration.clone()) != Some(&reference.abi) {
            return Ok(false);
        }
    }
    Ok(true)
}

pub fn validate_trait_contracts(
    contracts: &[TraitContract],
    items: &[PublicItem],
    module: &ModuleIdentity,
    cancel: &CancellationToken,
) -> Result<(), LayoutValidationError> {
    let mut names = HashSet::new();
    for contract in contracts {
        cancel
            .check()
            .map_err(|_| LayoutValidationError::Cancelled)?;
        let id = &contract.declaration;
        if (id).module() != module
            || !names.insert(&contract.abi.name)
            || !trait_valid(&contract.abi, id, cancel)
        {
            return Err(LayoutValidationError::Invalid);
        }
    }
    if items
        .iter()
        .any(|item| matches!(item, PublicItem::Trait(public) if names.contains(&public.name)))
    {
        return Err(LayoutValidationError::Invalid);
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
        if declaration.module() != module
            || items.iter().any(|item| {
                matches!(item, PublicItem::Trait(public) if last_segment(declaration).is_some_and(|part| part.name == public.name))
            })
        {
            continue;
        }
        let Some(contract) = contracts
            .iter()
            .find(|contract| contract.declaration == instance.declaration)
        else {
            return Err(LayoutValidationError::Invalid);
        };
        if !interface_contract_matches(table, &contract.abi, cancel) {
            cancel
                .check()
                .map_err(|_| LayoutValidationError::Cancelled)?;
            return Err(LayoutValidationError::Invalid);
        }
    }
    Ok(())
}

/// Engine defaults are declared once on their canonical protocol. They need no
/// per-implementation ABI entry, especially when their bounds do not hold here.
fn required_methods_present(table: &InterfaceTable, interface: &TraitDef) -> bool {
    interface.methods.iter().all(|method| {
        table
            .methods
            .iter()
            .any(|actual| actual.signature.name == method.signature.name)
    })
}

pub fn interface_contract_matches(
    table: &InterfaceTable,
    interface: &TraitDef,
    cancel: &CancellationToken,
) -> bool {
    let TyKind::Trait(instance) = table.trait_type.kind() else {
        return false;
    };
    let mut matched = HashSet::new();
    interface_constants_match(table, interface)
        && instance.arguments.len() == interface.generic_params.len()
        && interface_families_match(table, interface, cancel)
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
        && required_methods_present(table, interface)
        && method_origins_valid(table, interface)
        && table.methods.iter().all(|method| {
            cancel.check().is_ok()
                && interface.methods.iter().any(|declared| {
                    declared.signature.name == method.signature.name
                        && same_method_contract(declared, method, instance, table, cancel)
                        && matched.insert(&declared.signature.name)
                })
        })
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

fn families_valid(table: &InterfaceTable, outer: &Parameters, cancel: &CancellationToken) -> bool {
    let TyKind::Trait(interface) = table.trait_type.kind() else {
        return false;
    };
    let mut seen = HashSet::new();
    table.associated_type_families.iter().all(|family| {
        let name = last_segment(&family.declaration).map_or("", |part| part.name);
        let Some(owner) = table
            .key
            .authored()
            .and_then(|id| id.child(DefinitionKind::AssociatedType, name, 0).ok())
        else {
            return false;
        };
        !name.is_empty()
            && seen.insert(&family.declaration)
            && Some(family.declaration.clone())
                == (interface.declaration)
                    .child(DefinitionKind::AssociatedType, name, 0)
                    .ok()
            && !family.generic_params.is_empty()
            && parameters(&family.generic_params, &owner, outer).is_some_and(|params| {
                bounds_valid(&family.bounds, &params, cancel)
                    && type_valid(&family.value, &params, None, cancel)
            })
    })
}

pub fn interface_families_match(
    table: &InterfaceTable,
    interface: &TraitDef,
    cancel: &CancellationToken,
) -> bool {
    let TyKind::Trait(instance) = table.trait_type.kind() else {
        return false;
    };
    let families = interface
        .associated_types
        .iter()
        .filter(|member| !member.generic_params.is_empty())
        .collect::<Vec<_>>();
    if families.len() != table.associated_type_families.len() {
        return false;
    }
    families.into_iter().all(|member| {
        let Some(family) = table
            .associated_type_families
            .iter()
            .find(|family| family.declaration == member.declaration)
        else {
            return false;
        };
        if member.generic_params.len() != family.generic_params.len() {
            return false;
        }
        let actual_parameters = family
            .generic_params
            .iter()
            .map(GenericParam::as_type)
            .collect::<Vec<_>>();
        let mut substitution =
            TypeSubstitution::for_owner(&instance.declaration, &instance.arguments);
        for (expected, actual) in member.generic_params.iter().zip(&actual_parameters) {
            substitution.bind(&expected.owner, expected.position, actual);
        }
        substitution.bind_receiver(&instance.declaration, &table.for_type);
        let Ok(expected) = substitution.apply_bounds(&member.parameter_bounds, cancel) else {
            return false;
        };
        cancel.check().is_ok()
            && family.bounds.iter().all(|bound| {
                expected.iter().any(|required| {
                    bound.ty == required.ty
                        && bound
                            .constraints
                            .iter()
                            .all(|constraint| required.constraints.contains(constraint))
                })
            })
    })
}

fn method_origins_valid(table: &InterfaceTable, interface: &TraitDef) -> bool {
    let TyKind::Trait(instance) = table.trait_type.kind() else {
        return false;
    };
    let mut seen = HashSet::new();
    table.method_origins.iter().all(|origin| {
        let view = &origin.placement;
        let Some(name) = last_segment(view) else {
            return false;
        };
        seen.insert(origin.placement.clone())
            && name.kind == DefinitionKind::Method
            && name.occurrence == 0
            && table
                .key
                .authored()
                .is_some_and(|id| origin.placement.parent() == Some(id))
            && (instance.declaration)
                .child(DefinitionKind::Method, name.name, 0)
                .ok()
                == Some(origin.authored.clone())
            && interface.methods.iter().any(|declared| {
                declared.signature.name == name.name
                    && declared.implementation == CallableImplementation::Script
                    && table.methods.iter().any(|implemented| {
                        implemented.signature.name == name.name
                            && implemented.implementation == declared.implementation
                    })
            })
    })
}

fn same_method_contract(
    declared: &FnDecl,
    implemented: &FnDecl,
    instance: &NominalTy,
    table: &InterfaceTable,
    cancel: &CancellationToken,
) -> bool {
    if declared.signature.generic_params.len() != implemented.signature.generic_params.len()
        || declared.signature.params.len() != implemented.signature.params.len()
    {
        return false;
    }
    let normalize = |ty: &Ty| {
        normalize_projections(
            ty,
            &|interface, receiver, member, arguments| {
                let TyKind::Trait(implemented) = table.trait_type.kind() else {
                    return Err(TypeTransformError::InvalidContract);
                };
                projection_output(
                    ImplementationPattern {
                        parameters: &table.generic_params,
                        receiver: &table.for_type,
                        interface: implemented,
                    },
                    &table.associated_type_families,
                    interface,
                    receiver,
                    member,
                    arguments,
                    cancel,
                )
            },
            cancel,
        )
    };
    method_contract_matches(
        declared,
        implemented,
        instance,
        table,
        &normalize,
        true,
        cancel,
    )
}

pub fn interface_methods_match(
    table: &InterfaceTable,
    interface: &TraitDef,
    normalize: &impl Fn(&Ty) -> Result<Ty, TypeTransformError>,
    cancel: &CancellationToken,
) -> bool {
    let TyKind::Trait(instance) = table.trait_type.kind() else {
        return false;
    };
    // Inside the impl, Self::Item is the table's output even when its destination
    // bound is still generic and the linked catalog cannot select a concrete impl.
    let normalize_method = |ty: &Ty| {
        if !instance.associated_types.is_empty() && ty.contains_projection() {
            normalize(&substitute_impl_outputs(
                ty,
                instance,
                &table.for_type,
                cancel,
            )?)
        } else {
            normalize(ty)
        }
    };
    required_methods_present(table, interface)
        && method_origins_valid(table, interface)
        && table.methods.iter().all(|implemented| {
            interface
                .methods
                .iter()
                .find(|declared| declared.signature.name == implemented.signature.name)
                .is_some_and(|declared| {
                    method_contract_matches(
                        declared,
                        implemented,
                        instance,
                        table,
                        &normalize_method,
                        false,
                        cancel,
                    )
                })
        })
}

fn method_contract_matches(
    declared: &FnDecl,
    implemented: &FnDecl,
    instance: &NominalTy,
    table: &InterfaceTable,
    normalize: &impl Fn(&Ty) -> Result<Ty, TypeTransformError>,
    defer_projection: bool,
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
    let mut receiver = TypeSubstitution::default();
    receiver.bind_receiver(&instance.declaration, &table.for_type);
    let expected = |ty: &Ty| {
        let ty = receiver.apply(ty, cancel)?;
        let ty = parameters.apply(&ty, cancel)?;
        normalize(&ty)
    };
    let actual = |ty: &Ty| normalize(ty);
    let signatures = iter::once(expected(&declared.signature.return_type))
        .chain(iter::once(actual(&implemented.signature.return_type)))
        .chain(declared.signature.params.iter().map(|p| expected(&p.ty)))
        .chain(implemented.signature.params.iter().map(|p| actual(&p.ty)))
        .collect::<Result<Vec<_>, _>>();
    let Ok(signatures) = signatures else {
        return false;
    };
    // Dependency projections are rechecked with the complete linked resolver.
    if defer_projection && signatures.iter().any(Ty::contains_projection) {
        return true;
    }
    cancel.check().is_ok()
        && normalized_bounds(declared, &expected)
            .is_some_and(|declared| Some(declared) == normalized_bounds(implemented, &actual))
        && signatures[0] == signatures[1]
        && declared
            .signature
            .params
            .iter()
            .zip(&implemented.signature.params)
            .enumerate()
            .all(|(index, (left, right))| {
                cancel.check().is_ok()
                    && left.mutable == right.mutable
                    && signatures[2 + index]
                        == signatures[2 + declared.signature.params.len() + index]
            })
}

type NormalizedBounds = BTreeMap<Ty, Vec<NominalTy>>;

fn normalized_bounds(
    function: &FnDecl,
    normalize: &impl Fn(&Ty) -> Result<Ty, TypeTransformError>,
) -> Option<NormalizedBounds> {
    function
        .signature
        .bounds
        .iter()
        .map(|bound| {
            let mut constraints = bound
                .constraints
                .iter()
                .map(|value| {
                    let TyKind::Trait(value) =
                        normalize(&Ty::interface(value.clone())).ok()?.into_kind()
                    else {
                        return None;
                    };
                    Some(value)
                })
                .collect::<Option<Vec<_>>>()?;
            constraints.sort();
            Some((normalize(&bound.ty).ok()?, constraints))
        })
        .collect::<Option<BTreeMap<_, _>>>()
}

#[cfg(test)]
mod tests;
