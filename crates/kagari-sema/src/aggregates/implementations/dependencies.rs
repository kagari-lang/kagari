//! Single-step dependency discovery before derived headers are sealed.

use super::{
    DeriveDependencies, ImplementationSearchContext, ImplementationSearchError, SearchBudget,
    search::RootSearch,
};
use crate::aggregates::CatalogView;
use kagari_hir::collections::HashSet;
use kagari_types::{
    language::Protocol,
    ty::{NominalTy, Ty, TyKind},
};

impl DeriveDependencies {
    fn record(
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
    pub(crate) fn derive_dependencies(
        &self,
        receiver: &Ty,
        required: &NominalTy,
        context: ImplementationSearchContext<'_>,
    ) -> Result<DeriveDependencies, ImplementationSearchError> {
        let mut budget = SearchBudget::new(context)?;
        if receiver.is_unresolved()
            || required.is_unresolved()
            || budget.assumes(required, receiver)
            || RootSearch::receiver_bound_holds(self, receiver, required, &mut budget)?
        {
            return Ok(DeriveDependencies::default());
        }
        let protocol = Protocol::from_definition(&required.declaration);
        // Only a direct nominal Debug call can select another generated
        // body. Automatic tuple formatting never dispatches on its elements.
        if protocol == Some(Protocol::Debug)
            && !matches!(receiver.kind(), TyKind::Struct(_) | TyKind::Enum(_))
        {
            return Ok(DeriveDependencies::default());
        }
        let mut visiting = HashSet::default();
        let mut dependencies = DeriveDependencies::default();
        for candidate in self.implementation_candidates(required, receiver, context.cancel) {
            let candidate = candidate.map_err(|_| ImplementationSearchError::Cancelled)?;
            let mut pending = DeriveDependencies::default();
            if self
                .match_candidate(
                    candidate,
                    required,
                    receiver,
                    &mut visiting,
                    &mut budget,
                    |required, actual, _, budget| {
                        if protocol == Some(Protocol::Debug) {
                            // A manual method with unsatisfied bounds falls back.
                            Ok(true)
                        } else {
                            pending.record(actual, required, budget)
                        }
                    },
                )?
                .is_exact()
            {
                if dependencies.implementation.is_some() {
                    return Ok(DeriveDependencies::default());
                }
                pending.implementation = Some(candidate.id.clone());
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
                &mut budget,
                |member, _, budget| dependencies.record(member, required.clone(), budget),
            )?;
        }
        budget.check_cancel()?;
        Ok(dependencies)
    }
}
