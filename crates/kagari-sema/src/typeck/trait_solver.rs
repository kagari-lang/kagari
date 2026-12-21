//! Body-local memoization of explicit trait-query roots.
//!
//! The catalog and caller assumptions are fixed for replay. Recursive search and
//! output instantiation stay in the search owner and do not consult these maps.

use crate::{
    DiagnosticBuffer,
    aggregates::{
        CatalogView,
        implementations::{
            ImplementationSearchContext, ImplementationSearchError, ImplementationSearchLimits,
            search::{
                BoundCheck, ProjectionOutcome, ProofOutcome, RootSearch, SearchCost,
                SelectionOutcome,
            },
        },
    },
    typeck::GenericBounds,
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::definition::DefinitionId,
    observe,
    span::Span,
};
use kagari_hir::collections::HashMap;
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use kagari_types::{
    language::Protocol,
    ty::{NominalTy, Ty},
};
use std::{cell::RefCell, hash::Hash, sync::Arc};

/// Assumptions are prepared before body checking. Lexical environments can share
/// the same scope even while their local or expression types are being refined.
#[derive(Debug, Clone, Default)]
pub(crate) struct BoundScope(Arc<GenericBounds>);

impl BoundScope {
    pub(super) fn derive(
        catalog: &CatalogView<'_>,
        declared: &GenericBounds,
        cancel: &CancellationToken,
    ) -> Result<Self, ImplementationSearchError> {
        catalog
            .expanded_bounds(declared, cancel)
            .map(|bounds| Self(Arc::new(bounds)))
    }

    /// Freeze declaration-owned parameters and Self after deriving all visible
    /// facts. Failed expansion cannot fall back to a partial set of assumptions.
    pub(super) fn prepare(
        catalog: &CatalogView<'_>,
        declared: &GenericBounds,
        cancel: &CancellationToken,
        span: Span,
        diagnostics: &mut DiagnosticBuffer,
    ) -> Result<Option<Self>, Cancelled> {
        match Self::derive(catalog, declared, cancel) {
            Ok(scope) => Ok(Some(scope)),
            Err(ImplementationSearchError::Cancelled) => Err(Cancelled),
            Err(ImplementationSearchError::LimitExceeded) => {
                diagnostics.push(
                    Diagnostic::error(DiagnosticKind::CompileLimitExceeded {
                        resource: "trait assumption expansion",
                        limit: BODY_SEARCH_LIMITS.max_checks,
                    })
                    .with_span(span),
                );
                Ok(None)
            }
        }
    }

    pub(super) fn assumptions(&self) -> &GenericBounds {
        &self.0
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum ScopeKind {
    Empty,
    Body,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct TraitGoal(ScopeKind, Ty, Ty);

impl TraitGoal {
    fn new(scope: Option<ScopeKind>, trait_type: &NominalTy, receiver: &Ty) -> Option<Self> {
        let scope = scope?;
        (!receiver.is_unresolved() && !trait_type.is_unresolved())
            .then(|| Self(scope, receiver.clone(), Ty::interface(trait_type.clone())))
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum ProofGoal {
    Requirement(TraitGoal),
    Standard(ScopeKind, Protocol, Ty),
}

struct CachedEntry<V> {
    value: V,
    cost: SearchCost,
}

#[derive(Default)]
struct QueryCaches {
    scope: Option<BoundScope>,
    proofs: HashMap<ProofGoal, CachedEntry<ProofOutcome>>,
    selections: HashMap<TraitGoal, CachedEntry<SelectionOutcome>>,
    projections: HashMap<(ScopeKind, BoundCheck, Ty), CachedEntry<ProjectionOutcome>>,
}

impl QueryCaches {
    fn scope(&mut self, bounds: Option<&BoundScope>) -> Option<ScopeKind> {
        let Some(bounds) = bounds.filter(|bounds| !bounds.assumptions().is_empty()) else {
            return Some(ScopeKind::Empty);
        };
        let body = self.scope.get_or_insert_with(|| bounds.clone());
        // If a caller supplies a different environment, none of the body's
        // existing witnesses applies. Evaluate it cold rather than keying by a
        // borrowed address that could be reused after its lifetime ends.
        Arc::ptr_eq(&body.0, &bounds.0).then_some(ScopeKind::Body)
    }
}

pub(crate) const BODY_SEARCH_LIMITS: ImplementationSearchLimits = ImplementationSearchLimits {
    max_checks: 4096,
    max_depth: 64,
};

/// One checker owns these maps. They are never retained in checked facts or
/// accessed while recursively evaluating an obligation.
pub(super) struct TraitSolver<'a> {
    catalog: &'a CatalogView<'a>,
    cancel: &'a CancellationToken,
    caches: RefCell<QueryCaches>,
}

impl<'a> TraitSolver<'a> {
    pub(super) fn new(catalog: &'a CatalogView<'a>, cancel: &'a CancellationToken) -> Self {
        Self {
            catalog,
            cancel,
            caches: RefCell::default(),
        }
    }

    pub(super) fn prove(
        &self,
        required: &NominalTy,
        receiver: &Ty,
        bounds: Option<&BoundScope>,
        limits: ImplementationSearchLimits,
    ) -> Result<ProofOutcome, ImplementationSearchError> {
        let empty = GenericBounds::default();
        let mut root = self.root(bounds, &empty, limits)?;
        let mut caches = self.caches.borrow_mut();
        let key =
            TraitGoal::new(caches.scope(bounds), required, receiver).map(ProofGoal::Requirement);
        query(
            &mut caches.proofs,
            key,
            &mut root,
            |root| root.proof(required, receiver),
            |outcome| {
                matches!(
                    outcome,
                    ProofOutcome::Proven
                        | ProofOutcome::Unsatisfied
                        | ProofOutcome::MissingMember(_)
                )
            },
        )
    }

    pub(super) fn standard(
        &self,
        protocol: Protocol,
        receiver: &Ty,
        bounds: &BoundScope,
        limits: ImplementationSearchLimits,
    ) -> Result<bool, ImplementationSearchError> {
        let empty = GenericBounds::default();
        let mut root = self.root(Some(bounds), &empty, limits)?;
        let mut caches = self.caches.borrow_mut();
        let key = caches
            .scope(Some(bounds))
            .filter(|_| !receiver.is_unresolved())
            .map(|scope| ProofGoal::Standard(scope, protocol, receiver.clone()));
        let outcome = query(
            &mut caches.proofs,
            key,
            &mut root,
            |root| root.standard(protocol, receiver),
            |outcome| matches!(outcome, ProofOutcome::Proven | ProofOutcome::Unsatisfied),
        )?;
        Ok(outcome == ProofOutcome::Proven)
    }

    pub(super) fn concrete_implementation(
        &self,
        requested: &NominalTy,
        receiver: &Ty,
        bounds: &BoundScope,
        limits: ImplementationSearchLimits,
    ) -> Result<Option<(DefinitionId, Vec<Ty>)>, ImplementationSearchError> {
        let empty = GenericBounds::default();
        let mut root = self.root(Some(bounds), &empty, limits)?;
        let SelectionOutcome::Unique {
            implementation,
            substitution,
        } = self.select(requested, receiver, bounds, &mut root)?
        else {
            return Ok(None);
        };
        let signature = self
            .catalog
            .implementation_signature(&implementation)
            .expect("selected implementation in this catalog");
        let arguments = signature
            .generic_params
            .iter()
            .map(|parameter| {
                substitution
                    .get(parameter)
                    .expect("complete impl substitution")
                    .clone()
            })
            .collect();
        Ok(Some((implementation, arguments)))
    }

    pub(super) fn declared_interface(
        &self,
        requested: &NominalTy,
        receiver: &Ty,
        bounds: &BoundScope,
        limits: ImplementationSearchLimits,
    ) -> Result<Option<NominalTy>, ImplementationSearchError> {
        let empty = GenericBounds::default();
        let mut root = self.root(Some(bounds), &empty, limits)?;
        let SelectionOutcome::Unique {
            implementation,
            substitution,
        } = self.select(requested, receiver, bounds, &mut root)?
        else {
            return Ok(None);
        };
        root.instantiate(requested, &implementation, &substitution)
            .map(Some)
    }

    fn select(
        &self,
        requested: &NominalTy,
        receiver: &Ty,
        bounds: &BoundScope,
        root: &mut RootSearch<'_, '_, '_>,
    ) -> Result<SelectionOutcome, ImplementationSearchError> {
        let mut caches = self.caches.borrow_mut();
        let key = TraitGoal::new(caches.scope(Some(bounds)), requested, receiver);
        query(
            &mut caches.selections,
            key,
            root,
            |root| root.select(requested, receiver),
            |outcome| match outcome {
                SelectionOutcome::Unique { substitution, .. } => {
                    substitution.values().all(|ty| !ty.is_unresolved())
                }
                SelectionOutcome::None => true,
                SelectionOutcome::Ambiguous => false,
            },
        )
    }

    pub(super) fn normalize(
        &self,
        ty: &Ty,
        mode: BoundCheck,
        bounds: Option<&BoundScope>,
        limits: ImplementationSearchLimits,
    ) -> Result<Ty, ImplementationSearchError> {
        self.cancel
            .check()
            .map_err(|_| ImplementationSearchError::Cancelled)?;
        if !ty.contains_projection() {
            return Ok(ty.clone());
        }
        let bounds = if mode == BoundCheck::HeaderOnly {
            None
        } else {
            bounds
        };
        let empty = GenericBounds::default();
        let mut root = self.root(bounds, &empty, limits)?;
        let mut caches = self.caches.borrow_mut();
        let key = caches
            .scope(bounds)
            .filter(|_| !ty.is_unresolved())
            .map(|scope| (scope, mode, ty.clone()));
        query(
            &mut caches.projections,
            key,
            &mut root,
            |root| root.normalize(ty, mode),
            |outcome| match outcome {
                ProjectionOutcome::Rewritten(result) => !result.is_unresolved(),
                ProjectionOutcome::Unchanged => true,
                ProjectionOutcome::Failed(..) | ProjectionOutcome::Deferred(_) => false,
            },
        )
        .map(|outcome| outcome.into_type(ty))
    }

    fn root<'context>(
        &self,
        bounds: Option<&'context BoundScope>,
        empty: &'context GenericBounds,
        limits: ImplementationSearchLimits,
    ) -> Result<RootSearch<'_, 'a, 'context>, ImplementationSearchError>
    where
        'a: 'context,
    {
        RootSearch::new(
            self.catalog,
            ImplementationSearchContext {
                assumptions: bounds.map_or(empty, BoundScope::assumptions),
                limits,
                cancel: self.cancel,
            },
        )
    }
}

fn query<K: Eq + Hash, V: Clone>(
    cache: &mut HashMap<K, CachedEntry<V>>,
    key: Option<K>,
    root: &mut RootSearch<'_, '_, '_>,
    evaluate: impl FnOnce(&mut RootSearch<'_, '_, '_>) -> Result<V, ImplementationSearchError>,
    admissible: impl FnOnce(&V) -> bool,
) -> Result<V, ImplementationSearchError> {
    let _stage = observe::span("sema.solve");
    if let Some(entry) = key.as_ref().and_then(|key| cache.get(key))
        && root.replay(entry.cost)?
    {
        observe::count("sema.solver_hits", 1);
        return Ok(entry.value.clone());
    }
    let value = evaluate(root)?;
    if let Some(key) = key {
        let cost = root.cost();
        if cost.replay_safe && admissible(&value) {
            cache.insert(
                key,
                CachedEntry {
                    value: value.clone(),
                    cost,
                },
            );
        }
    }
    Ok(value)
}

#[cfg(test)]
pub(crate) mod tests;
