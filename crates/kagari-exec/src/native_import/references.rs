//! Identity traversal of the owning ABI records.
use crate::exec_types::named::correspondence::normalization::{
    DefinitionNormalization, NormalizeDefinitions, map_sequence,
};
use crate::native_import::NativeImport;
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
    },
};

impl NormalizeDefinitions for NativeImport {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        mapper.check()?;
        Ok(NativeImport {
            receiver_access: self.receiver_access,
            result_adapter: self
                .result_adapter
                .as_ref()
                .map(|value| (value).normalize_definitions(mapper))
                .transpose()?,
            generic: self
                .generic
                .as_ref()
                .map(|value| (value).normalize_definitions(mapper))
                .transpose()?,
            instance: self.instance.normalize_definitions(mapper)?,
            binding: mapper.reference(&self.binding)?,
            signature: self.signature.normalize_definitions(mapper)?,
            requirements: map_sequence(&self.requirements, |value| {
                (value).normalize_definitions(mapper)
            })?,
            callables: map_sequence(&self.callables, |value| {
                (value).normalize_definitions(mapper)
            })?,
        })
    }
}

impl DefinitionReferences for NativeImport {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        if let Some(value0) = self.result_adapter.as_ref() {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        if let Some(value0) = self.generic.as_ref() {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        self.instance.visit_definition_ids(visit, cancel)?;
        check_cancel(cancel)?;
        visit(&self.binding)?;
        self.signature.visit_definition_ids(visit, cancel)?;
        for value0 in &self.requirements {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        for value0 in &self.callables {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        Ok(())
    }
}
