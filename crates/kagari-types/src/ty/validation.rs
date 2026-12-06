//! Bounded type and binder-scope checks without declaration or binding admission.

use crate::{
    language::constructors::NativeTypeConstructor,
    range::RangeKind,
    scalar::BuiltinType,
    ty::{
        GenericBound, GenericParam, NominalTy, Ty, TyKind, binder::BinderOwner, shape,
        substitution::MAX_TYPE_NODES,
    },
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use std::{collections::HashSet, hash::BuildHasher};

/// Authored binders visible to type validation, keyed by owner and position.
pub type Parameters = HashSet<(DefinitionId, usize)>;

/// Check a closed type, without a generic or `Self` scope.
pub fn concrete_type_valid(ty: &Ty, cancel: &CancellationToken) -> bool {
    type_valid(ty, &Parameters::new(), None, cancel)
}

/// Check strictly ordered bound subjects and nonempty constraint sets using caller predicates.
pub fn bounds_with(
    bounds: &[GenericBound],
    valid: &impl Fn(&Ty) -> bool,
    before: &impl Fn(&Ty, &Ty) -> bool,
    cancel: &CancellationToken,
) -> bool {
    let mut previous = None;
    for bound in bounds {
        if cancel.check().is_err()
            || !valid(&bound.ty)
            || previous.is_some_and(|previous| !before(previous, &bound.ty))
            || bound.constraints.is_empty()
            || !constraints_with(&bound.constraints, valid, before, cancel)
        {
            return false;
        }
        previous = Some(&bound.ty);
    }
    true
}

/// Check strictly ordered trait constraints using caller predicates.
pub fn constraints_with(
    constraints: &[NominalTy],
    valid: &impl Fn(&Ty) -> bool,
    before: &impl Fn(&Ty, &Ty) -> bool,
    cancel: &CancellationToken,
) -> bool {
    let mut previous = None;
    for constraint in constraints {
        // Preflight before cloning so malformed input cannot drive unbounded recursion.
        if !constraint.within_wire_limits(cancel) {
            return false;
        }
        let constraint = Ty::interface(constraint.clone());
        if !valid(&constraint) || previous.as_ref().is_some_and(|p| !before(p, &constraint)) {
            return false;
        }
        previous = Some(constraint);
    }
    true
}

/// Extend an authored scope with a contiguous, non-overlapping binder owned by `owner`.
pub fn parameters(
    declared: &[GenericParam],
    owner: &DefinitionId,
    outer: &Parameters,
) -> Option<Parameters> {
    let mut params = outer.clone();
    for (position, param) in declared.iter().enumerate() {
        if param.owner.authored() != Some(owner)
            || param.position != position
            || !params.insert((owner.clone(), position))
        {
            return None;
        }
    }
    Some(params)
}

pub fn bounds_valid(
    bounds: &[GenericBound],
    params: &Parameters,
    cancel: &CancellationToken,
) -> bool {
    bounds_valid_in(bounds, params, None, cancel)
}

/// Verify canonical bound order and validate all uses in the authored and optional `Self` scope.
pub fn bounds_valid_in(
    bounds: &[GenericBound],
    params: &Parameters,
    self_owner: Option<&DefinitionId>,
    cancel: &CancellationToken,
) -> bool {
    bounds_with(
        bounds,
        &|ty| type_valid(ty, params, self_owner, cancel),
        &canonical_before(cancel),
        cancel,
    )
}

/// Check the bounded obligations of a native template, including generated binders.
pub fn native_bounds_valid(
    bounds: &[GenericBound],
    parameters: &[GenericParam],
    cancel: &CancellationToken,
) -> bool {
    if bounds.len() > MAX_TYPE_NODES
        || parameters.len() > MAX_TYPE_NODES
        || bounds
            .iter()
            .any(|bound| bound.constraints.len() > MAX_TYPE_NODES)
    {
        return false;
    }
    let Some(params) = scoped_parameters(parameters, cancel) else {
        return false;
    };
    bounds_with(
        bounds,
        &|ty| {
            type_valid_with(
                ty,
                params.is_empty(),
                |owner, position| params.contains(&(owner, position)),
                None,
                cancel,
            )
        },
        &canonical_before(cancel),
        cancel,
    )
}

/// Check canonical trait constraints in an authored and optional `Self` scope.
pub fn constraints_valid(
    constraints: &[NominalTy],
    params: &Parameters,
    self_owner: Option<&DefinitionId>,
    cancel: &CancellationToken,
) -> bool {
    constraints_with(
        constraints,
        &|ty| type_valid(ty, params, self_owner, cancel),
        &canonical_before(cancel),
        cancel,
    )
}

fn canonical_before(cancel: &CancellationToken) -> impl Fn(&Ty, &Ty) -> bool {
    |left, right| {
        left.canonical_cmp(right, cancel)
            .is_ok_and(|order| order.is_lt())
    }
}

/// Check type expressions against explicit authored or generated generic binders.
pub fn types_in_scope<'a>(
    types: impl IntoIterator<Item = &'a Ty>,
    parameters: &[GenericParam],
    cancel: &CancellationToken,
) -> bool {
    let Some(params) = scoped_parameters(parameters, cancel) else {
        return false;
    };
    types.into_iter().all(|ty| {
        type_valid_with(
            ty,
            params.is_empty(),
            |owner, position| params.contains(&(owner, position)),
            None,
            cancel,
        )
    })
}

fn scoped_parameters<'a>(
    parameters: &'a [GenericParam],
    cancel: &CancellationToken,
) -> Option<HashSet<(&'a BinderOwner, usize)>> {
    parameters
        .iter()
        .map(|parameter| {
            (cancel.check().is_ok()
                && parameter.owner.within_limits()
                && parameter
                    .owner
                    .validate_position(parameter.position)
                    .is_ok())
            .then_some((&parameter.owner, parameter.position))
        })
        .collect()
}

/// Check the kind of a nominal reference without granting declaration membership.
pub fn nominal_identity_valid(id: &DefinitionId, kind: DefinitionKind) -> bool {
    id.kind() == Some(kind)
        && (kind != DefinitionKind::NativeType
            || NativeTypeConstructor::from_definition(id).is_none())
}

fn is_member(id: &DefinitionId, owner: &DefinitionId, kind: DefinitionKind) -> bool {
    id.parent() == Some(owner)
        && id.kind() == Some(kind)
        && id.occurrence() == Some(0)
        && id.name().is_some_and(|name| !name.is_empty())
}

/// Check a type in an authored declaration scope. Generated binders are not visible.
pub fn type_valid<S: BuildHasher>(
    ty: &Ty,
    params: &HashSet<(DefinitionId, usize), S>,
    self_owner: Option<&DefinitionId>,
    cancel: &CancellationToken,
) -> bool {
    type_valid_with(
        ty,
        params.is_empty(),
        |owner, position| {
            owner
                .authored()
                .is_some_and(|id| params.contains(&(id.clone(), position)))
        },
        self_owner,
        cancel,
    )
}

fn type_valid_with<'a>(
    ty: &'a Ty,
    params_empty: bool,
    parameter_in_scope: impl Fn(&'a BinderOwner, usize) -> bool,
    self_owner: Option<&DefinitionId>,
    cancel: &CancellationToken,
) -> bool {
    if ty.is_unresolved() || shape::validate(ty, Some(cancel)).is_err() {
        return false;
    }
    let associated = |member: &DefinitionId, parent: &DefinitionId| {
        is_member(member, parent, DefinitionKind::AssociatedType)
    };
    let nominal_valid = |id: &DefinitionId, kind| {
        nominal_identity_valid(id, kind)
            && !id.module().package().is_empty()
            && !id.module().segments().any(str::is_empty)
            && id.name().is_some_and(|name| !name.is_empty())
            && (kind != DefinitionKind::HostType
                || id.segments().iter().all(|part| !part.name.is_empty()))
    };
    let mut pending = vec![ty];
    while let Some(ty) = pending.pop() {
        if cancel.check().is_err() {
            return false;
        }
        if let Some((id, kind)) = ty.nominal_identity()
            && !nominal_valid(id, kind)
        {
            return false;
        }
        match ty.kind() {
            TyKind::Infer(_) | TyKind::Unknown | TyKind::Error => return false,
            TyKind::Projection {
                receiver,
                interface,
                member,
                arguments,
            } => {
                if params_empty && self_owner.is_none() {
                    return false;
                }
                if !associated(member, &interface.declaration)
                    || !nominal_valid(&interface.declaration, DefinitionKind::Trait)
                {
                    return false;
                }
                pending.push(receiver);
                pending.extend(arguments);
                for (binding, value) in &interface.associated_types {
                    if !associated(binding, &interface.declaration) {
                        return false;
                    }
                    pending.push(value);
                }
                pending.extend(&interface.arguments);
            }
            TyKind::Parameter(GenericParam { owner, position }) => {
                if !parameter_in_scope(owner, *position) {
                    return false;
                }
            }
            TyKind::SelfType(owner) => {
                if Some(owner) != self_owner {
                    return false;
                }
            }
            TyKind::Builtin(_) | TyKind::Host(_) => {}
            TyKind::Tuple(types) => pending.extend(types),
            TyKind::Function { params, result } => {
                pending.extend(params);
                pending.push(result);
            }
            TyKind::Range(ty, kind) => {
                if *kind == RangeKind::Full {
                    if **ty != Ty::builtin(BuiltinType::Unit) {
                        return false;
                    }
                } else {
                    match ty.as_ref().kind() {
                        TyKind::Builtin(t) if t.integer_layout().is_some() => {}
                        TyKind::Parameter(_) | TyKind::Projection { .. } | TyKind::SelfType(_) => {
                            pending.push(ty)
                        }
                        _ => return false,
                    }
                }
            }
            TyKind::Array(ty) => pending.push(ty),
            TyKind::Struct(nominal)
            | TyKind::NativeObject(nominal)
            | TyKind::Enum(nominal)
            | TyKind::Trait(nominal) => {
                pending.extend(&nominal.arguments);
                if !matches!((ty).kind(), TyKind::Trait(_)) && !nominal.associated_types.is_empty()
                {
                    return false;
                }
                for (member, value) in &nominal.associated_types {
                    if !associated(member, &nominal.declaration) {
                        return false;
                    }
                    pending.push(value);
                }
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use kagari_base::identity::ModuleIdentity;

    fn interface(kind: DefinitionKind) -> DefinitionId {
        DefinitionId::root(ModuleIdentity::single_file("scope"))
            .unwrap()
            .child(kind, "Output", 0)
            .unwrap()
    }

    #[test]
    fn scoped_validation_preserves_kind_member_and_host_identity_rules() {
        let declaration = interface(DefinitionKind::Trait);
        let member = declaration
            .child(DefinitionKind::AssociatedType, "Item", 0)
            .unwrap();
        let mut nominal = NominalTy {
            declaration: declaration.clone(),
            arguments: vec![],
            associated_types: [(member, Ty::builtin(BuiltinType::I32))].into(),
        };
        let mut cases = vec![(Ty::interface(nominal.clone()), true)];
        let (_, value) = nominal.associated_types.pop_first().unwrap();
        let wrong_member = declaration
            .child(DefinitionKind::AssociatedType, "Item", 1)
            .unwrap();
        nominal.associated_types.insert(wrong_member, value);
        cases.push((Ty::interface(nominal), false));
        let root = DefinitionId::root(ModuleIdentity::single_file("game")).unwrap();
        let host = root.child(DefinitionKind::HostType, "Entity", 0).unwrap();
        cases.push((Ty::host(host.clone()), true));
        let wrong_host = root.child(DefinitionKind::Struct, "Entity", 0).unwrap();
        cases.push((Ty::host(wrong_host), false));
        let wrong_nominal = interface(DefinitionKind::Struct);
        cases.push((
            Ty::interface(NominalTy {
                declaration: wrong_nominal,
                arguments: vec![],
                associated_types: Default::default(),
            }),
            false,
        ));
        for (ty, accepted) in cases {
            let cancel = Default::default();
            assert_eq!(types_in_scope([&ty], &[], &cancel), accepted);
        }
    }
}
