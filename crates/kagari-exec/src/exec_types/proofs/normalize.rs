use crate::{
    exec_types::proofs::{
        Budget, ProofCatalog, satisfies, search::Search, validate_reference_shape,
    },
    protocol_exec::primitive as intrinsic,
};
use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
use kagari_types::ty::{
    GenericBound, NominalTy, Ty, TyKind,
    matching::applied_output,
    substitution::{TypeTransformError, normalize_projections},
};
use std::cell::RefCell;

impl ProofCatalog<'_> {
    pub fn normalize(&self, ty: &Ty, cancel: &CancellationToken) -> Result<Ty, TypeTransformError> {
        validate_reference_shape(ty, cancel)?;
        self.normalize_with(ty, &[], &mut Search::default(), &Budget::new(cancel), 0)
    }

    /// Match a parent under the active proof and depth budgets. Starting a
    /// fresh normalization root here would let cyclic requirements escape them.
    pub(super) fn matching_view(
        &self,
        views: Vec<NominalTy>,
        required: &NominalTy,
        assumptions: &[GenericBound],
        search: &mut Search,
        budget: &Budget<'_>,
        depth: usize,
    ) -> Result<Option<NominalTy>, TypeTransformError> {
        for view in views {
            budget.step(depth)?;
            if view.declaration != required.declaration {
                continue;
            }
            let mut applied = view;
            if applied
                .arguments
                .iter()
                .chain(applied.associated_types.values())
                .any(Ty::contains_projection)
            {
                let TyKind::Trait(resolved) = self
                    .normalize_with(
                        &Ty::interface(applied),
                        assumptions,
                        search,
                        budget,
                        depth + 1,
                    )?
                    .into_kind()
                else {
                    return Err(TypeTransformError::InvalidContract);
                };
                applied = resolved;
            }
            if satisfies(&applied, required) {
                return Ok(Some(applied));
            }
        }
        Ok(None)
    }

    pub(super) fn normalize_with(
        &self,
        ty: &Ty,
        assumptions: &[GenericBound],
        search: &mut Search,
        budget: &Budget<'_>,
        depth: usize,
    ) -> Result<Ty, TypeTransformError> {
        budget.step(depth)?;
        // Nested lookups must see the active proof stack, even through the
        // transform's shared callback. Each lookup reborrows it synchronously.
        let search = RefCell::new(search);
        normalize_projections(
            ty,
            &|interface, receiver, member, arguments| {
                budget.step(depth)?;
                if arguments.is_empty() {
                    if let Some(output) =
                        intrinsic::associated_output(interface, receiver, member, budget.cancel)?
                    {
                        return Ok(Some(output));
                    }

                    if let Some(output) = self.assumed_output(
                        interface,
                        receiver,
                        member,
                        assumptions,
                        budget,
                        depth,
                    )? {
                        return Ok(Some(output));
                    }
                    if let TyKind::Trait(view) = receiver.kind()
                        && let Some(output) = self
                            .matching_view(
                                self.ancestry(view, receiver, budget.cancel)?,
                                interface,
                                assumptions,
                                *search.borrow_mut(),
                                budget,
                                depth,
                            )?
                            .and_then(|parent| parent.associated_types.get(member).cloned())
                    {
                        return Ok(Some(output));
                    }
                }
                let applications = self.explicit_applications(
                    interface,
                    receiver,
                    assumptions,
                    *search.borrow_mut(),
                    budget,
                    depth + 1,
                )?;
                let Ok([selected]) = <[_; 1]>::try_from(applications) else {
                    return Ok(None);
                };
                applied_output(
                    selected
                        .table
                        .interface()
                        .ok_or(TypeTransformError::InvalidContract)?,
                    &selected.table.associated_type_families,
                    selected.bindings,
                    member,
                    arguments,
                    budget.cancel,
                )
            },
            budget.cancel,
        )
    }

    pub(super) fn assumed_output(
        &self,
        interface: &NominalTy,
        receiver: &Ty,
        member: &DefinitionId,
        assumptions: &[GenericBound],
        budget: &Budget<'_>,
        depth: usize,
    ) -> Result<Option<Ty>, TypeTransformError> {
        let mut selected = None;
        for bound in assumptions.iter().filter(|bound| bound.ty == *receiver) {
            for available in &bound.constraints {
                budget.step(depth)?;
                for parent in self.ancestry(available, receiver, budget.cancel)? {
                    if satisfies(&parent, interface)
                        && let Some(value) = parent.associated_types.get(member)
                    {
                        if selected.as_ref().is_some_and(|old| old != value) {
                            return Err(TypeTransformError::InvalidContract);
                        }
                        selected = Some(value.clone());
                    }
                }
            }
        }
        Ok(selected.filter(|value| {
            let TyKind::Projection {
                receiver: owner,
                interface: view,
                member: output,
                arguments,
            } = value.kind()
            else {
                return true;
            };
            owner.as_ref() != receiver
                || view.as_ref() != interface
                || output != member
                || !arguments.is_empty()
        }))
    }
}
