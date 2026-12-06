//! Shape checks on provider headers, before any executable policy is available.

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_exec::{declarations::native::NativeStorageLayout, decode_limits::MAX_NESTED_RECORDS};
use kagari_types::{
    callable::CallableKind,
    declaration::{FnDecl, FnSignatureCore, ImplDecl, TraitDef, TypeDef, TypeKind},
    language::{
        binding::future_declaration,
        constructors::NativeTypeConstructor,
        schema::{CoreEnum, future_shape_valid},
    },
    ownership::trait_impl_orphan_error,
    scalar::BuiltinType,
    ty::{
        Ty, TyKind,
        validation::{
            self, Parameters, bounds_valid, bounds_valid_in, constraints_valid,
            native_bounds_valid, parameters,
        },
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    iter,
};

pub(super) fn type_valid(id: &DefinitionId, ty: &TypeDef, cancel: &CancellationToken) -> bool {
    let reserved = NativeTypeConstructor::reserved_name(id.module(), &ty.name);
    let shape = match ty.kind {
        TypeKind::Struct => ty.variants.is_empty(),
        TypeKind::Enum => ty.fields.is_empty(),
        TypeKind::Native(tag) => reserved == Some(tag) && tag.shape_valid(ty.shape()),
        TypeKind::NativeStorage => {
            reserved.is_none()
                && ty.variants.is_empty()
                && NativeStorageLayout::from_definition(id)
                    .valid_parameters(ty.generic_params.len())
        }
        TypeKind::Host => {
            reserved.is_none()
                && ty.variants.is_empty()
                && ty.generic_params.is_empty()
                && ty.fields.len() <= MAX_NESTED_RECORDS
        }
    };
    let origin = if ty.kind == TypeKind::Enum && id == &CoreEnum::Result.declaration() {
        CoreEnum::Result.shape_valid(id, ty.shape())
    } else {
        ty.variants.iter().all(|variant| !variant.reports_failure)
    };
    !ty.name.is_empty()
        && shape
        && origin
        && (id != &future_declaration() || future_shape_valid(id, ty.shape()))
        && ty
            .variants
            .iter()
            .all(|variant| variant.shape.valid_for(variant.payload.len()))
        && unique_names(
            ty.fields
                .iter()
                .map(|field| field.name.as_str())
                .chain(ty.variants.iter().map(|variant| variant.name.as_str())),
            cancel,
        )
        && parameters(&ty.generic_params, id, &Parameters::new()).is_some_and(|params| {
            bounds_valid(&ty.bounds, &params, cancel)
                && ty
                    .fields
                    .iter()
                    .map(|field| &field.ty)
                    .chain(ty.variants.iter().flat_map(|variant| &variant.payload))
                    .all(|ty| validation::type_valid(ty, &params, None, cancel))
        })
}

pub(super) fn trait_valid(id: &DefinitionId, tr: &TraitDef, cancel: &CancellationToken) -> bool {
    let mut members = BTreeSet::new();
    !tr.name.is_empty()
        && tr
            .conversion_adapter
            .as_ref()
            .is_none_or(|adapter| adapter.valid_in(id, tr))
        && tr.associated_consts.iter().all(|member| {
            members.insert(&member.declaration)
                && is_member(&member.declaration, id, DefinitionKind::Const)
                && matches!(
                    (member.ty).kind(),
                    TyKind::Builtin(
                        BuiltinType::Unit
                            | BuiltinType::Bool
                            | BuiltinType::I32
                            | BuiltinType::F32
                            | BuiltinType::Char
                    )
                )
        })
        && parameters(&tr.generic_params, id, &Parameters::new()).is_some_and(|params| {
            bounds_valid(&tr.bounds, &params, cancel)
                && tr.supertraits.iter().all(|parent| {
                    validation::type_valid(
                        &Ty::interface(parent.clone()),
                        &params,
                        Some(id),
                        cancel,
                    )
                })
                && tr.associated_types.iter().all(|member| {
                    members.insert(&member.declaration)
                        && is_member(&member.declaration, id, DefinitionKind::AssociatedType)
                        && parameters(&member.generic_params, &member.declaration, &params)
                            .is_some_and(|params| {
                                bounds_valid_in(&member.parameter_bounds, &params, Some(id), cancel)
                                    && constraints_valid(&member.bounds, &params, Some(id), cancel)
                            })
                })
                && unique_names(
                    tr.methods
                        .iter()
                        .map(|method| method.signature.name.as_str()),
                    cancel,
                )
                && tr.methods.iter().all(|method| {
                    id.child(DefinitionKind::Method, &method.signature.name, 0)
                        .is_ok_and(|method_id| {
                            parameters(&method.signature.generic_params, &method_id, &params)
                                .is_some_and(|params| {
                                    signature_valid(&method.signature, &params, Some(id), cancel)
                                })
                        })
                })
        })
}

pub(super) fn implementation_valid(
    root: &DefinitionId,
    id: &DefinitionId,
    implementation: &ImplDecl,
    cancel: &CancellationToken,
) -> bool {
    id.parent() == Some(root)
        && id.kind() == Some(DefinitionKind::Impl)
        && parameters(&implementation.generic_params, id, &Parameters::new()).is_some_and(
            |params| {
                native_bounds_valid(
                    &implementation.bounds,
                    &implementation.generic_params,
                    cancel,
                ) && validation::type_valid(&implementation.for_type, &params, None, cancel)
                    && implementation.trait_type.as_ref().is_none_or(|interface| {
                        validation::type_valid(
                            &Ty::interface(interface.clone()),
                            &params,
                            None,
                            cancel,
                        ) && trait_impl_orphan_error(
                            root.module(),
                            &interface.declaration,
                            &implementation.for_type,
                            &interface.arguments,
                        )
                        .is_none()
                    })
                    && unique_names(
                        implementation
                            .methods
                            .iter()
                            .map(|method| method.signature.name.as_str()),
                        cancel,
                    )
                    && implementation.methods.iter().all(|method| {
                        method.kind != CallableKind::Required
                            && id
                                .child(DefinitionKind::Method, &method.signature.name, 0)
                                .is_ok_and(|method_id| {
                                    parameters(
                                        &method.signature.generic_params,
                                        &method_id,
                                        &params,
                                    )
                                    .is_some_and(|params| {
                                        signature_valid(&method.signature, &params, None, cancel)
                                    }) || standalone_signature_valid(
                                        &method_id,
                                        &method.signature,
                                        None,
                                        cancel,
                                    )
                                })
                    })
            },
        )
}

pub(super) fn native_valid(
    root: &DefinitionId,
    id: &DefinitionId,
    function: &FnDecl,
    cancel: &CancellationToken,
) -> bool {
    let Some(parent) = id.parent() else {
        return false;
    };
    if id.module() != root.module()
        || id.name() != Some(function.signature.name.as_str())
        || function.signature.name.is_empty()
        || function.kind != CallableKind::Native
        || !(id.kind() == Some(DefinitionKind::Function) && parent == root
            || id.kind() == Some(DefinitionKind::Method)
                && parent.parent() == Some(root)
                && matches!(
                    parent.kind(),
                    Some(DefinitionKind::Trait | DefinitionKind::Impl)
                ))
        || id.occurrence() != Some(0)
    {
        return false;
    }
    let self_owner = (parent.kind() == Some(DefinitionKind::Trait)).then_some(parent);
    standalone_signature_valid(id, &function.signature, self_owner, cancel)
}

fn standalone_signature_valid(
    id: &DefinitionId,
    signature: &FnSignatureCore,
    self_owner: Option<&DefinitionId>,
    cancel: &CancellationToken,
) -> bool {
    let mut owners = BTreeMap::new();
    let mut params = Parameters::new();
    for parameter in &signature.generic_params {
        let Some(owner) = parameter.owner.authored() else {
            return false;
        };
        let next = owners.entry(owner).or_insert(0);
        if cancel.check().is_err() || !owner.contains(id) || *next != parameter.position {
            return false;
        }
        *next += 1;
        params.insert((owner.clone(), parameter.position));
    }
    signature_valid(signature, &params, self_owner, cancel)
}

fn signature_valid(
    signature: &FnSignatureCore,
    params: &Parameters,
    self_owner: Option<&DefinitionId>,
    cancel: &CancellationToken,
) -> bool {
    unique_names(
        signature
            .params
            .iter()
            .map(|parameter| parameter.name.as_str()),
        cancel,
    ) && bounds_valid_in(&signature.bounds, params, self_owner, cancel)
        && signature
            .params
            .iter()
            .map(|parameter| &parameter.ty)
            .chain(iter::once(&signature.return_type))
            .all(|ty| {
                ty.within_wire_limits() && validation::type_valid(ty, params, self_owner, cancel)
            })
}

fn is_member(id: &DefinitionId, owner: &DefinitionId, kind: DefinitionKind) -> bool {
    id.parent() == Some(owner)
        && id.kind() == Some(kind)
        && id.occurrence() == Some(0)
        && id.name().is_some_and(|name| !name.is_empty())
}

fn unique_names<'a>(names: impl IntoIterator<Item = &'a str>, cancel: &CancellationToken) -> bool {
    let mut seen = BTreeSet::new();
    names
        .into_iter()
        .all(|name| cancel.check().is_ok() && !name.is_empty() && seen.insert(name))
}
