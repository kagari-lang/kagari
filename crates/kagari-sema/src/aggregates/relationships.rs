//! Checked declared interface applications, shared by member lookup and checked applications.

use crate::{
    aggregates::{
        CatalogView,
        implementations::{ImplementationSearchError, ImplementationSearchLimits},
    },
    typeck::{GenericBounds, generic_match},
    types::{NominalTyExt, TyExt, TypeSubstitution},
};
use kagari_base::cancellation::CancellationToken;
use kagari_types::ty::{NominalTy, Ty, TyKind};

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
            self.interface_closure(interface, ty, cancel)?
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
            for bound in self.assumed_interfaces(ty, assumptions, cancel)? {
                if !roots.contains(&bound) {
                    roots.push(bound);
                }
            }
        }
        Ok(roots)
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
        {
            let mut applied = (**interface).clone();
            for available in assumptions.get(receiver.as_ref()).into_iter().flatten() {
                if available.declaration == applied.declaration
                    && available.arguments == applied.arguments
                {
                    applied
                        .associated_types
                        .extend(available.associated_types.clone());
                }
            }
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
        Ok(roots)
    }
}
