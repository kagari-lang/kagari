//! Source binder metadata and solver policy over the shared semantic type.
mod recovery;
mod shape;

use crate::typeck::{GenericBounds, associated};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{definition::DefinitionId, references::DefinitionReferenceError},
};
use kagari_hir::collections::HashMap;
use kagari_types::ty::{GenericParam, NominalTy, Ty, TyKind};
use std::ops::{Deref, DerefMut};

/// Generic binder and owner-specific `Self` substitutions.
///
/// `parameters` maps `(owner, position)` binders to semantic types. `receivers`
/// maps declaring owners to their `Self` replacement. Dereferencing exposes only
/// the parameter map; receiver entries use explicit accessors. This is not a map
/// from source names, so shadowed binders with the same spelling remain distinct.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TypeSubstitution {
    /// Generic binder to instantiated semantic type.
    parameters: HashMap<GenericParam, Ty>,
    /// Declaring owner to its `Self` replacement.
    receivers: HashMap<DefinitionId, Ty>,
}

impl Deref for TypeSubstitution {
    type Target = HashMap<GenericParam, Ty>;

    fn deref(&self) -> &Self::Target {
        &self.parameters
    }
}

impl DerefMut for TypeSubstitution {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.parameters
    }
}

impl<K: Into<GenericParam>> FromIterator<(K, Ty)> for TypeSubstitution {
    fn from_iter<T: IntoIterator<Item = (K, Ty)>>(iter: T) -> Self {
        Self {
            parameters: iter
                .into_iter()
                .map(|(key, value)| (key.into(), value))
                .collect(),
            receivers: Default::default(),
        }
    }
}

/// Source header metadata; the spelling is not part of `Ty`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedGenericParam {
    /// Owner-qualified binder identity, independent of its spelling.
    pub identity: GenericParam,
    /// Diagnostic spelling only; renaming does not determine binder equality.
    pub name: String,
}

/// Member-level generic binders and their checked requirements.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssociatedTypeParameters {
    /// Associated family binders in declaration order.
    pub parameters: Vec<NamedGenericParam>,
    /// Checked constraints on family inputs.
    pub bounds: GenericBounds,
}

/// An associated type definition parameterized by member-level inputs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssociatedTypeFamily {
    /// Family binders and bounds, separate from enclosing implementation binders.
    pub inputs: AssociatedTypeParameters,
    /// Output type before applying enclosing/member substitutions.
    pub value: Ty,
}

impl NamedGenericParam {
    /// The canonical identity, independent of header spelling.
    pub fn identity(&self) -> GenericParam {
        self.identity.clone()
    }

    pub fn as_type(&self) -> Ty {
        self.identity.as_type()
    }
}

impl Deref for NamedGenericParam {
    type Target = GenericParam;

    fn deref(&self) -> &Self::Target {
        &self.identity
    }
}

impl From<NamedGenericParam> for GenericParam {
    fn from(parameter: NamedGenericParam) -> Self {
        parameter.identity
    }
}

impl TypeSubstitution {
    pub fn insert(&mut self, key: impl Into<GenericParam>, value: Ty) -> Option<Ty> {
        self.parameters.insert(key.into(), value)
    }

    pub fn extend<K: Into<GenericParam>>(&mut self, entries: impl IntoIterator<Item = (K, Ty)>) {
        self.parameters
            .extend(entries.into_iter().map(|(key, value)| (key.into(), value)));
    }

    /// Rebind subjects and requirements together, merging coincident subjects.
    pub(crate) fn apply_bounds(&self, bounds: &GenericBounds) -> GenericBounds {
        let mut required = GenericBounds::default();
        for (subject, constraints) in bounds {
            required
                .entry(subject.substitute(self))
                .or_default()
                .extend(constraints.iter().map(|bound| bound.substitute(self)));
        }
        required
    }

    /// Records/replaces the `Self` type for a declaring owner.
    pub fn insert_receiver(&mut self, owner: DefinitionId, receiver: Ty) {
        self.receivers.insert(owner, receiver);
    }

    /// Borrows the owner's recorded `Self` replacement, if any.
    pub fn receiver(&self, owner: &DefinitionId) -> Option<&Ty> {
        self.receivers.get(owner)
    }
}

impl AssociatedTypeParameters {
    /// Rename a trait member's binders to the implementation's input
    /// parameters, including the applied outer trait and its Self.
    pub(crate) fn instantiate(
        &self,
        interface: &NominalTy,
        receiver: &Ty,
        arguments: &[NamedGenericParam],
    ) -> (TypeSubstitution, GenericBounds) {
        let mut substitution = TypeSubstitution::default();
        for (position, argument) in interface.arguments.iter().enumerate() {
            substitution.insert(
                GenericParam {
                    owner: (&interface.declaration).into(),
                    position,
                },
                argument.clone(),
            );
        }
        substitution.insert_receiver(interface.declaration.clone(), receiver.clone());
        substitution.extend(
            self.parameters
                .iter()
                .map(NamedGenericParam::identity)
                .zip(arguments.iter().map(NamedGenericParam::as_type)),
        );
        let required = substitution.apply_bounds(&self.bounds);
        (substitution, required)
    }
}

impl AssociatedTypeFamily {
    /// Applies outer and member substitutions; returns `None` on arity mismatch and does not itself validate bounds.
    pub fn apply(&self, outer: &TypeSubstitution, arguments: &[Ty]) -> Option<Ty> {
        if arguments.len() != self.inputs.parameters.len() {
            return None;
        }
        let mut substitution = outer.clone();
        substitution.extend(
            self.inputs
                .parameters
                .iter()
                .map(NamedGenericParam::identity)
                .zip(arguments.iter().cloned()),
        );
        Some(self.value.substitute(&substitution))
    }
}

/// Source-only recovery and lexical binder operations.
pub trait TyExt {
    fn with_associated_types(&self, interface: &NominalTy, owner: &Ty) -> Ty;

    fn substitute(&self, substitution: &TypeSubstitution) -> Ty;

    fn argument_context(
        &self,
        substitution: &TypeSubstitution,
        parameters: &[NamedGenericParam],
    ) -> Ty;

    fn is_resolved_in(
        &self,
        parameters: &[NamedGenericParam],
        self_owner: Option<&DefinitionId>,
    ) -> bool;

    fn is_closed(&self) -> bool;

    fn diagnose_unknowns(&self) -> Ty;

    fn contains_unknown(&self) -> bool;

    fn recover_from(&mut self, other: &Ty);

    fn conflicts_with(&self, other: &Ty) -> bool;

    fn check_resource_limits(
        &self,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError>;
}

impl TyExt for Ty {
    /// Resolve known outputs and retain the applied interface for other projections.
    /// A bound's sibling output constraints are part of the context supplied to
    /// inherited members, even when the requested output remains abstract.
    fn with_associated_types(&self, interface: &NominalTy, owner: &Ty) -> Self {
        associated::normalize(self, &|projected, receiver, member, arguments| {
            if !arguments.is_empty()
                || projected.declaration != interface.declaration
                || projected.arguments != interface.arguments
                || receiver != owner
            {
                return None;
            }
            if let Some(output) = interface.associated_types.get(member) {
                return (output
                    != &Ty::new(TyKind::Projection {
                        receiver: Box::new(receiver.clone()),
                        interface: Box::new(projected.clone()),
                        member: member.clone(),
                        arguments: vec![],
                    }))
                    .then(|| output.clone());
            }
            (projected != interface).then(|| {
                Ty::new(TyKind::Projection {
                    receiver: Box::new(receiver.clone()),
                    interface: Box::new(interface.clone()),
                    member: member.clone(),
                    arguments: vec![],
                })
            })
        })
        .ty
    }

    /// Substitute one binder layer; replacements can contain the caller's parameters.
    fn substitute(&self, substitution: &TypeSubstitution) -> Ty {
        if !self.contains_parameter() && !self.contains_self_type() {
            return self.clone();
        }
        self.substitute_once(|ty| match ty.kind() {
            TyKind::Parameter(parameter) => substitution.get(parameter).cloned(),
            TyKind::SelfType(owner) => substitution.receiver(owner).cloned(),
            _ => None,
        })
    }

    /// Preserve known argument context without exposing uninferred callee binders.
    fn argument_context(
        &self,
        substitution: &TypeSubstitution,
        parameters: &[NamedGenericParam],
    ) -> Self {
        self.substitute_once(|ty| match ty.kind() {
            TyKind::Parameter(parameter) => substitution.get(parameter).cloned().or_else(|| {
                parameters
                    .iter()
                    .any(|declared| &declared.identity == parameter)
                    .then(Ty::unknown)
            }),
            _ => None,
        })
    }

    /// Caller-owned binders, including the specified lexical `Self`, are known before monomorphization.
    fn is_resolved_in(
        &self,
        parameters: &[NamedGenericParam],
        self_owner: Option<&DefinitionId>,
    ) -> bool {
        let mut pending = vec![self];
        while let Some(ty) = pending.pop() {
            match ty.kind() {
                TyKind::NativeObject(nominal)
                | TyKind::Struct(nominal)
                | TyKind::ValueStruct(nominal)
                | TyKind::Enum(nominal)
                | TyKind::Trait(nominal) => {
                    pending.extend(&nominal.arguments);
                    pending.extend(nominal.associated_types.values());
                }
                TyKind::Tuple(items) => {
                    pending.extend(items);
                }
                TyKind::Array(item) | TyKind::Range(item, _) => pending.push(item),

                TyKind::Function { params, result } => {
                    pending.extend(params);
                    pending.push(result);
                }
                TyKind::Parameter(parameter)
                    if parameters
                        .iter()
                        .any(|declared| &declared.identity == parameter) => {}
                TyKind::SelfType(owner) if Some(owner) == self_owner => {}
                TyKind::Projection {
                    receiver,
                    arguments,
                    interface,
                    ..
                } if !parameters.is_empty() || self_owner.is_some() => {
                    pending.push(receiver);
                    pending.extend(arguments);
                    pending.extend(&interface.arguments);
                    pending.extend(interface.associated_types.values());
                }
                TyKind::Projection { .. }
                | TyKind::Parameter(_)
                | TyKind::Infer(_)
                | TyKind::Unknown
                | TyKind::Error
                | TyKind::SelfType(_) => return false,
                TyKind::Builtin(_) | TyKind::Host(_) => {}
            }
        }
        true
    }

    /// A closed predicate may contain a projection, but none of its inputs may depend
    /// on a binder or recovery hole. Projection normalization belongs to trait search.
    fn is_closed(&self) -> bool {
        !self.is_unresolved() && !self.contains_parameter() && !self.contains_self_type()
    }

    /// Seal failed inference without discarding independently known members.
    fn diagnose_unknowns(&self) -> Self {
        self.substitute_once(|ty| {
            matches!((ty).kind(), TyKind::Unknown | TyKind::Infer(_)).then(Ty::error)
        })
    }

    /// Unknown inference holes still need a diagnostic; Error already has one.
    fn contains_unknown(&self) -> bool {
        if !self.has_infer() && !self.has_unknown() {
            return false;
        }
        let mut pending = vec![self];
        while let Some(ty) = pending.pop() {
            match ty.kind() {
                TyKind::Infer(_) | TyKind::Unknown => return true,
                TyKind::Tuple(items) => pending.extend(items),
                TyKind::NativeObject(ty)
                | TyKind::Struct(ty)
                | TyKind::ValueStruct(ty)
                | TyKind::Enum(ty)
                | TyKind::Trait(ty) => {
                    pending.extend(&ty.arguments);
                    pending.extend(ty.associated_types.values())
                }
                TyKind::Array(element) | TyKind::Range(element, _) => pending.push(element),

                TyKind::Function { params, result } => {
                    pending.extend(params);
                    pending.push(result);
                }
                _ => {}
            }
        }
        false
    }

    /// Fill recovery holes from another checked expression, preserving known facts.
    fn recover_from(&mut self, other: &Self) {
        *self = recovery::fill(self, other);
    }

    /// Compares known structure/access while treating inference, unknown and error nodes as recovery-compatible.
    fn conflicts_with(&self, other: &Self) -> bool {
        let mut pending = vec![(self, other)];
        while let Some((left, right)) = pending.pop() {
            match (left.kind(), right.kind()) {
                (TyKind::Infer(_) | TyKind::Unknown | TyKind::Error, _)
                | (_, TyKind::Infer(_) | TyKind::Unknown | TyKind::Error) => {}

                (TyKind::Tuple(left), TyKind::Tuple(right)) => {
                    if left.len() != right.len() {
                        return true;
                    }
                    pending.extend(left.iter().zip(right).rev());
                }
                (TyKind::Range(left, a), TyKind::Range(right, b)) if a == b => {
                    pending.push((left, right));
                }
                (TyKind::Array(left), TyKind::Array(right)) => {
                    pending.push((left, right));
                }

                (
                    TyKind::Function {
                        params: left_params,
                        result: left_result,
                    },
                    TyKind::Function {
                        params: right_params,
                        result: right_result,
                    },
                ) => {
                    if left_params.len() != right_params.len() {
                        return true;
                    }
                    pending.push((left_result, right_result));
                    pending.extend(left_params.iter().zip(right_params).rev());
                }
                (TyKind::NativeObject(left), TyKind::NativeObject(right))
                | (TyKind::Struct(left), TyKind::Struct(right))
                | (TyKind::ValueStruct(left), TyKind::ValueStruct(right))
                | (TyKind::Enum(left), TyKind::Enum(right))
                | (TyKind::Trait(left), TyKind::Trait(right)) => {
                    if left.declaration != right.declaration
                        || left.arguments.len() != right.arguments.len()
                        || !left
                            .associated_types
                            .keys()
                            .eq(right.associated_types.keys())
                    {
                        return true;
                    }
                    pending.extend(
                        left.associated_types
                            .values()
                            .zip(right.associated_types.values()),
                    );
                    pending.extend(left.arguments.iter().zip(&right.arguments).rev());
                }

                _ if left != right => return true,
                _ => {}
            }
        }
        false
    }

    fn check_resource_limits(
        &self,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        shape::visit_source_type(self, &mut |_| Ok(()), cancel)
    }
}

/// Source trait proof operations that depend on the receiver and lexical substitution.
pub trait NominalTyExt {
    fn satisfies_for(&self, required: &Self, receiver: &Ty) -> bool;

    fn substitute(&self, substitution: &TypeSubstitution) -> Self;
}

impl NominalTyExt for NominalTy {
    /// Tests a bound on `receiver`, including reflexive associated projections.
    ///
    /// `T: Trait` implies `T: Trait<Item = <T as Trait>::Item>` without a
    /// concrete implementation. The projection must use the same receiver,
    /// member and an interface whose constraints this bound already proves.
    fn satisfies_for(&self, required: &Self, receiver: &Ty) -> bool {
        self.declaration == required.declaration
            && self.arguments == required.arguments
            && required.associated_types.iter().all(|(member, ty)| {
                self.associated_types.get(member) == Some(ty)
                    || matches!((ty).kind(), TyKind::Projection {
                        receiver: projected, interface, member: projected_member, arguments,
                    } if projected.as_ref() == receiver && projected_member == member
                        && arguments.is_empty() && self.satisfies(interface))
            })
    }

    /// Substitutes generic/Self occurrences in arguments and associated outputs.
    fn substitute(&self, substitution: &TypeSubstitution) -> Self {
        Self {
            declaration: self.declaration.clone(),
            associated_types: self
                .associated_types
                .iter()
                .map(|(id, ty)| (id.clone(), ty.substitute(substitution)))
                .collect(),
            arguments: self
                .arguments
                .iter()
                .map(|argument| argument.substitute(substitution))
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests;
