//! Bounded binder substitution over executable types, without source inference.
use crate::{
    declaration::AssociatedTypeDef,
    ty::{GenericBound, GenericParam, NominalTy, Ty, TyKind, binder::BinderOwner},
};
use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
use std::collections::BTreeMap;

pub const MAX_TYPE_DEPTH: usize = 64;
pub const MAX_TYPE_NODES: usize = 4_096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypeTransformError {
    Cancelled,
    LimitExceeded,
    InvalidContract,
}

/// Binder keys are owned; replacement values borrow validated contract records.
/// Substitution replaces exactly one layer: replacements may refer to the caller's parameters.
#[derive(Default)]
pub struct TypeSubstitution<'a> {
    parameters: BTreeMap<BinderOwner, BTreeMap<usize, &'a Ty>>,
    receivers: BTreeMap<&'a DefinitionId, &'a Ty>,
}

impl<'a> TypeSubstitution<'a> {
    pub fn bind(&mut self, owner: impl Into<BinderOwner>, position: usize, value: &'a Ty) {
        self.parameters
            .entry(owner.into())
            .or_default()
            .insert(position, value);
    }

    pub fn bind_receiver(&mut self, owner: &'a DefinitionId, value: &'a Ty) {
        self.receivers.insert(owner, value);
    }

    pub fn for_owner(owner: impl Into<BinderOwner>, arguments: &'a [Ty]) -> Self {
        let mut substitution = Self::default();
        if !arguments.is_empty() {
            substitution
                .parameters
                .insert(owner.into(), arguments.iter().enumerate().collect());
        }
        substitution
    }

    /// Apply the trait and member binders simultaneously. Caller arguments
    /// may refer to either enclosing binder and are never substituted twice.
    pub fn for_associated_type(
        interface: &'a NominalTy,
        receiver: &'a Ty,
        member: &AssociatedTypeDef,
        arguments: &'a [Ty],
    ) -> Result<Self, TypeTransformError> {
        if member.generic_params.len() != arguments.len()
            || member.declaration.parent() != Some(&interface.declaration)
        {
            return Err(TypeTransformError::InvalidContract);
        }
        let mut substitution = Self::for_owner(&interface.declaration, &interface.arguments);
        substitution.bind_receiver(&interface.declaration, receiver);
        for (parameter, argument) in member.generic_params.iter().zip(arguments) {
            substitution.bind(&parameter.owner, parameter.position, argument);
        }
        Ok(substitution)
    }

    pub fn apply(&self, ty: &Ty, cancel: &CancellationToken) -> Result<Ty, TypeTransformError> {
        Transform::new(self, None, cancel).run(ty)
    }

    /// Substitute one binder layer and merge bounds in canonical semantic order.
    /// Excessive type depth/node counts and cancellation return an error.
    pub fn apply_bounds(
        &self,
        bounds: &[GenericBound],
        cancel: &CancellationToken,
    ) -> Result<Vec<GenericBound>, TypeTransformError> {
        cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
        if bounds.len() > MAX_TYPE_NODES {
            return Err(TypeTransformError::LimitExceeded);
        }
        let applied = bounds
            .iter()
            .map(|bound| {
                if bound.constraints.len() > MAX_TYPE_NODES {
                    return Err(TypeTransformError::LimitExceeded);
                }
                Ok(GenericBound {
                    ty: self.apply(&bound.ty, cancel)?,
                    constraints: bound
                        .constraints
                        .iter()
                        .map(|constraint| self.apply_nominal(constraint, cancel))
                        .collect::<Result<_, _>>()?,
                })
            })
            .collect::<Result<Vec<_>, TypeTransformError>>()?;
        // Substitution can reorder receivers or collapse distinct binder subjects.
        // The normalizer owns canonical ordering and constraint merging.
        GenericBound::normalize(applied, cancel)
    }

    /// Substitute binders in associated-output constraints and resolve references
    /// to other outputs of the same applied interface. Excessive bounds or
    /// cancellation return an error before these constraints can be proved.
    pub fn apply_associated_bounds(
        &self,
        bounds: &[NominalTy],
        interface: &NominalTy,
        receiver: &Ty,
        cancel: &CancellationToken,
    ) -> Result<Vec<NominalTy>, TypeTransformError> {
        cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
        if bounds.len() > MAX_TYPE_NODES {
            return Err(TypeTransformError::LimitExceeded);
        }
        bounds
            .iter()
            .map(|required| {
                let ty = self.apply(&Ty::interface(required.clone()), cancel)?;
                let TyKind::Trait(required) =
                    resolve_associated_outputs(&ty, interface, receiver, cancel)?.into_kind()
                else {
                    return Err(TypeTransformError::InvalidContract);
                };
                Ok(required)
            })
            .collect()
    }

    pub fn parameter(&self, owner: &BinderOwner, position: usize) -> Option<&'a Ty> {
        self.parameters.get(owner)?.get(&position).copied()
    }

    pub fn apply_nominal(
        &self,
        ty: &NominalTy,
        cancel: &CancellationToken,
    ) -> Result<NominalTy, TypeTransformError> {
        let value = Ty::interface(Transform::new(self, None, cancel).nominal(ty, 1, true)?);
        if !value.within_wire_limits() {
            return Err(TypeTransformError::LimitExceeded);
        }
        let TyKind::Trait(value) = value.into_kind() else {
            unreachable!("nominal type construction")
        };
        Ok(value)
    }

    fn replacement(&self, ty: &Ty) -> Option<&'a Ty> {
        match ty.kind() {
            TyKind::Parameter(GenericParam { owner, position }) => self.parameter(owner, *position),
            TyKind::SelfType(owner) => self.receivers.get(owner).copied(),
            _ => None,
        }
    }
}

impl GenericParam {
    pub fn as_type(&self) -> Ty {
        Ty::parameter(GenericParam {
            owner: self.owner.clone(),
            position: self.position,
        })
    }
}

/// Resolve associated outputs on an applied interface after parameter substitution.
/// Unrelated projections remain symbolic; cyclic or oversized expansions fail.
pub fn resolve_associated_outputs(
    ty: &Ty,
    interface: &NominalTy,
    receiver: &Ty,
    cancel: &CancellationToken,
) -> Result<Ty, TypeTransformError> {
    Transform::new(
        &TypeSubstitution::default(),
        Some(ProjectionSource::Applied(interface, receiver)),
        cancel,
    )
    .run(ty)
}

/// Substitute outputs of this exact implementation in an already instantiated signature.
/// A projection's own equalities are requirements on the table, not output evidence.
/// Leave other applications symbolic for the linked resolver.
pub fn substitute_impl_outputs(
    ty: &Ty,
    implemented: &NominalTy,
    target: &Ty,
    cancel: &CancellationToken,
) -> Result<Ty, TypeTransformError> {
    Transform::new(
        &TypeSubstitution::default(),
        Some(ProjectionSource::Impl(implemented, target)),
        cancel,
    )
    .run(ty)
}

fn embedded_output<'a>(
    interface: &'a NominalTy,
    receiver: &'a Ty,
    member: &DefinitionId,
) -> Option<&'a Ty> {
    interface
        .associated_types
        .get(member)
        .or_else(|| match receiver.kind() {
            TyKind::Trait(actual)
                if actual.declaration == interface.declaration
                    && actual.arguments == interface.arguments =>
            {
                actual.associated_types.get(member)
            }
            _ => None,
        })
}

/// Resolve projections using a caller's already validated dependency contracts.
/// A missing binding stays symbolic; malformed, ambiguous or unbounded proofs fail.
pub type ProjectionLookup<'a> =
    dyn Fn(&NominalTy, &Ty, &DefinitionId, &[Ty]) -> Result<Option<Ty>, TypeTransformError> + 'a;

pub fn normalize_projections(
    ty: &Ty,
    lookup: &ProjectionLookup<'_>,
    cancel: &CancellationToken,
) -> Result<Ty, TypeTransformError> {
    Transform::new(
        &TypeSubstitution::default(),
        Some(ProjectionSource::Linked(lookup)),
        cancel,
    )
    .run(ty)
}

type ParameterLookup<'a> = dyn Fn(&BinderOwner, usize) -> Option<&'a Ty> + 'a;

/// Apply the same bounded, once-only substitution using an explicit contextual
/// binder lookup. Runtime frames can retain compact owners without rebuilding
/// owned-path maps for every substitution.
pub fn substitute_parameters<'a>(
    ty: &Ty,
    lookup: &ParameterLookup<'a>,
    cancel: &CancellationToken,
) -> Result<Ty, TypeTransformError> {
    let substitution = TypeSubstitution::default();
    let mut transform = Transform::new(&substitution, None, cancel);
    transform.parameter_lookup = Some(lookup);
    transform.run(ty)
}

#[derive(Clone, Copy)]
enum ProjectionSource<'a> {
    Applied(&'a NominalTy, &'a Ty),
    Impl(&'a NominalTy, &'a Ty),
    Linked(&'a ProjectionLookup<'a>),
}

struct Transform<'a, 'b> {
    substitution: &'a TypeSubstitution<'b>,
    projections: Option<ProjectionSource<'a>>,
    parameter_lookup: Option<&'a ParameterLookup<'b>>,
    cancel: &'a CancellationToken,
    remaining: usize,
}

impl<'a, 'b> Transform<'a, 'b> {
    fn new(
        substitution: &'a TypeSubstitution<'b>,
        projections: Option<ProjectionSource<'a>>,
        cancel: &'a CancellationToken,
    ) -> Self {
        Self {
            substitution,
            projections,
            parameter_lookup: None,
            cancel,
            remaining: MAX_TYPE_NODES * 4,
        }
    }

    fn step(&mut self, depth: usize) -> Result<(), TypeTransformError> {
        self.cancel
            .check()
            .map_err(|_| TypeTransformError::Cancelled)?;
        if depth > MAX_TYPE_DEPTH || self.remaining == 0 {
            return Err(TypeTransformError::LimitExceeded);
        }
        self.remaining -= 1;
        Ok(())
    }

    fn run(&mut self, ty: &Ty) -> Result<Ty, TypeTransformError> {
        let result = self.visit(ty, 1, true)?;
        if !result.within_wire_limits() {
            return Err(TypeTransformError::LimitExceeded);
        }
        Ok(result)
    }

    fn many(
        &mut self,
        types: &[Ty],
        depth: usize,
        replace: bool,
    ) -> Result<Vec<Ty>, TypeTransformError> {
        if types.len() > MAX_TYPE_NODES {
            return Err(TypeTransformError::LimitExceeded);
        }
        types
            .iter()
            .map(|ty| self.visit(ty, depth, replace))
            .collect()
    }

    fn nominal(
        &mut self,
        ty: &NominalTy,
        depth: usize,
        replace: bool,
    ) -> Result<NominalTy, TypeTransformError> {
        self.step(depth)?;
        if ty.associated_types.len() > MAX_TYPE_NODES {
            return Err(TypeTransformError::LimitExceeded);
        }
        Ok(NominalTy {
            declaration: ty.declaration.clone(),
            arguments: self.many(&ty.arguments, depth + 1, replace)?,
            associated_types: ty
                .associated_types
                .iter()
                .map(|(id, ty)| Ok((id.clone(), self.visit(ty, depth + 1, replace)?)))
                .collect::<Result<_, _>>()?,
        })
    }

    fn visit(&mut self, ty: &Ty, depth: usize, replace: bool) -> Result<Ty, TypeTransformError> {
        self.step(depth)?;
        if replace {
            let replacement = if let TyKind::Parameter(GenericParam { owner, position }) = ty.kind()
                && let Some(lookup) = self.parameter_lookup
            {
                lookup(owner, *position)
            } else {
                self.substitution.replacement(ty)
            };
            if let Some(replacement) = replacement {
                // Do not feed a caller's parameters back into this substitution.
                return self.visit(replacement, depth, false);
            }
        }
        Ok(match ty.kind() {
            TyKind::Infer(_) | TyKind::Unknown | TyKind::Error => {
                return Err(TypeTransformError::InvalidContract);
            }
            TyKind::Builtin(kind) => Ty::builtin(*kind),
            TyKind::Host(ty) => Ty::new(TyKind::Host(self.nominal(ty, depth, replace)?)),
            TyKind::SelfType(id) => Ty::self_type(id.clone()),
            TyKind::Parameter(GenericParam { owner, position }) => Ty::parameter(GenericParam {
                owner: owner.clone(),
                position: *position,
            }),
            TyKind::Tuple(types) => Ty::tuple(self.many(types, depth + 1, replace)?),
            TyKind::Function { params, result } => Ty::new(TyKind::Function {
                params: self.many(params, depth + 1, replace)?,
                result: Box::new(self.visit(result, depth + 1, replace)?),
            }),

            TyKind::Range(ty, kind) => {
                Ty::range(Box::new(self.visit(ty, depth + 1, replace)?), *kind)
            }
            TyKind::Array(ty) => Ty::array(Box::new(self.visit(ty, depth + 1, replace)?)),

            TyKind::Struct(ty) => Ty::structure(self.nominal(ty, depth, replace)?),
            TyKind::ValueStruct(ty) => Ty::value_struct(self.nominal(ty, depth, replace)?),
            TyKind::NativeObject(ty) => Ty::native_object(self.nominal(ty, depth, replace)?),
            TyKind::Enum(ty) => Ty::enumeration(self.nominal(ty, depth, replace)?),
            TyKind::Trait(ty) => Ty::interface(self.nominal(ty, depth, replace)?),
            TyKind::Projection {
                receiver,
                interface,
                member,
                arguments,
            } => {
                let receiver = self.visit(receiver, depth + 1, replace)?;
                let mut interface = self.nominal(interface, depth, replace)?;
                let arguments = self.many(arguments, depth + 1, replace)?;
                if matches!(
                    self.projections,
                    Some(ProjectionSource::Applied(..) | ProjectionSource::Linked(_))
                ) && arguments.is_empty()
                    && let Some(output) = embedded_output(&interface, &receiver, member)
                {
                    return self.visit(output, depth + 1, replace);
                }
                match self.projections {
                    Some(ProjectionSource::Impl(table, target))
                        if &receiver == target
                            && interface.declaration == table.declaration
                            && interface.arguments == table.arguments =>
                    {
                        if !interface
                            .associated_types
                            .iter()
                            .all(|(id, value)| table.associated_types.get(id) == Some(value))
                        {
                            return Err(TypeTransformError::InvalidContract);
                        }
                        if arguments.is_empty()
                            && let Some(output) = table.associated_types.get(member)
                        {
                            return self.visit(output, depth + 1, replace);
                        }
                    }
                    Some(ProjectionSource::Applied(outputs, owner))
                        if arguments.is_empty()
                            && interface.declaration == outputs.declaration
                            && interface.arguments == outputs.arguments
                            && &receiver == owner =>
                    {
                        if let Some(output) = outputs.associated_types.get(member) {
                            return self.visit(output, depth + 1, replace);
                        }
                        interface = self.nominal(outputs, depth, replace)?;
                    }
                    Some(ProjectionSource::Linked(lookup)) => {
                        if let Some(output) = lookup(&interface, &receiver, member, &arguments)? {
                            return self.visit(&output, depth + 1, replace);
                        }
                    }
                    _ => {}
                }
                Ty::new(TyKind::Projection {
                    receiver: Box::new(receiver),
                    interface: Box::new(interface),
                    member: member.clone(),
                    arguments,
                })
            }
        })
    }
}

#[cfg(test)]
mod tests;
