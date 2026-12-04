//! Project checked HIR headers for the portable language-shape validators.
use crate::{
    aggregates::{
        EnumSignature,
        traits::{MethodDefault, MethodSignature, TraitSignature},
    },
    types::{
        GenericParameterType, NominalType, TypeId,
        semantic::{lower_nominal_type, lower_type},
    },
};
use kagari_common::identity::{DefinitionKind, definition::DefinitionId};
use kagari_types::{
    callable::{CallableImplementation, MethodPolicy},
    declaration::{AssociatedTypeDef, FnDecl, Param, TraitDef, TypeDef, TypeDefKind, VariantDef},
    ty::{GenericBound, GenericParam, NominalTy, Ty},
};

fn member_of(id: &DefinitionId, owner: &DefinitionId, kind: DefinitionKind, name: &str) -> bool {
    id.parent() == Some(owner)
        && id.kind() == Some(kind)
        && id.name() == Some(name)
        && id.occurrence() == Some(0)
}

fn parameters(inputs: &[GenericParameterType]) -> Vec<GenericParam> {
    inputs
        .iter()
        .map(|param| GenericParam {
            owner: param.owner.clone(),
            position: param.position,
        })
        .collect()
}

fn ty(actual: &TypeId) -> Option<Ty> {
    (!actual.is_unresolved()).then(|| lower_type(actual))
}

fn nominal(actual: &NominalType) -> Option<NominalTy> {
    (!actual
        .arguments
        .iter()
        .chain(actual.associated_types.values())
        .any(TypeId::is_unresolved))
    .then(|| lower_nominal_type(actual))
}

fn method(actual: &MethodSignature, enclosing: &TraitSignature, slot: usize) -> Option<FnDecl> {
    if actual.owner != enclosing.id
        || actual.slot != slot
        || !member_of(
            &actual.id,
            &enclosing.id,
            DefinitionKind::Method,
            &actual.name,
        )
    {
        return None;
    }
    let local = actual
        .generic_params
        .strip_prefix(enclosing.generic_params.as_slice())?;
    let (implementation, host_policy) = match &actual.default {
        None => (CallableImplementation::Required, None),
        Some(MethodDefault::Script) => (CallableImplementation::Script, None),
        Some(MethodDefault::Native(native)) => (
            CallableImplementation::Native(actual.id.clone()),
            native.host_policy.clone(),
        ),
    };
    Some(FnDecl {
        name: actual.name.clone(),
        implementation,
        host_policy,
        method_policy: MethodPolicy::default(),
        generic_params: parameters(local),
        bounds: actual
            .bounds
            .iter()
            .filter(|(_, bounds)| !bounds.is_empty())
            .map(|(subject, bounds)| {
                Some(GenericBound {
                    ty: ty(subject)?,
                    constraints: bounds.iter().map(nominal).collect::<Option<_>>()?,
                })
            })
            .collect::<Option<_>>()?,
        params: actual
            .params
            .iter()
            .map(|param| {
                Some(Param {
                    name: param.name.clone(),
                    mutable: param.writeability.is_var(),
                    ty: ty(&param.ty)?,
                })
            })
            .collect::<Option<_>>()?,
        return_type: ty(&actual.return_type)?,
    })
}

/// Project roles with unconstrained trait binders and no associated constants
/// or generic families. Method-local bounds (e.g. `Iterator::collect`) remain
/// part of the header; never erase facts to make a declaration fit.
pub(super) fn simple_trait(actual: &TraitSignature) -> Option<TraitDef> {
    if !actual.associated_consts.is_empty()
        || !actual.associated_type_parameters.is_empty()
        || actual.bounds.values().any(|bounds| !bounds.is_empty())
    {
        return None;
    }
    Some(TraitDef {
        name: actual.declaration.name.clone(),
        generic_params: parameters(&actual.generic_params),
        bounds: vec![],
        supertraits: actual
            .supertraits
            .iter()
            .map(nominal)
            .collect::<Option<_>>()?,
        associated_consts: vec![],
        conversion_adapter: actual.conversion_adapter.clone(),
        associated_types: actual
            .associated_types
            .iter()
            .map(|(declaration, bounds)| {
                Some(AssociatedTypeDef {
                    declaration: declaration.clone(),
                    bounds: bounds.iter().map(nominal).collect::<Option<_>>()?,
                    generic_params: vec![],
                    parameter_bounds: vec![],
                })
            })
            .collect::<Option<_>>()?,
        methods: actual
            .methods
            .iter()
            .enumerate()
            .map(|(slot, member)| method(member, actual, slot))
            .collect::<Option<_>>()?,
    })
}

/// Portable enum schemas identify variants by owner, kind, name and declaration
/// order. Verify the explicit HIR coordinates before projecting away their IDs.
pub(super) fn enumeration(actual: &EnumSignature) -> Option<TypeDef> {
    if actual.bounds.values().any(|bounds| !bounds.is_empty()) {
        return None;
    }
    Some(TypeDef {
        name: actual.declaration.name.clone(),
        kind: TypeDefKind::Enum,
        fields: vec![],
        generic_params: parameters(&actual.generic_params),
        bounds: vec![],
        variants: actual
            .variants
            .iter()
            .enumerate()
            .map(|(slot, variant)| {
                if variant.owner != actual.id
                    || variant.slot != slot
                    || !member_of(
                        &variant.id,
                        &actual.id,
                        DefinitionKind::Variant,
                        &variant.name,
                    )
                {
                    return None;
                }
                Some(VariantDef {
                    name: variant.name.clone(),
                    reports_failure: variant.reports_failure,
                    shape: variant.shape.clone(),
                    payload: variant.payload.iter().map(ty).collect::<Option<_>>()?,
                })
            })
            .collect::<Option<_>>()?,
    })
}
