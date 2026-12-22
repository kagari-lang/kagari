//! Single-step dependency discovery before derived headers are sealed.

use super::{
    DeriveDependencies, ImplementationMatch, ImplementationSearchError, SearchBudget,
    search::RootSearch,
};
use crate::aggregates::CatalogView;
use kagari_hir::collections::HashSet;
use kagari_types::{
    language::Protocol,
    ty::{NominalTy, Ty, TyKind},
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
        // Only a direct nominal Debug call can select another generated
        // body. Automatic tuple formatting never dispatches on its elements.
        if protocol == Some(Protocol::Debug)
            && !matches!(
                receiver.kind(),
                TyKind::Struct(_) | TyKind::ValueStruct(_) | TyKind::Enum(_)
            )
        {
            return Ok(DeriveDependencies::default());
        }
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
                |required, actual, _, budget| {
                    if protocol == Some(Protocol::Debug) {
                        // A manual method with unsatisfied bounds falls back.
                        Ok(true)
                    } else {
                        pending.record(actual, required, budget)
                    }
                },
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
            && protocol.equality_protocol()
            && required.arguments.is_empty()
            && required.associated_types.is_empty()
        {
            self.comparison_default(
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
