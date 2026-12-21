//! Cold entrypoints and budget replay for one explicit semantic query.

use super::{ImplementationSearchContext, ImplementationSearchError, SearchBudget};
use crate::{
    aggregates::CatalogView,
    types::{NominalTyExt, TyExt, TypeSubstitution},
};
use kagari_base::identity::{ModuleIdentity, definition::DefinitionId};
use kagari_hir::collections::HashSet;
use kagari_types::{
    language::Protocol,
    ty::{NominalTy, Ty, TyKind},
};
use std::collections::BTreeSet;

/// Declaration matching ignores caller bounds; checked normalization verifies them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum BoundCheck {
    VerifyBounds,
    HeaderOnly,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ProofOutcome {
    Proven,
    Unsatisfied,
    MissingMember(DefinitionId),
    Deferred,
    Conflict,
    Ambiguous,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SelectionOutcome {
    Unique {
        implementation: DefinitionId,
        substitution: TypeSubstitution,
    },
    None,
    Ambiguous,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ProjectionOutcome {
    Rewritten(Ty),
    Unchanged,
    Deferred(Ty),
    Failed(ProjectionFailure, Ty),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProjectionFailure {
    Conflict,
    Ambiguous,
    Recovery,
}

impl ProjectionOutcome {
    pub(crate) fn into_type(self, original: &Ty) -> Ty {
        match self {
            Self::Rewritten(ty) | Self::Deferred(ty) => ty,
            Self::Unchanged => original.clone(),
            Self::Failed(_, recovery) => recovery,
        }
    }
}

/// Total caller-budget cost from the start of a root, including successful replays.
/// Reuse only for a successful equivalent query in the same catalog and assumption scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SearchCost {
    pub(crate) checks_used: usize,
    pub(crate) min_remaining_depth: usize,
    pub(crate) replay_safe: bool,
}

/// One explicit query. Recursive obligations never create a cache boundary.
/// Selection (or replay of a selection) and its output instantiation share this root.
pub(crate) struct RootSearch<'view, 'catalog, 'context> {
    catalog: &'view CatalogView<'catalog>,
    budget: SearchBudget<'context>,
}

impl<'view, 'catalog, 'context> RootSearch<'view, 'catalog, 'context> {
    pub(crate) fn new(
        catalog: &'view CatalogView<'catalog>,
        context: ImplementationSearchContext<'context>,
    ) -> Result<Self, ImplementationSearchError> {
        Ok(Self {
            catalog,
            budget: SearchBudget::new(context)?,
        })
    }

    pub(crate) fn record_projection_owners(
        mut self,
        owners: &'context mut BTreeSet<ModuleIdentity>,
        application: &Ty,
    ) -> Result<Ty, ImplementationSearchError> {
        self.budget.owners = Some(owners);
        Ok(self
            .normalize(application, BoundCheck::VerifyBounds)?
            .into_type(application))
    }

    pub(crate) fn record_application_owners(
        mut self,
        owners: &'context mut BTreeSet<ModuleIdentity>,
        subject: &Ty,
        requirement: &NominalTy,
        substitution: &TypeSubstitution,
        view: Option<&NominalTy>,
    ) -> Result<(), ImplementationSearchError> {
        self.budget
            .check_expansion(&Ty::interface(requirement.clone()), substitution)?;
        let mut required = requirement.substitute(substitution);
        let actual = if let Some(view) = view {
            let TyKind::Trait(applied) = Ty::interface(required)
                .with_associated_types(view, &Ty::self_type(view.declaration.clone()))
                .into_kind()
            else {
                unreachable!("associated output substitution preserves the trait")
            };
            required = applied;
            subject.clone()
        } else {
            self.budget.check_expansion(subject, substitution)?;
            subject.substitute(substitution)
        };
        self.budget.owners = Some(owners);
        self.proof(&required, &actual)?;
        Ok(())
    }

    pub(crate) fn proof(
        &mut self,
        required: &NominalTy,
        actual: &Ty,
    ) -> Result<ProofOutcome, ImplementationSearchError> {
        self.budget.check_cancel()?;
        self.budget.observe_application(required);
        self.budget.observe_type(actual);
        if actual.is_unresolved() || required.is_unresolved() {
            self.budget.exclude_replay();
            return Ok(
                if actual.has_error() || Ty::interface(required.clone()).has_error() {
                    ProofOutcome::Unsatisfied
                } else {
                    ProofOutcome::Deferred
                },
            );
        }
        if self.budget.assumes(required, actual) {
            self.budget.check_cancel()?;
            return Ok(ProofOutcome::Proven);
        }
        let actual = match self.normalize(actual, BoundCheck::VerifyBounds)? {
            ProjectionOutcome::Failed(ProjectionFailure::Ambiguous, _) => {
                return Ok(ProofOutcome::Ambiguous);
            }
            ProjectionOutcome::Failed(..) => return Ok(ProofOutcome::Conflict),
            ProjectionOutcome::Deferred(_) => return Ok(ProofOutcome::Deferred),
            outcome => outcome.into_type(actual),
        };
        self.run(|catalog, budget| {
            let required =
                catalog.normalize_requirement(required.clone(), &mut HashSet::default(), budget)?;
            if required.is_unresolved() {
                budget.exclude_replay();
                return Ok(ProofOutcome::Conflict);
            }
            if budget.assumes(&required, &actual)
                || Self::receiver_bound_holds(catalog, &actual, &required, budget)?
            {
                return Ok(ProofOutcome::Proven);
            }
            budget.missing_member = None;
            Ok(match catalog.count_with(&required, &actual, budget)? {
                0 => budget
                    .missing_member
                    .take()
                    .map_or(ProofOutcome::Unsatisfied, ProofOutcome::MissingMember),
                1 => ProofOutcome::Proven,
                _ => ProofOutcome::Ambiguous,
            })
        })
    }

    pub(crate) fn select(
        &mut self,
        interface: &NominalTy,
        receiver: &Ty,
    ) -> Result<SelectionOutcome, ImplementationSearchError> {
        self.run(|catalog, budget| {
            budget.observe_application(interface);
            budget.observe_type(receiver);
            let mut matches = catalog.explicit_applications(
                interface,
                receiver,
                &mut HashSet::default(),
                budget,
            )?;
            Ok(match matches.len() {
                0 => SelectionOutcome::None,
                1 => {
                    let (implementation, substitution) = matches.pop().expect("one match");
                    SelectionOutcome::Unique {
                        implementation: implementation.id.clone(),
                        substitution,
                    }
                }
                _ => SelectionOutcome::Ambiguous,
            })
        })
    }

    pub(crate) fn standard(
        &mut self,
        protocol: Protocol,
        ty: &Ty,
    ) -> Result<ProofOutcome, ImplementationSearchError> {
        self.run(|catalog, budget| {
            Ok(
                if catalog.standard_holds(protocol, ty, &mut HashSet::default(), budget)? {
                    ProofOutcome::Proven
                } else {
                    ProofOutcome::Unsatisfied
                },
            )
        })
    }

    /// Instantiate a `Unique` selection from this query (cold or replayed).
    /// `implementation` must be visible in the borrowed catalog.
    pub(crate) fn instantiate(
        &mut self,
        requested: &NominalTy,
        implementation: &DefinitionId,
        substitution: &TypeSubstitution,
    ) -> Result<NominalTy, ImplementationSearchError> {
        self.run(|catalog, budget| {
            let implementation = catalog
                .implementation_signature(implementation)
                .expect("selected implementation in this catalog view");
            let mut applied = implementation.trait_type.substitute(substitution);
            applied
                .associated_types
                .extend(requested.associated_types.clone());
            budget.observe_application(&applied);
            let mut visiting = HashSet::default();
            for output in applied.associated_types.values_mut() {
                *output = catalog.normalize_for_search(output, &mut visiting, budget)?;
            }
            Ok(applied)
        })
    }

    pub(crate) fn normalize(
        &mut self,
        ty: &Ty,
        mode: BoundCheck,
    ) -> Result<ProjectionOutcome, ImplementationSearchError> {
        self.run(|catalog, budget| {
            budget.observe_type(ty);
            let normalized = match mode {
                BoundCheck::VerifyBounds => {
                    catalog.normalize_for_search(ty, &mut HashSet::default(), budget)?
                }
                BoundCheck::HeaderOnly => catalog.normalize_header(ty, budget)?,
            };
            budget.observe_type(&normalized);
            Ok(if normalized.has_error() {
                budget.exclude_replay();
                ProjectionOutcome::Failed(
                    budget
                        .projection_failure
                        .unwrap_or(ProjectionFailure::Recovery),
                    normalized,
                )
            } else if normalized.has_infer() || normalized.has_unknown() {
                ProjectionOutcome::Deferred(normalized)
            } else if normalized == *ty {
                ProjectionOutcome::Unchanged
            } else {
                // Preserve nested recovery nodes; observing them bars admission.
                ProjectionOutcome::Rewritten(normalized)
            })
        })
    }

    /// Charge one derived requirement to the same budget as the projections
    /// needed to establish it. A new round inherits only the remaining work.
    pub(crate) fn charge_requirement(&mut self) -> Result<(), ImplementationSearchError> {
        self.budget.check_cancel()?;
        self.budget.charge_check()
    }

    pub(crate) fn cost(&self) -> SearchCost {
        self.budget.cost()
    }

    /// Debit a cache hit without running the cold query. `false` leaves an
    /// unsafe cost uncharged; the caller must use the cold path instead.
    pub(crate) fn replay(&mut self, cost: SearchCost) -> Result<bool, ImplementationSearchError> {
        self.budget.replay(cost)
    }

    fn run<T>(
        &mut self,
        query: impl FnOnce(
            &CatalogView<'catalog>,
            &mut SearchBudget<'context>,
        ) -> Result<T, ImplementationSearchError>,
    ) -> Result<T, ImplementationSearchError> {
        let result = self
            .budget
            .check_cancel()
            .and_then(|()| query(self.catalog, &mut self.budget))
            .and_then(|value| {
                self.budget.check_cancel()?;
                Ok(value)
            });
        if result.is_err() {
            self.budget.exclude_replay();
        }
        result
    }

    /// Inspect the normalized receiver for its declared bounds. This also
    /// runs inside blanket impl search, so it must never select another impl.
    pub(super) fn receiver_bound_holds(
        catalog: &CatalogView<'_>,
        actual: &Ty,
        required: &NominalTy,
        budget: &mut SearchBudget<'_>,
    ) -> Result<bool, ImplementationSearchError> {
        let available = match actual.kind() {
            TyKind::SelfType(owner) if let Some(contract) = catalog.trait_(owner) => {
                let own = NominalTy {
                    declaration: owner.clone(),
                    arguments: contract
                        .generic_params
                        .iter()
                        .map(|param| param.as_type())
                        .collect(),
                    associated_types: Default::default(),
                };
                catalog.trait_closure(&own, actual, budget.cancel)?
            }
            TyKind::Projection { .. } => {
                budget.exclude_replay();
                catalog.assumed_interfaces(actual, budget.assumptions, budget.cancel)?
            }
            _ => return Ok(false),
        };
        Ok(available.iter().any(|bound| {
            let holds = bound.satisfies_for(required, actual);
            if holds {
                budget.observe_application(bound);
            }
            holds
        }))
    }
}
