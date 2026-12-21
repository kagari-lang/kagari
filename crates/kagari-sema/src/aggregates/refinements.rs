//! Static trait assumptions for a single proof scope. Parent paths and
//! sibling equalities are combined here, after declaration resolution and
//! before body checking or instance selection. Exported bounds stay intact.
use crate::{
    aggregates::{
        CatalogView,
        implementations::{
            ImplementationSearchContext, ImplementationSearchError, ImplementationSearchLimits,
            search::{BoundCheck, RootSearch},
        },
    },
    typeck::GenericBounds,
    types::NamedGenericParam,
};
use kagari_base::{cancellation::CancellationToken, observe};
use kagari_types::ty::{
    NominalTy, Ty, TyKind,
    refinements::{check_refinement, direct_sibling, merge, output_projection},
    substitution::TypeTransformError,
};
use std::mem;

pub(super) fn refinement_error(error: TypeTransformError) -> ImplementationSearchError {
    match error {
        TypeTransformError::Cancelled => ImplementationSearchError::Cancelled,
        _ => ImplementationSearchError::LimitExceeded,
    }
}

impl CatalogView<'_> {
    /// Exposes applied parents and direct sibling equalities in a static proof scope.
    ///
    /// # Errors
    ///
    /// Returns cancellation or bounded/cyclic inheritance expansion failure.
    pub fn expanded_bounds(
        &self,
        bounds: &GenericBounds,
        cancel: &CancellationToken,
    ) -> Result<GenericBounds, ImplementationSearchError> {
        cancel
            .check()
            .map_err(|_| ImplementationSearchError::Cancelled)?;
        if bounds.is_empty() {
            return Ok(GenericBounds::default());
        }
        let _stage = observe::span("sema.expand");
        let mut remaining = ImplementationSearchLimits {
            max_checks: 4096,
            max_depth: 64,
        };
        let mut current = GenericBounds::default();
        for (receiver, constraints) in bounds {
            let available = current.entry(receiver.clone()).or_default();
            for interface in constraints {
                for bound in self.trait_closure(interface, receiver, cancel)? {
                    observe::count("sema.initial_assumptions", 1);
                    remaining.max_checks = remaining
                        .max_checks
                        .checked_sub(1)
                        .ok_or(ImplementationSearchError::LimitExceeded)?;
                    available.push(bound);
                }
            }
            // Compare generations in the same order. A parent permutation
            // must not consume another full round of the expansion budget.
            available.sort_unstable();
            available.dedup();
        }
        // The right-hand side of one equation can depend on a sibling
        // discovered on a different receiver. Read an immutable generation
        // and publish a complete new one. Never select a partial diamond.
        for _ in 0..remaining.max_depth {
            observe::count("sema.refinement_rounds", 1);
            let search = ImplementationSearchContext {
                assumptions: &current,
                limits: remaining,
                cancel,
            };
            let mut root = RootSearch::new(self, search)?;
            let next = self.refine_scope(search, &mut root)?;
            if current == next {
                return Ok(current);
            }
            remaining.max_checks -= root.cost().checks_used;
            current = next;
        }
        Err(ImplementationSearchError::LimitExceeded)
    }

    fn refine_scope(
        &self,
        search: ImplementationSearchContext<'_>,
        root: &mut RootSearch<'_, '_, '_>,
    ) -> Result<GenericBounds, ImplementationSearchError> {
        let mut next = GenericBounds::default();
        for (receiver, requirements) in search.assumptions {
            let equivalent = if receiver.contains_projection() {
                let normalized = root
                    .normalize(receiver, BoundCheck::VerifyBounds)?
                    .into_type(receiver);
                // Only transfer assumptions to an equal symbolic subject.
                // A concrete predicate must be proved from implementations.
                (normalized != *receiver
                    && !normalized.is_concrete()
                    && !normalized.is_unresolved())
                .then_some(normalized)
            } else {
                None
            };
            for original in requirements {
                observe::count("sema.requirement_attempts", 1);
                root.charge_requirement()?;
                let mut applied = original.clone();
                if original
                    .arguments
                    .iter()
                    .chain(original.associated_types.values())
                    .any(Ty::contains_projection)
                {
                    let ty = Ty::interface(original.clone());
                    let normalized = root
                        .normalize(&ty, BoundCheck::VerifyBounds)?
                        .into_type(&ty);
                    // A temporary conflict can disappear when both parent
                    // outputs reduce in the next generation. Keep both facts.
                    if !normalized.has_error()
                        && let TyKind::Trait(resolved) = normalized.into_kind()
                    {
                        applied = resolved;
                    }
                }
                if let Some(refined) =
                    self.derive_siblings(&applied, receiver, root, search.cancel)?
                {
                    self.retain_sibling_bounds(receiver, &applied, &refined, search, &mut next)?;
                    applied = refined;
                }
                if let Some(subject) = &equivalent {
                    next.entry(subject.clone())
                        .or_default()
                        .push(applied.clone());
                }
                next.entry(receiver.clone()).or_default().push(applied);
            }
        }
        for applications in next.values_mut() {
            *applications =
                merge(mem::take(applications), search.cancel).map_err(refinement_error)?;
            applications.sort_unstable();
        }
        Ok(next)
    }

    // If F::Element becomes R::Value, its declaration and where clauses
    // still hold on that exact symbolic subject in this proof scope.
    fn retain_sibling_bounds(
        &self,
        receiver: &Ty,
        bound: &NominalTy,
        refined: &NominalTy,
        search: ImplementationSearchContext<'_>,
        checked: &mut GenericBounds,
    ) -> Result<(), ImplementationSearchError> {
        for (member, value) in &refined.associated_types {
            if value.is_concrete() || bound.associated_types.contains_key(member) {
                continue;
            }
            let original = Ty::new(TyKind::Projection {
                receiver: Box::new(receiver.clone()),
                interface: Box::new(bound.clone()),
                member: member.clone(),
                arguments: vec![],
            });
            let constraints =
                self.assumed_interfaces(&original, search.assumptions, search.cancel)?;
            if !constraints.is_empty() {
                checked
                    .entry(value.clone())
                    .or_default()
                    .extend(constraints);
            }
        }
        Ok(())
    }

    // Parent outputs may project through different input types. Compare
    // them only after resolving those projections in the caller's scope.
    pub(super) fn checked_refinements(
        &self,
        mut applications: Vec<NominalTy>,
        search: ImplementationSearchContext<'_>,
    ) -> Result<Vec<NominalTy>, ImplementationSearchError> {
        for application in &mut applications {
            if application
                .arguments
                .iter()
                .chain(application.associated_types.values())
                .any(Ty::contains_projection)
            {
                let normalized =
                    self.normalize_application(&Ty::interface(application.clone()), search)?;
                if let TyKind::Trait(resolved) = normalized.into_kind() {
                    *application = resolved;
                }
            }
        }
        merge(applications, search.cancel).map_err(refinement_error)
    }

    // For `type Reader: Read<Value = Self::Element>` and `Reader = R`,
    // the missing Element is exactly <R as Read>::Value. Proving the
    // resulting Read constraint on R is still mandatory. Keep the declared
    // application unchanged for dynamic completeness and exported contracts.
    pub(crate) fn refine_siblings(
        &self,
        bound: &NominalTy,
        receiver: &Ty,
        search: ImplementationSearchContext<'_>,
    ) -> Result<Option<NominalTy>, ImplementationSearchError> {
        self.derive_siblings(
            bound,
            receiver,
            &mut RootSearch::new(self, search)?,
            search.cancel,
        )
    }

    fn derive_siblings(
        &self,
        bound: &NominalTy,
        receiver: &Ty,
        root: &mut RootSearch<'_, '_, '_>,
        cancel: &CancellationToken,
    ) -> Result<Option<NominalTy>, ImplementationSearchError> {
        if bound.associated_types.is_empty() || bound.is_unresolved() {
            return Ok(None);
        }
        let Some(contract) = self.trait_(&bound.declaration) else {
            return Ok(None);
        };
        if bound.associated_types.len() >= contract.associated_types.len() {
            return Ok(None);
        }
        let mut refined = None;
        for (member, actual) in &bound.associated_types {
            for constraint in contract.associated_types.get(member).into_iter().flatten() {
                root.charge_requirement()?;
                for (output, value) in &constraint.associated_types {
                    let Some(sibling) = direct_sibling(
                        &contract.id,
                        contract
                            .generic_params
                            .iter()
                            .map(NamedGenericParam::as_type),
                        value,
                    ) else {
                        continue;
                    };
                    if bound.associated_types.contains_key(sibling) || constraint.is_unresolved() {
                        continue;
                    }
                    let projection =
                        output_projection(bound, receiver, constraint, actual, output, cancel)
                            .map_err(refinement_error)?;
                    let ty = root
                        .normalize(&projection, BoundCheck::VerifyBounds)?
                        .into_type(&projection);
                    if ty.is_unresolved() {
                        continue;
                    }
                    let target = refined.get_or_insert_with(|| bound.clone());
                    // Every written constraint is checked against this same
                    // witness, including a second equation for this sibling.
                    target.associated_types.entry(sibling.clone()).or_insert(ty);
                    check_refinement(target, cancel).map_err(refinement_error)?;
                }
            }
        }
        Ok(refined)
    }
}
