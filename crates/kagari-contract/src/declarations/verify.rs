//! Bounded declaration shape and binder checks, independent of linked execution.
use crate::{
    declarations::{
        FnDecl, NativeDeclaration, TraitDef, TypeDef, TypeDefKind,
        callable::CallableImplementation, host::function_policy_valid,
    },
    decode_limits::MAX_NESTED_RECORDS,
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_types::{
    callable::receiver_type_valid,
    language::{Protocol, constructors::NativeTypeConstructor, schema::CoreEnum},
    scalar::BuiltinType,
    ty::{
        Ty,
        validation::{
            Parameters, bounds_valid, bounds_valid_in, bounds_with, constraints_valid, parameters,
            type_valid,
        },
    },
};
use std::{
    collections::{BTreeMap, HashSet},
    iter,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeclarationValidationError {
    Invalid,
    Cancelled,
}

fn scalar_const_type(ty: &Ty) -> bool {
    matches!(
        ty,
        Ty::Builtin(
            BuiltinType::Unit
                | BuiltinType::Bool
                | BuiltinType::I32
                | BuiltinType::F32
                | BuiltinType::Char
        )
    )
}

pub fn scalar_const_valid(ty: &Ty, value: &str) -> bool {
    match ty {
        Ty::Builtin(BuiltinType::Unit) => value == "const-v1:unit",
        Ty::Builtin(BuiltinType::Bool) => {
            matches!(value, "const-v1:bool:0" | "const-v1:bool:1")
        }
        Ty::Builtin(BuiltinType::Char) => value
            .strip_prefix("const-v1:char:")
            .and_then(|value| {
                u32::from_str_radix(value, 16).ok().map(|scalar| {
                    format!("{scalar:08x}") == value && char::from_u32(scalar).is_some()
                })
            })
            .unwrap_or(false),
        Ty::Builtin(BuiltinType::I32) => value
            .strip_prefix("const-v1:i32:")
            .and_then(|value| value.parse::<i32>().ok().map(|n| n.to_string() == value))
            .unwrap_or(false),
        Ty::Builtin(BuiltinType::F32) => value
            .strip_prefix("const-v1:f32:")
            .and_then(|value| {
                u32::from_str_radix(value, 16)
                    .ok()
                    .map(|bits| format!("{bits:08x}") == value)
            })
            .unwrap_or(false),
        _ => false,
    }
}

/// Validate declaration binders before any concrete native import can use them.
/// The import separately matches this template and the engine's storage guard.
/// Cross-record membership is checked by the calling admission boundary.
/// Constraints use canonical definition order.
pub fn validate_native_declarations(
    declarations: &[NativeDeclaration],
    module: &ModuleIdentity,
    cancel: &CancellationToken,
) -> Result<(), DeclarationValidationError> {
    let mut identities = HashSet::new();
    for declaration in declarations {
        cancel
            .check()
            .map_err(|_| DeclarationValidationError::Cancelled)?;
        let id = &declaration.declaration;
        let function = &declaration.function;
        if id.module() != module
            || !identities.insert(id)
            || !callable_identity_valid(id)
            || id.name() != Some(function.signature.name.as_str())
            || !matches!(
                &function.implementation,
                CallableImplementation::Native(binding)
                    if callable_identity_valid(binding)
            )
        {
            return Err(DeclarationValidationError::Invalid);
        }
        let mut owners = BTreeMap::<_, Vec<_>>::new();
        let mut params = HashSet::new();
        for parameter in &function.signature.generic_params {
            let Some(owner) = parameter.owner.authored() else {
                return Err(DeclarationValidationError::Invalid);
            };
            if !owner.contains(id) || !params.insert((owner.clone(), parameter.position)) {
                return Err(DeclarationValidationError::Invalid);
            }
            owners.entry(owner).or_default().push(parameter.position);
        }
        if owners
            .values()
            .any(|positions| positions.iter().copied().ne(0..positions.len()))
        {
            return Err(DeclarationValidationError::Invalid);
        }
        let receiver = id.parent();
        let parent_kind = receiver.and_then(DefinitionId::kind);
        let self_owner = receiver.filter(|_| parent_kind == Some(DefinitionKind::Trait));
        let valid =
            |ty: &Ty| ty.within_wire_limits() && type_valid(ty, &params, self_owner, cancel);
        let before = |left: &Ty, right: &Ty| {
            left.canonical_cmp(right, cancel)
                .is_ok_and(|order| order.is_lt())
        };
        if declaration
            .path_operation
            .as_ref()
            .is_some_and(|op| !op.template_valid(declaration))
            || !receiver_access_valid(function, parent_kind)
            || !parameter_names_valid(function)
            || !function_policy_valid(function)
            || !bounds_with(&function.signature.bounds, &valid, &before, cancel)
            || declaration.concrete_result.as_ref().is_some_and(|ty| {
                !matches!(function.signature.return_type, Ty::Trait(_)) || !valid(ty)
            })
            || !function
                .signature
                .params
                .iter()
                .map(|param| &param.ty)
                .chain(iter::once(&function.signature.return_type))
                .all(&valid)
            || declaration.callable_requirements.len() > 4096
        {
            return Err(DeclarationValidationError::Invalid);
        }
        for required in &declaration.callable_requirements {
            if !is_member(
                &required.member,
                &required.interface.declaration,
                DefinitionKind::Method,
            ) || required.arguments.len() > 4096
                || !valid(&required.receiver)
                || !valid(&Ty::Trait(required.interface.clone()))
                || required.arguments.iter().any(|ty| !valid(ty))
            {
                return Err(DeclarationValidationError::Invalid);
            }
        }
    }
    Ok(())
}

/// Check an exact source-trait expectation without granting native adapter authority.
/// The referenced owner is foreign to the registering module; its required and
/// script-default members still obey the ordinary bounded trait declaration rules.
pub fn trait_reference_valid(
    contract: &TraitDef,
    owner: &DefinitionId,
    registering_module: &ModuleIdentity,
    cancel: &CancellationToken,
) -> bool {
    trait_valid(contract, owner, cancel)
        && owner.module() != registering_module
        && Protocol::from_definition(owner).is_none()
        && contract.conversion_adapter.is_none()
        && contract.methods.iter().all(|method| {
            method.host_policy.is_none()
                && matches!(
                    method.implementation,
                    CallableImplementation::Required | CallableImplementation::Script
                )
        })
}

pub fn trait_valid(ty: &TraitDef, owner: &DefinitionId, cancel: &CancellationToken) -> bool {
    if owner.depth() != 1
        || owner.kind() != Some(DefinitionKind::Trait)
        || owner.name() != Some(ty.name.as_str())
        || owner.occurrence() != Some(0)
    {
        return false;
    }
    let mut methods = HashSet::new();
    !ty.name.is_empty()
        && ty
            .conversion_adapter
            .as_ref()
            .is_none_or(|adapter| adapter.valid_in(owner, &ty.semantic()))
        && {
            let mut members = HashSet::new();
            ty.associated_consts.iter().all(|member| {
                members.insert(&member.declaration)
                    && is_member(&member.declaration, owner, DefinitionKind::Const)
                    && scalar_const_type(&member.ty)
                    && member
                        .default_value
                        .as_ref()
                        .is_none_or(|value| scalar_const_valid(&member.ty, value))
            })
        }
        && {
            let mut members = HashSet::new();
            ty.associated_types.iter().all(|member| {
                members.insert(&member.declaration)
                    && is_member(&member.declaration, owner, DefinitionKind::AssociatedType)
            })
        }
        && parameters(&ty.generic_params, owner, &Parameters::new()).is_some_and(|params| {
            bounds_valid(&ty.bounds, &params, cancel)
                && ty.supertraits.iter().all(|parent| {
                    type_valid(&Ty::Trait(parent.clone()), &params, Some(owner), cancel)
                })
                && ty.associated_types.iter().all(|member| {
                    parameters(&member.generic_params, &member.declaration, &params).is_some_and(
                        |params| {
                            bounds_valid_in(&member.parameter_bounds, &params, Some(owner), cancel)
                                && constraints_valid(&member.bounds, &params, Some(owner), cancel)
                        },
                    )
                })
                && ty.methods.iter().all(|method| {
                    methods.insert(&method.signature.name)
                        && owner
                            .child(DefinitionKind::Method, &method.signature.name, 0)
                            .is_ok_and(|id| {
                                function_valid(method, &id, &params, Some(owner), cancel)
                            })
                })
        })
}

pub fn aggregate_shape_valid(ty: &TypeDef, cancel: &CancellationToken) -> bool {
    if ty.name.is_empty()
        || ty.fields.iter().any(|field| match ty.kind {
            TypeDefKind::Host(_) => field
                .host_policy
                .is_none_or(|policy| !policy.valid_for(field)),
            _ => field.host_policy.is_some(),
        })
        || match ty.kind {
            TypeDefKind::Struct => !ty.variants.is_empty(),
            TypeDefKind::Enum => !ty.fields.is_empty(),
            TypeDefKind::Host(_) => {
                !ty.variants.is_empty()
                    || !ty.generic_params.is_empty()
                    || ty.fields.len() > MAX_NESTED_RECORDS
            }
            TypeDefKind::Native(kind) => !kind.shape_valid(&ty.semantic()),
            TypeDefKind::NativeStorage(layout) => {
                !ty.variants.is_empty() || !layout.valid_parameters(ty.generic_params.len())
            }
        }
    {
        return false;
    }
    if ty
        .variants
        .iter()
        .any(|v| !v.shape.valid_for(v.payload.len()))
    {
        return false;
    }
    let mut names = HashSet::new();
    ty.fields
        .iter()
        .map(|field| &field.name)
        .chain(ty.variants.iter().map(|variant| &variant.name))
        .all(|name| cancel.check().is_ok() && !name.is_empty() && names.insert(name))
}

pub fn function_valid(
    function: &FnDecl,
    owner: &DefinitionId,
    outer: &Parameters,
    self_owner: Option<&DefinitionId>,
    cancel: &CancellationToken,
) -> bool {
    let parent_kind = owner.parent().and_then(DefinitionId::kind);
    let local = matches!(
        parent_kind,
        Some(
            DefinitionKind::Function
                | DefinitionKind::Method
                | DefinitionKind::Const
                | DefinitionKind::Static
        )
    );
    let kind = if parent_kind.is_none() || local {
        DefinitionKind::Function
    } else {
        DefinitionKind::Method
    };
    if owner.kind() != Some(kind)
        || owner.name() != Some(function.signature.name.as_str())
        || (!local && owner.occurrence() != Some(0))
    {
        return false;
    }
    let implementation_valid = match &function.implementation {
        CallableImplementation::Required => parent_kind == Some(DefinitionKind::Trait),
        CallableImplementation::Script => true,
        CallableImplementation::Native(id) => callable_identity_valid(id),
    };
    if !receiver_access_valid(function, parent_kind)
        || !parameter_names_valid(function)
        || !function_policy_valid(function)
        || function.signature.name.is_empty()
        || !implementation_valid
    {
        return false;
    }
    parameters(&function.signature.generic_params, owner, outer).is_some_and(|params| {
        bounds_valid_in(&function.signature.bounds, &params, self_owner, cancel)
            && function
                .signature
                .params
                .iter()
                .map(|param| &param.ty)
                .chain(iter::once(&function.signature.return_type))
                .all(|ty| ty.within_wire_limits() && type_valid(ty, &params, self_owner, cancel))
    })
}

fn parameter_names_valid(function: &FnDecl) -> bool {
    let mut names = HashSet::new();
    function
        .signature
        .params
        .iter()
        .all(|parameter| !parameter.name.is_empty() && names.insert(&parameter.name))
}

fn receiver_access_valid(function: &FnDecl, parent: Option<DefinitionKind>) -> bool {
    function.method_policy.receiver_access.is_none()
        || parent == Some(DefinitionKind::Impl)
            && matches!(function.implementation, CallableImplementation::Native(_))
            && function.signature.params.first().is_some_and(|receiver| {
                receiver.name == "self" && receiver_type_valid(&receiver.ty)
            })
}

/// Check type expressions against explicit authored or generated generic binders.
fn is_member(id: &DefinitionId, owner: &DefinitionId, kind: DefinitionKind) -> bool {
    id.parent() == Some(owner)
        && id.kind() == Some(kind)
        && id.occurrence() == Some(0)
        && id.name().is_some_and(|name| !name.is_empty())
}

#[cfg(test)]
mod scoped_tests;

/// Check fields, variants, storage parameters and binder ownership together.
pub fn type_definition_valid(
    ty: &TypeDef,
    owner: &DefinitionId,
    cancel: &CancellationToken,
) -> bool {
    if owner.depth() != 1
        || owner.kind() != Some(ty.kind.definition_kind())
        || owner.name() != Some(ty.name.as_str())
        || owner.occurrence() != Some(0)
    {
        return false;
    }
    // At an exact top-level Native slot, neither its tag nor an alternative
    // Host/storage representation may contradict the reserved definition.
    let reserved = || NativeTypeConstructor::reserved_name(owner.module(), &ty.name);
    match ty.kind {
        TypeDefKind::Native(tag) if reserved() != Some(tag) => return false,
        TypeDefKind::NativeStorage(_) | TypeDefKind::Host(_) if reserved().is_some() => {
            return false;
        }
        _ => {}
    }
    let origin_valid = if ty.kind == TypeDefKind::Enum && owner == &CoreEnum::Result.declaration() {
        CoreEnum::Result.shape_valid(owner, &ty.semantic())
    } else {
        ty.variants.iter().all(|variant| !variant.reports_failure)
    };
    origin_valid
        && aggregate_shape_valid(ty, cancel)
        && parameters(&ty.generic_params, owner, &Parameters::new()).is_some_and(|params| {
            bounds_valid(&ty.bounds, &params, cancel)
                && ty
                    .fields
                    .iter()
                    .all(|field| type_valid(&field.ty, &params, None, cancel))
                && ty
                    .variants
                    .iter()
                    .flat_map(|variant| &variant.payload)
                    .all(|ty| type_valid(ty, &params, None, cancel))
        })
}

fn callable_identity_valid(id: &DefinitionId) -> bool {
    matches!(
        id.kind(),
        Some(DefinitionKind::Function | DefinitionKind::Method)
    ) && !id.module().package().is_empty()
        && !id.module().segments().any(str::is_empty)
        && id.name().is_some_and(|name| !name.is_empty())
}
