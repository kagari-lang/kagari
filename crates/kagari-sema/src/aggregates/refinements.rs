//! Static trait assumptions for a single proof scope. Parent paths and
//! sibling equalities are combined here, after declaration resolution and
//! before body checking or instance selection. Exported bounds stay intact.
use crate::{
    aggregates::{
        CatalogView,
        implementations::{
            ImplementationSearchContext, ImplementationSearchError, ImplementationSearchLimits,
        },
        traits::TraitSignature,
    },
    typeck::GenericBounds,
    types::NamedGenericParam,
};
use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
use kagari_hir::collections::HashMap;
use kagari_types::ty::{
    NominalTy, Ty, TyKind,
    substitution::{TypeSubstitution, TypeTransformError},
};
use std::mem;

/// Static lookup identifies a parent by declaration and inputs. Compatible
/// paths refine one candidate. Keep incompatible outputs as distinct
/// candidates so no traversal order can authorize an ambiguous operation.
/// Dynamic admission still checks every written parent independently.
pub(crate) fn merge_refinements(
    applications: Vec<NominalTy>,
    cancel: &CancellationToken,
) -> Result<Vec<NominalTy>, ImplementationSearchError> {
    if applications.len() < 2 {
        return Ok(applications);
    }
    let mut positions = HashMap::default();
    let mut merged: Vec<NominalTy> = Vec::new();
    for application in applications {
        cancel
            .check()
            .map_err(|_| ImplementationSearchError::Cancelled)?;
        let key = (
            application.declaration.clone(),
            application.arguments.clone(),
        );
        let index = *positions.entry(key).or_insert(merged.len());
        let Some(selected) = merged.get_mut(index) else {
            merged.push(application);
            continue;
        };
        if application.associated_types.iter().any(|(member, value)| {
            selected
                .associated_types
                .get(member)
                .is_some_and(|old| old != value)
        }) {
            merged.push(application);
        } else {
            let prior = selected.associated_types.len();
            selected
                .associated_types
                .extend(application.associated_types);
            if selected.associated_types.len() > prior {
                check_refinement(selected, cancel)?;
            }
        }
    }
    Ok(merged)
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
        let mut result = bounds.clone();
        for (receiver, constraints) in bounds {
            for interface in constraints {
                for bound in self.trait_closure(interface, receiver, cancel)? {
                    let available = result.entry(receiver.clone()).or_default();
                    if !available.contains(&bound) {
                        available.push(bound);
                    }
                }
            }
        }
        // Resolve every consequence under the same assumptions. Neither
        // declaration order nor map iteration can supply another premise.
        let search = ImplementationSearchContext {
            assumptions: &result,
            limits: ImplementationSearchLimits {
                max_checks: 4096,
                max_depth: 64,
            },
            cancel,
        };
        let mut checked = GenericBounds::default();
        for (receiver, constraints) in &result {
            let mut applied_bounds = Vec::with_capacity(constraints.len());
            for bound in constraints {
                let applied = if let Some(refined) =
                    self.refine_siblings(bound, receiver, search)?
                {
                    self.retain_sibling_bounds(receiver, bound, &refined, search, &mut checked)?;
                    refined
                } else {
                    bound.clone()
                };
                applied_bounds.push(applied);
            }
            checked
                .entry(receiver.clone())
                .or_default()
                .extend(applied_bounds);
        }
        for applications in checked.values_mut() {
            *applications = self.checked_refinements(mem::take(applications), search)?;
        }
        Ok(checked)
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
        merge_refinements(applications, search.cancel)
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
                search
                    .cancel
                    .check()
                    .map_err(|_| ImplementationSearchError::Cancelled)?;
                for (output, value) in &constraint.associated_types {
                    let Some(sibling) = direct_sibling(contract, value) else {
                        continue;
                    };
                    if bound.associated_types.contains_key(sibling) || constraint.is_unresolved() {
                        continue;
                    }
                    let projection = output_projection(
                        bound,
                        receiver,
                        constraint,
                        actual,
                        output,
                        search.cancel,
                    )?;
                    let ty = self.normalize_application(&projection, search)?;
                    let target = refined.get_or_insert_with(|| bound.clone());
                    // Every written constraint is checked against this same
                    // witness, including a second equation for this sibling.
                    target.associated_types.entry(sibling.clone()).or_insert(ty);
                    check_refinement(target, search.cancel)?;
                }
            }
        }
        Ok(refined)
    }
}

// Inspect the declaration before substitution. A parameter or another
// receiver that happens to become Self cannot establish this equation.
fn direct_sibling<'a>(contract: &TraitSignature, value: &'a Ty) -> Option<&'a DefinitionId> {
    let TyKind::Projection {
        receiver,
        interface,
        member,
        arguments,
    } = value.kind()
    else {
        return None;
    };
    (matches!(receiver.kind(), TyKind::SelfType(id) if id == &contract.id)
        && interface.declaration == contract.id
        && interface.associated_types.is_empty()
        && interface.arguments.iter().cloned().eq(contract
            .generic_params
            .iter()
            .map(NamedGenericParam::as_type))
        && arguments.is_empty())
    .then_some(member)
}

// Only the inputs identify the projected application. Including the
// equality being proved in the request would supply its own answer.
fn output_projection(
    bound: &NominalTy,
    receiver: &Ty,
    constraint: &NominalTy,
    actual: &Ty,
    output: &DefinitionId,
    cancel: &CancellationToken,
) -> Result<Ty, ImplementationSearchError> {
    let mut substitution = TypeSubstitution::for_owner(&bound.declaration, &bound.arguments);
    substitution.bind_receiver(&bound.declaration, receiver);
    let inputs = NominalTy {
        declaration: constraint.declaration.clone(),
        arguments: constraint.arguments.clone(),
        associated_types: Default::default(),
    };
    let inputs = substitution
        .apply_nominal(&inputs, cancel)
        .map_err(|e| match e {
            TypeTransformError::Cancelled => ImplementationSearchError::Cancelled,
            _ => ImplementationSearchError::LimitExceeded,
        })?;
    Ok(Ty::new(TyKind::Projection {
        receiver: Box::new(actual.clone()),
        interface: Box::new(inputs),
        member: output.clone(),
        arguments: vec![],
    }))
}

fn check_refinement(
    application: &NominalTy,
    cancel: &CancellationToken,
) -> Result<(), ImplementationSearchError> {
    if !application.is_unresolved() && !application.within_wire_limits(cancel) {
        cancel
            .check()
            .map_err(|_| ImplementationSearchError::Cancelled)?;
        return Err(ImplementationSearchError::LimitExceeded);
    }
    Ok(())
}
