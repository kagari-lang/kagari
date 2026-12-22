//! Compare implementation headers and match checked templates against executable contracts.
mod overlap;
#[cfg(test)]
mod tests;

use self::overlap::Comparison;
use crate::{
    declaration::AssociatedTypeFamily,
    ty::{
        GenericParam, NominalTy, Ty, TyKind,
        shape::{self, ShapeBudget},
        substitution::{MAX_TYPE_NODES, TypeSubstitution, TypeTransformError},
    },
};
use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
use std::iter::once;

/// Can two headers for the same trait have a common receiver and applied arguments?
///
/// Definition IDs must already be in one identity space. Parameters are local to
/// each header; bounds and projection normalization are not consulted. `false`
/// proves disjointness; `true` also covers inconclusive or over-budget comparisons.
/// This predicate does not select an implementation or establish trait evidence.
pub fn impl_headers_overlap(
    left_receiver: &Ty,
    left_arguments: &[Ty],
    right_receiver: &Ty,
    right_arguments: &[Ty],
) -> bool {
    if left_arguments.len() != right_arguments.len() {
        return false;
    }
    for (receiver, arguments) in [
        (left_receiver, left_arguments),
        (right_receiver, right_arguments),
    ] {
        if validate_overlap_header_shape(receiver, arguments, None).is_err() {
            return true;
        }
    }
    compare_headers(
        left_receiver,
        left_arguments,
        right_receiver,
        right_arguments,
    )
}

/// A shape-checked implementation header for repeated coherence comparisons.
/// Shared type nodes are immutable. The trait declaration is selected by the caller.
pub struct OverlapHeader {
    receiver: Ty,
    arguments: Vec<Ty>,
}

impl OverlapHeader {
    /// Reject invalid or oversized shapes before indexing their constructors.
    /// Callers must retain inconclusive headers as potential conflicts.
    pub fn new(
        receiver: &Ty,
        arguments: &[Ty],
        cancel: &CancellationToken,
    ) -> Result<Self, TypeTransformError> {
        validate_overlap_header_shape(receiver, arguments, Some(cancel))?;
        Ok(Self {
            receiver: receiver.clone(),
            arguments: arguments.to_vec(),
        })
    }

    /// Compare with fresh binder state, conservatively retaining uncertain matches.
    pub fn overlaps(&self, other: &Self) -> bool {
        self.arguments.len() == other.arguments.len()
            && compare_headers(
                &self.receiver,
                &self.arguments,
                &other.receiver,
                &other.arguments,
            )
    }
}

fn compare_headers(
    left_receiver: &Ty,
    left_arguments: &[Ty],
    right_receiver: &Ty,
    right_arguments: &[Ty],
) -> bool {
    let mut comparison = Comparison::new();
    for (left, right) in
        once((left_receiver, right_receiver)).chain(left_arguments.iter().zip(right_arguments))
    {
        match comparison.pair(left, right) {
            Some(true) => {}
            Some(false) => return false,
            None => return true,
        }
    }
    true
}

/// Compare a substituted template to a concrete slot before linking.
/// Only projections in the template can stand for an unknown type. An
/// inconclusive comparison fails closed. Sema owns projection selection.
/// Executable call sites must still match their concrete target types exactly.
pub fn matches_except_projections(
    template: &Ty,
    actual: &Ty,
    cancel: &CancellationToken,
) -> Result<bool, TypeTransformError> {
    shape::validate(template, Some(cancel))?;
    shape::validate(actual, Some(cancel))?;
    if !actual.is_concrete() || template.contains_parameter() || template.contains_self_type() {
        return Ok(false);
    }
    Comparison::new()
        .pair(template, actual)
        .ok_or(TypeTransformError::LimitExceeded)
}

/// Checks the same combined receiver-and-arguments shape budget as overlap matching.
/// An invalid or oversized header cannot be pruned by its receiver constructor.
///
/// # Errors
///
/// Returns a shape error or caller cancellation; only a successful check
/// permits constructor-based disjointness pruning.
pub fn validate_overlap_header_shape(
    receiver: &Ty,
    arguments: &[Ty],
    cancel: Option<&CancellationToken>,
) -> Result<(), TypeTransformError> {
    let mut budget = ShapeBudget::new();
    for ty in once(receiver).chain(arguments) {
        budget.visit(ty, 1, cancel)?;
    }
    Ok(())
}

/// The actual checked header, independently of its declaration/executable source.
pub struct ImplementationPattern<'a> {
    pub parameters: &'a [GenericParam],
    pub receiver: &'a Ty,
    pub interface: &'a NominalTy,
}

impl Copy for ImplementationPattern<'_> {}

impl Clone for ImplementationPattern<'_> {
    fn clone(&self) -> Self {
        *self
    }
}

pub fn match_pattern<'a>(
    pattern: ImplementationPattern<'a>,
    interface: &'a NominalTy,
    receiver: &'a Ty,
    cancel: &CancellationToken,
) -> Result<Option<TypeSubstitution<'a>>, TypeTransformError> {
    let Some(bindings) = match_header(pattern, interface, receiver, cancel)? else {
        return Ok(None);
    };
    for (member, expected) in &interface.associated_types {
        cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
        let Some(actual) = pattern.interface.associated_types.get(member) else {
            return Ok(None);
        };
        if bindings.apply(actual, cancel)? != *expected {
            return Ok(None);
        }
    }
    Ok(Some(bindings))
}

/// Bind only the receiver and trait arguments. A header match does not establish
/// applicability: the proof owner must check bounds and requested outputs.
pub fn match_header<'a>(
    pattern: ImplementationPattern<'a>,
    interface: &'a NominalTy,
    receiver: &'a Ty,
    cancel: &CancellationToken,
) -> Result<Option<TypeSubstitution<'a>>, TypeTransformError> {
    let implemented = pattern.interface;
    if pattern.parameters.len() > MAX_TYPE_NODES {
        return Err(TypeTransformError::LimitExceeded);
    }
    shape::validate(pattern.receiver, Some(cancel)).map_err(shape_error)?;
    shape::validate(receiver, Some(cancel)).map_err(shape_error)?;
    if implemented.declaration != interface.declaration
        || implemented.arguments.len() != interface.arguments.len()
    {
        return Ok(None);
    }
    // Validate the requested nominal as one tree before comparisons or borrowing
    // nested arguments into the returned substitution.
    shape::validate_nominal(interface, cancel).map_err(shape_error)?;
    shape::validate_nominal(implemented, cancel).map_err(shape_error)?;
    let mut pending = vec![(pattern.receiver, receiver)];
    pending.extend(implemented.arguments.iter().zip(&interface.arguments));
    let Some(bindings) = match_pairs(pattern.parameters, pending, cancel)? else {
        return Ok(None);
    };
    let target = bindings.apply(pattern.receiver, cancel)?;
    // Implementation identity includes the receiver's access descriptor. Host
    // adaptation is checked at its boundary, never inferred from a trait marker.
    if target != *receiver {
        return Ok(None);
    }
    for (template, actual) in implemented.arguments.iter().zip(&interface.arguments) {
        if bindings.apply(template, cancel)? != *actual {
            return Ok(None);
        }
    }

    Ok(Some(bindings))
}

/// Match an inherent receiver without weakening access or resolving new proofs.
pub fn match_receiver<'a>(
    parameters: &'a [GenericParam],
    template: &'a Ty,
    actual: &'a Ty,
    cancel: &CancellationToken,
) -> Result<Option<TypeSubstitution<'a>>, TypeTransformError> {
    if parameters.len() > MAX_TYPE_NODES {
        return Err(TypeTransformError::LimitExceeded);
    }
    shape::validate(template, Some(cancel)).map_err(shape_error)?;
    shape::validate(actual, Some(cancel)).map_err(shape_error)?;
    let Some(bindings) = match_pairs(parameters, vec![(template, actual)], cancel)? else {
        return Ok(None);
    };
    if bindings.apply(template, cancel)? != *actual {
        return Ok(None);
    }
    Ok(Some(bindings))
}

// These callers historically report a malformed or oversized tree as a limit
// error. Keep that admission category while preserving caller cancellation.
fn shape_error(error: TypeTransformError) -> TypeTransformError {
    match error {
        TypeTransformError::Cancelled => error,
        _ => TypeTransformError::LimitExceeded,
    }
}

fn match_pairs<'a>(
    parameters: &'a [GenericParam],
    mut pending: Vec<(&'a Ty, &'a Ty)>,
    cancel: &CancellationToken,
) -> Result<Option<TypeSubstitution<'a>>, TypeTransformError> {
    let mut bindings = TypeSubstitution::default();
    let mut remaining = MAX_TYPE_NODES * 2;
    while let Some((template, actual)) = pending.pop() {
        cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
        if remaining == 0 {
            return Err(TypeTransformError::LimitExceeded);
        }
        remaining -= 1;
        match (template.kind(), actual.kind()) {
            (TyKind::Parameter(GenericParam { owner, position }), _)
                if parameters
                    .iter()
                    .any(|p| p.owner == *owner && p.position == *position) =>
            {
                if let Some(bound) = bindings.parameter(owner, *position) {
                    if bound != actual {
                        return Ok(None);
                    }
                } else {
                    bindings.bind(owner, *position, actual);
                }
            }
            (TyKind::Struct(left), TyKind::Struct(right))
            | (TyKind::ValueStruct(left), TyKind::ValueStruct(right))
            | (TyKind::NativeObject(left), TyKind::NativeObject(right))
            | (TyKind::Enum(left), TyKind::Enum(right))
            | (TyKind::Trait(left), TyKind::Trait(right)) => {
                if left.declaration != right.declaration
                    || left.arguments.len() != right.arguments.len()
                    || !left
                        .associated_types
                        .keys()
                        .eq(right.associated_types.keys())
                {
                    return Ok(None);
                }
                pending.extend(left.arguments.iter().zip(&right.arguments));
                pending.extend(
                    left.associated_types
                        .values()
                        .zip(right.associated_types.values()),
                );
            }
            (TyKind::Tuple(left), TyKind::Tuple(right)) if left.len() == right.len() => {
                pending.extend(left.iter().zip(right))
            }

            (
                TyKind::Function {
                    params: left,
                    result: lr,
                },
                TyKind::Function {
                    params: right,
                    result: rr,
                },
            ) if left.len() == right.len() => {
                pending.push((lr, rr));
                pending.extend(left.iter().zip(right));
            }
            (TyKind::Range(left, a), TyKind::Range(right, b)) if a == b => {
                pending.push((left, right))
            }

            (TyKind::Array(left), TyKind::Array(right)) => pending.push((left, right)),

            (left, right) if left == right => {}
            _ => return Ok(None),
        }
        if pending.len() > MAX_TYPE_NODES * 2 {
            return Err(TypeTransformError::LimitExceeded);
        }
    }
    Ok(Some(bindings))
}

pub fn projection_output(
    pattern: ImplementationPattern<'_>,
    families: &[AssociatedTypeFamily],
    interface: &NominalTy,
    receiver: &Ty,
    member: &DefinitionId,
    arguments: &[Ty],
    cancel: &CancellationToken,
) -> Result<Option<Ty>, TypeTransformError> {
    let Some(substitution) = match_pattern(pattern, interface, receiver, cancel)? else {
        return Ok(None);
    };
    applied_output(
        pattern.interface,
        families,
        substitution,
        member,
        arguments,
        cancel,
    )
}

/// Instantiate a selected header's output, including any family-local arguments.
pub fn applied_output<'a>(
    interface: &NominalTy,
    families: &'a [AssociatedTypeFamily],
    mut substitution: TypeSubstitution<'a>,
    member: &DefinitionId,
    arguments: &'a [Ty],
    cancel: &CancellationToken,
) -> Result<Option<Ty>, TypeTransformError> {
    if !arguments.is_empty() {
        let Some(family) = families.iter().find(|family| family.declaration == *member) else {
            return Ok(None);
        };
        if family.generic_params.len() != arguments.len() {
            return Err(TypeTransformError::InvalidContract);
        }
        for (parameter, argument) in family.generic_params.iter().zip(arguments) {
            substitution.bind(&parameter.owner, parameter.position, argument);
        }
        return substitution.apply(&family.value, cancel).map(Some);
    }
    interface
        .associated_types
        .get(member)
        .map(|value| substitution.apply(value, cancel))
        .transpose()
}
