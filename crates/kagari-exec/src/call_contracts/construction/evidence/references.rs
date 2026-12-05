//! Identity remapping of construction capabilities and selected dependencies.
use crate::call_contracts::construction::evidence::{
    ConstructionRequirement, ConstructionSelection, ConstructionWitness,
};
use crate::exec_types::named::correspondence::normalization::{
    DefinitionNormalization, NormalizeDefinitions, map_sequence,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
    },
};

impl NormalizeDefinitions for ConstructionRequirement {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        mapper.check()?;
        Ok(Self {
            receiver: self.receiver.normalize_definitions(mapper)?,
            interface: self.interface.normalize_definitions(mapper)?,
        })
    }
}

impl DefinitionReferences for ConstructionRequirement {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        self.receiver.visit_definition_ids(visit, cancel)?;
        self.interface.visit_definition_ids(visit, cancel)
    }
}

impl NormalizeDefinitions for ConstructionWitness {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        mapper.check()?;
        self.check_shape(mapper.cancellation())?;
        Ok(Self {
            requirement: self.requirement.normalize_definitions(mapper)?,
            selection: match &self.selection {
                ConstructionSelection::Declared {
                    implementation,
                    operations,
                    constructions,
                } => ConstructionSelection::Declared {
                    implementation: implementation.normalize_definitions(mapper)?,
                    operations: map_sequence(operations, |child| {
                        child.normalize_definitions(mapper)
                    })?,
                    constructions: map_sequence(constructions, |child| {
                        child.normalize_definitions(mapper)
                    })?,
                },
                ConstructionSelection::Interface => ConstructionSelection::Interface,
                ConstructionSelection::Forward => ConstructionSelection::Forward,
            },
        })
    }
}

impl DefinitionReferences for ConstructionWitness {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        self.check_shape(cancel)?;
        let mut pending = vec![self];
        while let Some(witness) = pending.pop() {
            check_cancel(cancel)?;
            witness.requirement.visit_definition_ids(visit, cancel)?;
            if let ConstructionSelection::Declared {
                implementation,
                operations,
                constructions,
            } = &witness.selection
            {
                implementation.visit_definition_ids(visit, cancel)?;
                for operation in operations {
                    operation.visit_definition_ids(visit, cancel)?;
                }
                pending.extend(constructions.iter().rev());
            }
        }
        Ok(())
    }
}
