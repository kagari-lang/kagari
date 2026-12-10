//! Explicit identity traversal; source offsets and document slots are never definition IDs.
use crate::exec_types::named::correspondence::normalization::{
    DefinitionNormalization, NormalizeDefinitions, map_sequence,
};
use crate::source::{
    AuthoredDeclaration, ExecutableSource, SourcePackage, manifest::SourceManifest,
};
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

impl DefinitionReferences for SourcePackage {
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
        for executable in &self.executables {
            executable.target.visit_definition_ids(visit, cancel)?;
            if let Some(authored) = &executable.authored {
                visit(authored)?;
            }
            if let Some(binding) = &executable.native_binding {
                visit(binding)?;
            }
        }
        Ok(())
    }
}

impl NormalizeDefinitions for SourcePackage {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        self.validate_limits(mapper.cancellation())?;
        Ok(Self {
            executable_fingerprint: self.executable_fingerprint,
            documents: self.documents.clone(),
            declarations: map_sequence(&self.declarations, |record| {
                Ok(AuthoredDeclaration {
                    declaration: mapper.reference(&record.declaration)?,
                    kind: record.kind,
                    document: record.document,
                    range: record.range,
                    fingerprint: record.fingerprint,
                })
            })?,
            executables: map_sequence(&self.executables, |record| {
                Ok(ExecutableSource {
                    target: record.target.normalize_definitions(mapper)?,
                    authored: record
                        .authored
                        .clone()
                        .map(|id| mapper.reference(&id))
                        .transpose()?,
                    native_binding: record
                        .native_binding
                        .clone()
                        .map(|id| mapper.reference(&id))
                        .transpose()?,
                    origin: record.origin,
                })
            })?,
        })
    }
}
