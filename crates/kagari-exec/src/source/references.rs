//! Explicit identity traversal; source offsets and document slots are never definition IDs.
use crate::exec_types::named::correspondence::normalization::{
    DefinitionNormalization, NormalizeDefinitions, map_sequence,
};
use crate::source::{AuthoredDeclaration, manifest::SourceManifest};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
    },
};

impl DefinitionReferences for SourceManifest {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        self.validate_limits(cancel)?;
        for declaration in &self.declarations {
            check_cancel(cancel)?;
            visit(&declaration.declaration)?;
        }
        Ok(())
    }
}

impl NormalizeDefinitions for SourceManifest {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        self.validate_limits(mapper.cancellation())?;
        Ok(Self {
            documents: self.documents.clone(),
            declarations: map_sequence(&self.declarations, |record| {
                Ok(AuthoredDeclaration {
                    declaration: mapper.reference(&record.declaration)?,
                    ..record.clone()
                })
            })?,
        })
    }
}
