//! Declared implementation selection uses checked contracts and bounded proofs.

use crate::{
    aggregates::{
        CatalogView,
        implementations::{ImplementationSearchLimits, ImplementationSignature},
    },
    typeck::{GenericBounds, table::match_implementation},
    types::{TyExt, TypeSubstitution},
};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_types::ty::{NominalTy, Ty};

#[cfg(test)]
mod tests;

impl<'a> CatalogView<'a> {
    /// Match the declared receiver without discharging its bounds. Recursive
    /// searches use this projection while retaining their own search budget.
    pub(crate) fn declared_implementation_pattern(
        &self,
        interface: &NominalTy,
        receiver: &Ty,
        cancel: &CancellationToken,
    ) -> Result<Option<(&'a ImplementationSignature, TypeSubstitution)>, Cancelled> {
        cancel.check()?;
        let mut selected = None;
        for candidate in self.trait_implementations(&interface.declaration, Some(receiver), cancel)
        {
            let implementation = candidate?;
            let Some(substitution) = match_implementation(
                &implementation.trait_type,
                interface,
                &implementation.for_type,
                receiver,
                &implementation.generic_params,
            ) else {
                continue;
            };
            if implementation.accepts_receiver(receiver, &substitution) {
                if selected.is_some() {
                    return Ok(None);
                }
                selected = Some((implementation, substitution));
            }
        }
        Ok(selected)
    }

    /// Selection requires a unique checked
    /// implementation whose obligations hold in the current generic context.
    pub(crate) fn declared_implementation(
        &self,

        interface: &NominalTy,
        receiver: &Ty,
        bounds: &GenericBounds,
        cancel: &CancellationToken,
    ) -> Option<(&'a ImplementationSignature, TypeSubstitution)> {
        let (implementation, substitution) = self
            .declared_implementation_pattern(interface, receiver, cancel)
            .ok()??;
        let (selected, _) = self
            .concrete_interface_implementation(
                interface,
                receiver,
                bounds,
                ImplementationSearchLimits {
                    max_checks: 4096,
                    max_depth: 64,
                },
                cancel,
            )
            .ok()??;
        (selected == implementation.id).then_some((implementation, substitution))
    }
}

impl ImplementationSignature {
    /// Match the exact declared receiver, including its concrete host access
    /// descriptor. Readonly receivers have distinct read/iteration declarations.
    pub(super) fn accepts_receiver(&self, receiver: &Ty, substitution: &TypeSubstitution) -> bool {
        let owner = self.for_type.substitute(substitution);
        owner == *receiver
    }
}
