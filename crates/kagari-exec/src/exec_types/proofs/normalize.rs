use crate::{
    declarations::TraitDef,
    exec_types::proofs::{
        Budget, ProofCatalog, satisfies, search::Search, validate_reference_shape,
    },
    protocol_exec::primitive as intrinsic,
};
use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
use kagari_types::{
    language::Protocol,
    ty::{
        GenericBound, NominalTy, Ty, TyKind, inheritance,
        matching::applied_output,
        substitution::{TypeTransformError, normalize_projections},
    },
};
use std::cell::RefCell;

impl ProofCatalog<'_> {
    pub fn normalize(&self, ty: &Ty, cancel: &CancellationToken) -> Result<Ty, TypeTransformError> {
        validate_reference_shape(ty, cancel)?;
        self.normalize_with(ty, &[], &mut Search::default(), &Budget::new(cancel), 0)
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
                    if Protocol::from_definition(&interface.declaration) == Some(Protocol::Iterable)
                        && let Some(required) = intrinsic::identity_iterator(interface, receiver)
                        && self.prove(
                            &required,
                            receiver,
                            assumptions,
                            *search.borrow_mut(),
                            budget,
                            depth + 1,
                        )?
                    {
                        if *member == self.associated(interface.declaration.clone(), "Iter")? {
                            return Ok(Some(receiver.clone()));
                        }
                        if *member == self.associated(interface.declaration.clone(), "Item")? {
                            return Ok(Some(Ty::new(TyKind::Projection {
                                receiver: Box::new(receiver.clone()),
                                member: self.associated(required.declaration.clone(), "Item")?,
                                interface: Box::new(required),
                                arguments: vec![],
                            })));
                        }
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
                    if let TyKind::Trait(view) = receiver.kind() {
                        return Ok(inheritance::interface_views(
                            view,
                            receiver,
                            budget.cancel,
                            &|id| self.trait_contract(id).map(TraitDef::ancestry),
                        )?
                        .into_iter()
                        .find(|parent| satisfies(parent, interface))
                        .and_then(|parent| parent.associated_types.get(member).cloned()));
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
                    selected.table.families(),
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
