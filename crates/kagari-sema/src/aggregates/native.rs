//! Declared implementation selection uses checked contracts and bounded proofs.

use crate::{
    aggregates::{
        CatalogView,
        implementations::{ImplementationSearchLimits, ImplementationSignature},
    },
    typeck::GenericBounds,
    types::TypeSubstitution,
};
use kagari_base::cancellation::CancellationToken;
use kagari_types::ty::{NominalTy, Ty};

#[cfg(test)]
mod tests;

impl<'a> CatalogView<'a> {
    /// Select a unique checked implementation and retain its inferred substitution.
    pub(crate) fn declared_implementation(
        &self,

        interface: &NominalTy,
        receiver: &Ty,
        bounds: &GenericBounds,
        cancel: &CancellationToken,
    ) -> Option<(&'a ImplementationSignature, TypeSubstitution)> {
        let (selected, arguments) = self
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
        let implementation = self.implementation_signature(&selected)?;
        let substitution = implementation
            .generic_params
            .iter()
            .cloned()
            .zip(arguments)
            .collect();
        Some((implementation, substitution))
    }
}
