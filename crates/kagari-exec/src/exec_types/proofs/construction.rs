//! Exact implementation admission for method-independent construction evidence.
use crate::{
    call_contracts::construction::{
        evidence::{ConstructionRequirement, ConstructionSelection, ConstructionWitness},
        requirements::constructions_valid,
    },
    call_contracts::witness::operations_valid,
    exec_types::{
        InterfaceTable, InterfaceTableApplication,
        proofs::{Budget, ProofCatalog, search::Search},
    },
};
use kagari_base::cancellation::CancellationToken;
use kagari_types::ty::{
    GenericBound, GenericParam, Ty, TyKind,
    substitution::{TypeSubstitution, TypeTransformError},
    validation::types_in_scope,
};

impl ProofCatalog<'_> {
    /// Resolve a closed construction's receiver and implemented view in this
    /// dependency scope. The caller admits the exact table and independently
    /// checks the required bounds. No method bodies need to be instantiated.
    pub fn applied_interface_types(
        &self,
        table: &InterfaceTable,
        arguments: &[Ty],
        cancel: &CancellationToken,
    ) -> Result<(Ty, Ty), TypeTransformError> {
        if arguments.len() != table.generic_params.len() || !types_in_scope(arguments, &[], cancel)
        {
            cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
            return Err(TypeTransformError::InvalidContract);
        }
        let mut substitution = TypeSubstitution::default();
        for (parameter, argument) in table.generic_params.iter().zip(arguments) {
            substitution.bind(&parameter.owner, parameter.position, argument);
        }
        let apply = |ty: &Ty| {
            let mut ty = substitution.apply(ty, cancel)?;
            if ty.contains_projection() {
                ty = self.normalize(&ty, cancel)?;
            }
            ty.is_concrete()
                .then_some(ty)
                .ok_or(TypeTransformError::InvalidContract)
        };
        Ok((apply(&table.for_type)?, apply(&table.trait_type)?))
    }

    pub(crate) fn construction_matches(
        &self,
        witness: &ConstructionWitness,
        parameters: &[GenericParam],
        assumptions: &[GenericBound],
        cancel: &CancellationToken,
    ) -> Result<bool, TypeTransformError> {
        let ConstructionSelection::Declared {
            implementation,
            operations,
            constructions,
        } = &witness.selection
        else {
            return Ok(false);
        };
        let Some(bounds) = self.selected_construction_bounds(
            &witness.requirement,
            implementation,
            assumptions,
            cancel,
        )?
        else {
            return Ok(false);
        };
        if !constructions_valid(
            constructions,
            &bounds,
            self,
            parameters,
            assumptions,
            cancel,
        )? {
            return Ok(false);
        }
        operations_valid(operations, constructions, &bounds, self, cancel)
    }

    pub(super) fn selected_construction_bounds(
        &self,
        requirement: &ConstructionRequirement,
        implementation: &InterfaceTableApplication,
        assumptions: &[GenericBound],
        cancel: &CancellationToken,
    ) -> Result<Option<Vec<GenericBound>>, TypeTransformError> {
        cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
        let candidates = if implementation.key.is_bridge() {
            &self.construction_bridges
        } else {
            &self.implementations
        };
        let Some(table) = candidates
            .iter()
            .find(|table| table.key == implementation.key)
        else {
            return Ok(None);
        };
        if table.generic_params.len() != implementation.arguments.len() {
            return Ok(None);
        }
        let Some(interface) = table.interface() else {
            return Ok(None);
        };
        let mut substitution = TypeSubstitution::default();
        for (parameter, argument) in table.generic_params.iter().zip(&implementation.arguments) {
            substitution.bind(&parameter.owner, parameter.position, argument);
        }
        if self.normalize(&substitution.apply(&table.for_type, cancel)?, cancel)?
            != requirement.receiver
        {
            return Ok(None);
        }
        let TyKind::Trait(interface) = self
            .normalize(
                &Ty::interface(substitution.apply_nominal(interface, cancel)?),
                cancel,
            )?
            .into_kind()
        else {
            return Ok(None);
        };
        if table.key.is_bridge()
            && !self.holds(&interface, &requirement.receiver, assumptions, cancel)?
        {
            return Ok(None);
        }
        if self
            .matching_view(
                self.ancestry(&interface, &requirement.receiver, cancel)?,
                &requirement.interface,
                assumptions,
                &mut Search::default(),
                &Budget::new(cancel),
                0,
            )?
            .is_none()
        {
            return Ok(None);
        }
        let bounds = substitution.apply_bounds(&table.bounds, cancel)?;
        for bound in &bounds {
            if !self.constraints_hold(&bound.ty, &bound.constraints, assumptions, cancel)? {
                return Ok(None);
            }
        }
        Ok(Some(bounds))
    }
}

#[cfg(test)]
mod tests;
