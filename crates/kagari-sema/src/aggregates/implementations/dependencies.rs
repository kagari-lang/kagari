//! Single-step dependency discovery before derived headers are sealed.

use super::{
    DeriveDependencies, ImplementationMatch, ImplementationSearchError, SearchBudget,
    search::RootSearch,
};
use crate::aggregates::CatalogView;
use kagari_hir::collections::HashSet;
use kagari_types::{
    language::Protocol,
    ty::{NominalTy, Ty},
};

impl DeriveDependencies {
    pub(in crate::aggregates) fn record(
        &mut self,
        actual: &Ty,
        required: NominalTy,
        budget: &mut SearchBudget<'_>,
    ) -> Result<bool, ImplementationSearchError> {
        budget.charge_check()?;
        self.requirements
            .try_reserve(1)
            .map_err(|_| ImplementationSearchError::LimitExceeded)?;
        self.requirements.push((actual.clone(), required));
        Ok(true)
    }
}

impl CatalogView<'_> {
    /// Discover the prerequisites of a normalized, potentially recursive goal.
    /// Coherence rules out competing headers. During recovery leave ambiguous
    /// goals intact for ordinary proof against the completed catalog.
    pub(in crate::aggregates) fn derive_dependencies(
        &self,
        receiver: &Ty,
        required: &NominalTy,
        budget: &mut SearchBudget<'_>,
    ) -> Result<DeriveDependencies, ImplementationSearchError> {
        budget.check_cancel()?;
        if receiver.is_unresolved()
            || required.is_unresolved()
            || budget.assumes(required, receiver)
            || RootSearch::receiver_bound_holds(self, receiver, required, budget)?
        {
            return Ok(DeriveDependencies::default());
        }
        let protocol = Protocol::from_definition(&required.declaration);
        let mut visiting = HashSet::default();
        let mut dependencies = DeriveDependencies::default();
        for candidate in self.implementation_candidates(required, receiver, budget.cancel) {
            let candidate = candidate.map_err(|_| ImplementationSearchError::Cancelled)?;
            let mut pending = DeriveDependencies::default();
            if let ImplementationMatch::Exact(matched) = self.match_candidate(
                candidate,
                required,
                receiver,
                &mut visiting,
                budget,
                |required, actual, _, budget| pending.record(actual, required, budget),
            )? {
                if dependencies.implementation.is_some() {
                    return Ok(DeriveDependencies::default());
                }
                pending.implementation = Some((candidate.id.clone(), matched));
                dependencies = pending;
            }
        }
        if dependencies.implementation.is_none()
            && let Some(protocol) = protocol
            && protocol.structural_protocol()
            && required.arguments.is_empty()
            && required.associated_types.is_empty()
        {
            self.structural_default(
                protocol,
                receiver,
                &mut visiting,
                budget,
                |member, _, budget| dependencies.record(member, required.clone(), budget),
            )?;
        }
        budget.check_cancel()?;
        Ok(dependencies)
    }
}
