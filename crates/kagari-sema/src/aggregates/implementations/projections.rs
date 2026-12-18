//! Projection equality during exact search uses only caller evidence or applicable impls.

use super::{ImplementationSearchError, ImplementationSignature, SearchBudget};
use crate::{
    aggregates::CatalogView,
    language::semantics as traits,
    typeck::{associated, table::match_implementation},
    types::{TyExt, TypeSubstitution},
};
use kagari_base::identity::definition::DefinitionId;
use kagari_hir::collections::HashSet;
use kagari_types::ty::{NominalTy, Ty, TyKind};
use std::cell::Cell;

impl ImplementationSignature {
    pub(super) fn project(
        &self,
        member: &DefinitionId,
        arguments: &[Ty],
        substitution: &TypeSubstitution,
    ) -> Option<Ty> {
        if arguments.is_empty() {
            Some(
                self.trait_type
                    .associated_types
                    .get(member)?
                    .substitute(substitution),
            )
        } else {
            self.associated_type_families
                .get(member)?
                .apply(substitution, arguments)
        }
    }
}

impl CatalogView<'_> {
    pub(super) fn primitive_projection(
        &self,

        interface: &NominalTy,
        receiver: &Ty,
        member: &DefinitionId,
    ) -> Option<Ty> {
        if Some(member) == self.associated_member(&interface.declaration, "Output") {
            return traits::intrinsic_output(interface, receiver);
        }
        None
    }

    pub(super) fn normalize_header(
        &self,
        ty: &Ty,
        budget: &mut SearchBudget<'_>,
    ) -> Result<Ty, ImplementationSearchError> {
        if !ty.contains_projection() {
            return Ok(ty.clone());
        }
        let cancel = budget.cancel;
        let replay_safe = Cell::new(true);
        let normalized = associated::normalize(ty, &|interface, receiver, member, arguments| {
            cancel.check().ok()?;
            if receiver.is_unresolved() || interface.is_unresolved() {
                replay_safe.set(false);
            }
            if arguments.is_empty()
                && let Some(output) = self.primitive_projection(interface, receiver, member)
            {
                return Some(output);
            }

            if let TyKind::Trait(actual) = receiver.kind() {
                let closure = self
                    .trait_closure(actual, receiver, cancel)
                    .ok()
                    .or_else(|| {
                        // Declaration normalization historically keeps this projection
                        // symbolic on invalid ancestry; cancellation is checked below.
                        replay_safe.set(false);
                        None
                    })?;
                if let Some(parent) = closure
                    .into_iter()
                    .find(|parent| parent.satisfies(interface))
                {
                    if parent.is_unresolved() {
                        replay_safe.set(false);
                    }
                    if let Some(output) = parent.associated_types.get(member) {
                        return Some(output.clone());
                    }
                }
            }
            let mut matches = self
                .trait_implementations(&interface.declaration, Some(receiver), cancel)
                .map_while(Result::ok)
                .filter_map(|implementation| {
                    if implementation.trait_type.is_unresolved()
                        || implementation.for_type.is_unresolved()
                    {
                        replay_safe.set(false);
                    }
                    let substitution = match_implementation(
                        &implementation.trait_type,
                        interface,
                        &implementation.for_type,
                        receiver,
                        &implementation.generic_params,
                    )?;
                    let output = implementation.project(member, arguments, &substitution)?;
                    if output.is_unresolved() {
                        replay_safe.set(false);
                    }
                    Some(output)
                });
            let result = matches.next()?;
            // The declaration path leaves ambiguous projections symbolic.
            matches.next().is_none().then_some(result)
        });
        if normalized.recovered || !replay_safe.get() {
            budget.exclude_replay();
        }
        budget.check_cancel()?;
        Ok(normalized.ty)
    }

    pub(super) fn normalize_for_search(
        &self,
        ty: &Ty,
        visiting: &mut HashSet<(NominalTy, Ty)>,
        budget: &mut SearchBudget<'_>,
    ) -> Result<Ty, ImplementationSearchError> {
        budget.observe_type(ty);
        if !ty.contains_projection() {
            return Ok(ty.clone());
        }
        budget.charge_check()?;
        budget.nested(|budget| {
            let mut status = Ok(());
            let ty = ty.map_children(|child| {
                if status.is_err() {
                    return Ty::error();
                }
                match self.normalize_for_search(child, visiting, budget) {
                    Ok(child) => child,
                    Err(error) => {
                        status = Err(error);
                        Ty::error()
                    }
                }
            });
            status?;
            match self.projection_output(&ty, visiting, budget)? {
                Some(output) if output != ty => {
                    self.normalize_for_search(&output, visiting, budget)
                }
                Some(_) => {
                    budget.exclude_replay();
                    Ok(Ty::error())
                }
                None => Ok(ty),
            }
        })
    }

    fn projection_output(
        &self,
        ty: &Ty,
        visiting: &mut HashSet<(NominalTy, Ty)>,
        budget: &mut SearchBudget<'_>,
    ) -> Result<Option<Ty>, ImplementationSearchError> {
        let TyKind::Projection {
            receiver,
            interface,
            member,
            arguments,
        } = ty.kind()
        else {
            return Ok(None);
        };
        if arguments.is_empty() {
            let known = interface.associated_types.get(member).cloned().or_else(|| {
                let (bound, output) = budget
                    .assumptions
                    .get(receiver.as_ref())?
                    .iter()
                    .filter(|bound| bound.satisfies(interface))
                    .find_map(|bound| Some((bound, bound.associated_types.get(member)?)))?;
                budget.replay_safe &= !bound.is_unresolved();
                Some(output.clone())
            });
            let known = known.or_else(|| self.primitive_projection(interface, receiver, member));
            if let Some(output) = known {
                // A reflexive caller equality names the symbolic projection itself.
                return Ok((output != *ty).then_some(output));
            }
            // For a nested projection such as C::Iter::Item, the declaration
            // of C::Iter supplies the equality with the sibling C::Item.
            if matches!(receiver.kind(), TyKind::Projection { .. }) {
                let bounds =
                    self.assumed_interfaces(receiver, budget.assumptions, budget.cancel)?;
                let mut outputs = bounds
                    .iter()
                    .filter(|bound| bound.satisfies(interface))
                    .filter_map(|bound| bound.associated_types.get(member));
                if let Some(output) = outputs.next() {
                    budget.observe_type(output);
                    if outputs.any(|other| other != output) {
                        budget.exclude_replay();
                        return Ok(Some(Ty::error()));
                    }
                    return Ok((output != ty).then(|| output.clone()));
                }
            }
            if let TyKind::Trait(view) = receiver.as_ref().kind() {
                let parent = self
                    .trait_closure(view, receiver, budget.cancel)?
                    .into_iter()
                    .find(|parent| parent.satisfies(interface));
                if let Some(parent) = parent {
                    budget.observe_application(&parent);
                    return Ok(parent.associated_types.get(member).cloned());
                }
            }
        }
        let applications = self.explicit_applications(interface, receiver, visiting, budget)?;
        match applications.as_slice() {
            [(implementation, substitution)] => {
                Ok(implementation.project(member, arguments, substitution))
            }

            [] => Ok(None),
            _ => {
                budget.exclude_replay();
                Ok(Some(Ty::error()))
            }
        }
    }
}
