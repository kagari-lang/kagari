//! Identity traversal of the owning ABI records.
use crate::call_contracts::{
    evidence::EvidenceRef,
    witness::{OperationWitness, SharedMethodWitness},
};
use crate::exec_types::named::correspondence::normalization::{
    DefinitionNormalization, NormalizeDefinitions,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
    },
};

impl NormalizeDefinitions for OperationWitness {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        mapper.check()?;
        EvidenceRef::Operation(self).check_shape(mapper.cancellation())?;
        Ok(match self {
            Self::SharedAdapter(adapter) => {
                OperationWitness::SharedAdapter(Box::new(adapter.normalize_definitions(mapper)?))
            }
            Self::Selected(field0) => OperationWitness::Selected(Box::new(
                ((field0).as_ref()).normalize_definitions(mapper)?,
            )),
            Self::SharedMethod(field0) => OperationWitness::SharedMethod(Box::new(
                ((field0).as_ref()).normalize_definitions(mapper)?,
            )),
            Self::Forward(field0) => OperationWitness::Forward(Box::new(
                ((field0).as_ref()).normalize_definitions(mapper)?,
            )),
        })
    }
}

impl DefinitionReferences for OperationWitness {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        EvidenceRef::Operation(self).check_shape(cancel)?;
        match self {
            Self::SharedAdapter(adapter) => adapter.visit_definition_ids(visit, cancel)?,
            Self::Selected(field0) => {
                ((field0).as_ref()).visit_definition_ids(visit, cancel)?;
            }
            Self::SharedMethod(field0) => {
                ((field0).as_ref()).visit_definition_ids(visit, cancel)?;
            }
            Self::Forward(field0) => {
                ((field0).as_ref()).visit_definition_ids(visit, cancel)?;
            }
        }
        Ok(())
    }
}

impl NormalizeDefinitions for SharedMethodWitness {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        mapper.check()?;
        Ok(SharedMethodWitness {
            constructions: self
                .constructions
                .iter()
                .map(|value| value.normalize_definitions(mapper))
                .collect::<Result<_, _>>()?,
            requirement: self.requirement.normalize_definitions(mapper)?,
            implementation: self.implementation.normalize_definitions(mapper)?,
            operations: self
                .operations
                .iter()
                .map(|operation| operation.normalize_definitions(mapper))
                .collect::<Result<_, _>>()?,
        })
    }
}

impl DefinitionReferences for SharedMethodWitness {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        for construction in &self.constructions {
            construction.visit_definition_ids(visit, cancel)?;
        }
        self.requirement.visit_definition_ids(visit, cancel)?;
        self.implementation.visit_definition_ids(visit, cancel)?;
        for operation in &self.operations {
            operation.visit_definition_ids(visit, cancel)?;
        }
        Ok(())
    }
}
