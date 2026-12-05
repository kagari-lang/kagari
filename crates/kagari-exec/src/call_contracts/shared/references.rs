//! Identity traversal of the owning ABI records.
use crate::call_contracts::shared::SharedCall;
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

impl NormalizeDefinitions for SharedCall {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        mapper.check()?;
        Ok(SharedCall {
            constructions: self
                .constructions
                .iter()
                .map(|value| value.normalize_definitions(mapper))
                .collect::<Result<_, _>>()?,
            receiver_access: self.receiver_access,
            instance: self.instance.normalize_definitions(mapper)?,
            implementation: self.implementation.normalize_definitions(mapper)?,
            arguments: map_sequence(&self.arguments, |value| {
                (value).normalize_definitions(mapper)
            })?,
            signature: self.signature.normalize_definitions(mapper)?,
            operations: map_sequence(&self.operations, |value| {
                (value).normalize_definitions(mapper)
            })?,
        })
    }
}

impl DefinitionReferences for SharedCall {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        for construction in &self.constructions {
            construction.visit_definition_ids(visit, cancel)?;
        }
        self.instance.visit_definition_ids(visit, cancel)?;
        self.implementation.visit_definition_ids(visit, cancel)?;
        for value0 in &self.arguments {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        self.signature.visit_definition_ids(visit, cancel)?;
        for value0 in &self.operations {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        Ok(())
    }
}
