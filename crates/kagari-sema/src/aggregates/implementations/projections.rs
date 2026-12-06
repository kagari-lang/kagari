//! Projection equality during exact search uses only caller evidence or applicable impls.

use super::{ImplementationSearchError, ImplementationSignature, SearchBudget};
use crate::{
    aggregates::AggregateCatalog,
    language::semantics as traits,
    types::{TyExt, TypeSubstitution},
};
use kagari_base::identity::definition::DefinitionId;
use kagari_hir::collections::HashSet;
use kagari_types::{
    language::Protocol,
    ty::{NominalTy, Ty, TyKind},
};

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

impl AggregateCatalog {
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

    pub(super) fn normalize_for_search(
        &self,
        ty: &Ty,
        visiting: &mut HashSet<(NominalTy, Ty)>,
        budget: &mut SearchBudget<'_>,
    ) -> Result<Ty, ImplementationSearchError> {
        if !ty.contains_projection() {
            return Ok(ty.clone());
        }
        budget.check_candidate()?;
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
                Some(_) => Ok(Ty::error()),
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
            let known = interface
                .associated_types
                .get(member)
                .cloned()
                .or_else(|| {
                    budget
                        .assumptions
                        .get(receiver.as_ref())?
                        .iter()
                        .filter(|bound| bound.satisfies(interface))
                        .find_map(|bound| bound.associated_types.get(member).cloned())
                })
                .or_else(|| self.primitive_projection(interface, receiver, member));
            if let Some(output) = known {
                // A reflexive caller equality names the symbolic projection itself.
                return Ok((output != *ty).then_some(output));
            }
            if let TyKind::Trait(view) = receiver.as_ref().kind() {
                return Ok(self
                    .interface_closure(view, receiver, budget.cancel)?
                    .into_iter()
                    .find(|parent| parent.satisfies(interface))
                    .and_then(|parent| parent.associated_types.get(member).cloned()));
            }
        }
        let applications = self.explicit_applications(interface, receiver, visiting, budget)?;
        match applications.as_slice() {
            [(implementation, substitution)] => {
                Ok(implementation.project(member, arguments, substitution))
            }
            [] if arguments.is_empty()
                && let Some(iterator) = traits::iterator_requirement(self, interface, receiver)
                && self.assumed_or_declared(&iterator, receiver, visiting, budget)? =>
            {
                let assumptions = [(receiver.as_ref().clone(), vec![iterator])]
                    .into_iter()
                    .collect();
                Ok(traits::assumed_iteration_outputs(
                    Protocol::Iterable,
                    receiver,
                    self,
                    &assumptions,
                )
                .and_then(|outputs| outputs.get(member).cloned()))
            }
            [] => Ok(None),
            _ => Ok(Some(Ty::error())),
        }
    }
}
