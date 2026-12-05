//! Identity traversal of the owning ABI records.
use crate::exec_types::named::correspondence::normalization::{
    DefinitionNormalization, NormalizeDefinitions, map_entries,
};
use crate::slots::SemanticSlots;
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
    },
};

impl DefinitionReferences for SemanticSlots {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        if let Some(value0) = self.generic.as_ref() {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        if let Some(value0) = self.protocol_adapter.as_ref() {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        for value0 in self.params.values() {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        if let Some(value0) = self.result.as_ref() {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        for value0 in self.locals.values() {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        for value0 in self.registers.values() {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        Ok(())
    }
}

impl NormalizeDefinitions for SemanticSlots {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        mapper.check()?;
        Ok(SemanticSlots {
            generic: self
                .generic
                .as_ref()
                .map(|value| (value).normalize_definitions(mapper))
                .transpose()?,
            protocol_adapter: self
                .protocol_adapter
                .as_ref()
                .map(|value| (value).normalize_definitions(mapper))
                .transpose()?,
            params: map_entries(
                self.params.len(),
                self.params
                    .iter()
                    .map(|(key, value)| Ok((*(key), (value).normalize_definitions(mapper)?))),
            )?,
            result: self
                .result
                .as_ref()
                .map(|value| (value).normalize_definitions(mapper))
                .transpose()?,
            locals: map_entries(
                self.locals.len(),
                self.locals
                    .iter()
                    .map(|(key, value)| Ok((*(key), (value).normalize_definitions(mapper)?))),
            )?,
            registers: map_entries(
                self.registers.len(),
                self.registers
                    .iter()
                    .map(|(key, value)| Ok((*(key), (value).normalize_definitions(mapper)?))),
            )?,
        })
    }
}
