//! Source addresses are retained verbatim when declaration records are remapped.
use crate::imports::SourceDeclRef;
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        mapping::{DefinitionMapper, DefinitionMappingError, check_cancel},
        scoped::{DefinitionReferences, RemapDefinitions},
        table::DefinitionId,
    },
};

impl RemapDefinitions for SourceDeclRef {
    fn remap_definitions(
        &self,
        mapper: &mut DefinitionMapper<'_>,
    ) -> Result<Self, DefinitionMappingError> {
        check_cancel(mapper.cancellation())?;
        Ok(*self)
    }
}

impl DefinitionReferences for SourceDeclRef {
    fn visit_definition_ids(
        &self,
        _: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionMappingError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionMappingError> {
        check_cancel(cancel)
    }
}
