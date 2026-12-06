//! Exact implementation admission for method-independent construction evidence.
use crate::{
    call_contracts::{
        construction::{
            evidence::{ConstructionRequirement, ConstructionSelection, ConstructionWitness},
            requirements::constructions_valid,
        },
        witness::required_operations,
    },
    declarations::TraitDef,
    exec_types::{
        InterfaceTableApplication,
        proofs::{ProofCatalog, satisfies},
    },
    native_import::callables::normalize_requirement,
};
use kagari_base::cancellation::CancellationToken;
use kagari_types::ty::{
    GenericBound, GenericParam, Ty, TyKind,
    inheritance::interface_upcast_targets,
    substitution::{TypeSubstitution, TypeTransformError},
};

impl ProofCatalog<'_> {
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
        let required = required_operations(&bounds, &|id| self.trait_contract(id), cancel)?
            .iter()
            .map(|required| normalize_requirement(required, self, cancel))
            .collect::<Result<Vec<_>, _>>()?;
        if required.len() != operations.len()
            || required.iter().any(|required| {
                operations
                    .iter()
                    .filter(|operation| operation.requirement() == required)
                    .count()
                    != 1
            })
        {
            return Ok(false);
        }
        for operation in operations {
            if !operation.valid(self, parameters, assumptions, cancel)? {
                return Ok(false);
            }
        }
        constructions_valid(
            constructions,
            &bounds,
            self,
            parameters,
            assumptions,
            cancel,
        )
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
            .find(|table| table.matches_key(&implementation.key))
        else {
            return Ok(None);
        };
        if table.parameters().len() != implementation.arguments.len() {
            return Ok(None);
        }
        let Some(interface) = table.interface() else {
            return Ok(None);
        };
        let mut substitution = TypeSubstitution::default();
        for (parameter, argument) in table.parameters().iter().zip(&implementation.arguments) {
            substitution.bind(&parameter.owner, parameter.position, argument);
        }
        if self.normalize(&substitution.apply(table.receiver(), cancel)?, cancel)?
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
        if table.is_bridge()
            && !self.holds(&interface, &requirement.receiver, assumptions, cancel)?
        {
            return Ok(None);
        }
        let views = interface_upcast_targets(&interface, &requirement.receiver, cancel, &|id| {
            self.trait_contract(id).map(TraitDef::ancestry)
        })?;
        if !views
            .iter()
            .any(|view| satisfies(view, &requirement.interface))
        {
            return Ok(None);
        }
        let bounds = substitution.apply_bounds(table.bounds(), cancel)?;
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
