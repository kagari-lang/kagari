//! Checked declared interface applications, shared by member lookup and checked applications.

use crate::{
    aggregates::{
        CatalogView,
        implementations::{
            ImplementationSearchContext, ImplementationSearchError, ImplementationSearchLimits,
        },
        refinements::refinement_error,
    },
    typeck::{GenericBounds, generic_match},
    types::{NominalTyExt, TyExt, TypeSubstitution},
};
use kagari_base::cancellation::CancellationToken;
use kagari_types::{
    language::Protocol,
    ty::{NominalTy, Ty, TyKind, refinements::merge},
};

impl CatalogView<'_> {
    /// Enumerate declared applications and their parents. Intrinsic operator
    /// availability is not an implicit conversion to an interface value.
    pub(crate) fn declared_interfaces(
        &self,

        ty: &Ty,
        assumptions: &GenericBounds,
        cancel: &CancellationToken,
    ) -> Result<Vec<NominalTy>, ImplementationSearchError> {
        cancel
            .check()
            .map_err(|_| ImplementationSearchError::Cancelled)?;
        let mut roots = if let TyKind::Trait(interface) = ty.kind() {
            self.trait_closure(interface, ty, cancel)?
        } else {
            Vec::new()
        };
        let open_receiver = matches!(
            (ty).kind(),
            TyKind::Parameter(_) | TyKind::SelfType(_) | TyKind::Projection { .. }
        );
        for implementation in self.implementations() {
            cancel
                .check()
                .map_err(|_| ImplementationSearchError::Cancelled)?;
            if open_receiver && !matches!((implementation.for_type).kind(), TyKind::Parameter(_)) {
                continue;
            }
            let mut substitution = TypeSubstitution::default();
            generic_match::infer(
                &implementation.for_type,
                ty,
                &implementation.generic_params,
                &mut substitution,
                cancel,
                None,
            )
            .map_err(|_| ImplementationSearchError::Cancelled)?;
            // An impl-local binder left in the header is not a destination.
            // Calls with more context submit a complete requested application instead.
            if !implementation
                .generic_params
                .iter()
                .all(|p| substitution.contains_key(p))
                || implementation.for_type.substitute(&substitution) != *ty
            {
                continue;
            }
            let applied = implementation.trait_type.substitute(&substitution);
            if self
                .concrete_interface_implementation(
                    &applied,
                    ty,
                    assumptions,
                    ImplementationSearchLimits {
                        max_checks: 100_000,
                        max_depth: 64,
                    },
                    cancel,
                )?
                .is_some()
                && !roots.contains(&applied)
            {
                roots.push(applied);
            }
        }
        if open_receiver {
            roots.extend(self.assumed_interfaces(ty, assumptions, cancel)?);
        }
        self.checked_refinements(
            roots,
            ImplementationSearchContext {
                assumptions,
                limits: ImplementationSearchLimits {
                    max_checks: 100_000,
                    max_depth: 64,
                },
                cancel,
            },
        )
    }

    /// Find a key context for a partially inferred receiver, not evidence for a checked call.
    pub(crate) fn index_key_for_inference(
        &self,
        receiver: &Ty,
        assumptions: &GenericBounds,
        limits: ImplementationSearchLimits,
        cancel: &CancellationToken,
    ) -> Option<Ty> {
        let mut requested = self.unique_header_for_inference(Protocol::Index, receiver, cancel)?;
        let [key] = requested.arguments.as_slice() else {
            return None;
        };
        if key.is_unresolved() {
            return None;
        }
        // The key is an input; its context need not wait for the output to be
        // inferred. Still require unique, bound-checked applicability of the inputs.
        requested.associated_types.retain(|_, ty| !ty.has_infer());
        self.concrete_interface_implementation(&requested, receiver, assumptions, limits, cancel)
            .ok()??;
        Some(key.clone())
    }

    /// Substitute the sole matching impl header for inference. Its bounds
    /// still need to be proved before selecting a method or recording a call.
    pub(crate) fn unique_header_for_inference(
        &self,
        role: Protocol,
        receiver: &Ty,
        cancel: &CancellationToken,
    ) -> Option<NominalTy> {
        let declaration = self.protocol(role)?;
        let mut requested = None;
        for candidate in self.implementation_candidates(declaration, receiver, cancel) {
            let implementation = candidate.ok()?;
            let mut substitution = TypeSubstitution::default();
            generic_match::infer(
                &implementation.for_type,
                receiver,
                &implementation.generic_params,
                &mut substitution,
                cancel,
                None,
            )
            .ok()?;
            let pattern = implementation.for_type.substitute(&substitution);
            if pattern.conflicts_with(receiver) {
                continue;
            }
            // A different header could become applicable when the receiver resolves.
            // Only use context common to every possible resolution.
            if requested.is_some()
                || pattern != *receiver
                || !implementation
                    .generic_params
                    .iter()
                    .all(|parameter| substitution.contains_key(parameter))
            {
                return None;
            }
            requested = Some(implementation.trait_type.substitute(&substitution));
        }
        requested
    }

    /// Return direct, projected-member and inherited assumptions for an open
    /// receiver. Unlike member discovery, this cannot label a selected blanket
    /// implementation as a caller-provided interface witness.
    pub(crate) fn assumed_interfaces(
        &self,
        ty: &Ty,
        assumptions: &GenericBounds,
        cancel: &CancellationToken,
    ) -> Result<Vec<NominalTy>, ImplementationSearchError> {
        cancel
            .check()
            .map_err(|_| ImplementationSearchError::Cancelled)?;
        let mut bounds = assumptions
            .get(ty)
            .into_iter()
            .flatten()
            .cloned()
            .collect::<Vec<_>>();
        if let TyKind::Projection {
            receiver,
            interface,
            member,
            arguments,
        } = ty.kind()
            && let Some(contract) = self.trait_(&interface.declaration)
            && let Some(applied) = projection_source(interface, receiver, assumptions, cancel)?
        {
            let mut substitution: TypeSubstitution = contract
                .generic_params
                .iter()
                .cloned()
                .zip(interface.arguments.iter().cloned())
                .collect();
            substitution.insert_receiver(interface.declaration.clone(), (**receiver).clone());
            if let Some(inputs) = contract.associated_type_parameters.get(member) {
                substitution.extend(
                    inputs
                        .parameters
                        .iter()
                        .cloned()
                        .zip(arguments.iter().cloned()),
                );
            }
            bounds.extend(
                contract
                    .associated_types
                    .get(member)
                    .into_iter()
                    .flatten()
                    .map(|value| {
                        let TyKind::Trait(value) = Ty::interface(value.clone())
                            .substitute(&substitution)
                            .with_associated_types(&applied, receiver)
                            .into_kind()
                        else {
                            unreachable!("associated trait bound");
                        };
                        value
                    }),
            );
        }
        let mut roots = Vec::new();
        for root in bounds {
            for parent in self.trait_closure(&root, ty, cancel)? {
                if !roots.contains(&parent) {
                    roots.push(parent);
                }
            }
        }
        merge(roots, cancel).map_err(refinement_error)
    }
}

// A conflicting sibling cannot justify an output bound. Preserve direct
// constraints and their parents even if this projection has no unique owner.
fn projection_source(
    interface: &NominalTy,
    receiver: &Ty,
    assumptions: &GenericBounds,
    cancel: &CancellationToken,
) -> Result<Option<NominalTy>, ImplementationSearchError> {
    let mut sources = vec![interface.clone()];
    for available in assumptions.get(receiver).into_iter().flatten() {
        if available.declaration == interface.declaration
            && available.arguments == interface.arguments
        {
            sources.push(available.clone());
        }
    }
    let mut sources = merge(sources, cancel).map_err(refinement_error)?;
    Ok((sources.len() == 1).then(|| sources.remove(0)))
}
