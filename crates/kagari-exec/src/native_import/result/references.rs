//! Identity traversal of the owning ABI records.
use crate::exec_types::named::correspondence::normalization::{
    DefinitionNormalization, NormalizeDefinitions,
};
use crate::native_import::result::NativeResultAdapter;
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
    },
};

impl NormalizeDefinitions for NativeResultAdapter {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        mapper.check()?;
        Ok(NativeResultAdapter {
            receiver: self.receiver.normalize_definitions(mapper)?,
            implementation: self.implementation.normalize_definitions(mapper)?,
        })
    }
}

impl DefinitionReferences for NativeResultAdapter {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        self.receiver.visit_definition_ids(visit, cancel)?;
        self.implementation.visit_definition_ids(visit, cancel)?;
        Ok(())
    }
}
