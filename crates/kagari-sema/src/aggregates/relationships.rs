//! Checked declared interface applications, shared by member lookup and checked applications.

use crate::{
    aggregates::{
        CatalogView,
        implementations::{
            ImplementationSearchContext, ImplementationSearchError, ImplementationSearchLimits,
            ImplementationSignature,
            search::{RootSearch, SelectionOutcome},
        },
        refinements::refinement_error,
    },
    typeck::{GenericBounds, generic_match},
    types::{NominalTyExt, TyExt, TypeSubstitution},
};
use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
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
        requested: Option<&DefinitionId>,
        assumptions: &GenericBounds,
        mut needs_call: Option<&mut Vec<DefinitionId>>,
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
        let search = ImplementationSearchContext {
            assumptions,
            limits: ImplementationSearchLimits {
                max_checks: 100_000,
                max_depth: 64,
            },
            cancel,
        };
        // A named constraint probes its own trait. Member discovery starts
        // from the receiver across traits. Both routes include blankets.
        let specific = requested
            .into_iter()
            .flat_map(|id| self.trait_implementations(id, Some(ty), cancel));
        let by_receiver = requested
            .is_none()
            .then(|| self.receiver_implementations(ty, cancel));
        for candidate in specific.chain(by_receiver.into_iter().flatten()) {
            let implementation = candidate.map_err(|_| ImplementationSearchError::Cancelled)?;
            if open_receiver && !matches!((implementation.for_type).kind(), TyKind::Parameter(_)) {
                continue;
            }
            let instantiated;
            let applied = if implementation.generic_params.is_empty() {
                if implementation.for_type != *ty {
                    continue;
                }
                &implementation.trait_type
            } else {
                let mut substitution = TypeSubstitution::default();
                generic_match::infer(
                    &implementation.for_type,
                    ty,
                    &implementation.generic_params,
                    &mut substitution,
                    cancel,
                    None,
                )?;
                // An impl-local binder left in the header is not a destination.
                // Calls with more context submit a complete requested application instead.
                if !implementation
                    .generic_params
                    .iter()
                    .all(|p| substitution.contains_key(p))
                {
                    // A call can still supply the other arguments. Preserve
                    // possible conflicts without claiming a selected header.
                    if let Some(pending) = &mut needs_call
                        && implementation.for_type.substitute(&substitution) == *ty
                    {
                        pending.push(implementation.trait_type.declaration.clone());
                    }
                    continue;
                }
                if implementation.for_type.substitute(&substitution) != *ty {
                    continue;
                }
                instantiated = implementation.trait_type.substitute(&substitution);
                &instantiated
            };
            if !roots.contains(applied)
                && matches!(
                    RootSearch::new(self, search)?.select(applied, ty)?,
                    SelectionOutcome::Unique(_)
                )
            {
                roots.push(applied.clone());
            }
        }
        // A where clause can constrain a concrete receiver through its trait arguments.
        if open_receiver || (!matches!(ty.kind(), TyKind::Trait(_)) && assumptions.contains_key(ty))
        {
            roots.extend(self.assumed_interfaces(ty, assumptions, cancel)?);
        }
        if let Some(id) = requested {
            roots.retain(|root| &root.declaration == id);
        }
        self.checked_refinements(roots, search)
    }

    /// Supply key and output constraints, never evidence for a checked call.
    pub(crate) fn index_for_inference(
        &self,
        receiver: &Ty,
        assumptions: &GenericBounds,
        limits: ImplementationSearchLimits,
        cancel: &CancellationToken,
    ) -> Option<(Ty, Ty)> {
        let mut requested = self.unique_header_for_inference(Protocol::Index, receiver, cancel)?;
        let key = requested.single_argument()?.clone();
        let member = self.associated_member(&requested.declaration, "Output")?;
        let output = requested.associated_types.get(member)?.clone();
        // An unknown key can itself be needed to prove the bounds. A known
        // key may guide a literal only after checking input applicability.
        if !key.has_infer() {
            if key.is_unresolved() {
                return None;
            }
            requested.associated_types.retain(|_, ty| !ty.has_infer());
            self.concrete_interface_implementation(
                &requested,
                receiver,
                assumptions,
                limits,
                cancel,
            )
            .ok()??;
        }
        Some((key, output))
    }

    /// Substitute the sole matching impl header for inference. Its bounds
    /// still need to be proved before selecting a method or recording a call.
    pub(crate) fn unique_header_for_inference(
        &self,
        role: Protocol,
        receiver: &Ty,
        cancel: &CancellationToken,
    ) -> Option<NominalTy> {
        let (header, substitution) = self.unique_header_match(role, receiver, cancel)?;
        Some(header.trait_type.substitute(&substitution))
    }

    /// Keep inferred arguments separate when only a declared interface can
    /// supply a conversion target.
    pub(crate) fn unique_header_match(
        &self,
        role: Protocol,
        receiver: &Ty,
        cancel: &CancellationToken,
    ) -> Option<(&ImplementationSignature, TypeSubstitution)> {
        let declaration = self.language_trait(role)?;
        let mut requested = None;
        for candidate in self.implementation_candidates(&declaration, receiver, cancel) {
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
            requested = Some((implementation, substitution));
        }
        requested
    }

    /// Return direct, projected-member and inherited assumptions for the exact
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
