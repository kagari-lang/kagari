//! Callback-free projection of one installed provider's executable contracts.

use crate::declaration::{NativeDeclaration, TypeDeclaration, path::HostPathDeclaration};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        ModuleIdentity,
        mapping::{DefinitionMapper, DefinitionMappingError},
        scoped::{DefinitionReferences, RemapDefinitions},
        table::DefinitionId,
    },
};

/// Executable evidence for one canonical source module, scoped by `DefinitionMetadata`.
///
/// Callables name authored implementations, not inherited placements. Storage records
/// name local Native types; schemas and paths belong to their Host root's module.
/// None of these records supplies names, exports, callbacks or installation authority.
#[derive(Debug, Clone)]
pub struct ExecutableModule {
    pub identity: ModuleIdentity,
    pub native_declarations: Vec<NativeDeclaration>,
    /// Checked type contracts for the module's independently sealed Native storage.
    pub native_storage: Vec<TypeDeclaration>,
    pub host_schemas: Vec<TypeDeclaration>,
    pub host_paths: Vec<HostPathDeclaration>,
}

impl DefinitionReferences for ExecutableModule {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionMappingError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionMappingError> {
        self.native_declarations
            .visit_definition_ids(visit, cancel)?;
        self.native_storage.visit_definition_ids(visit, cancel)?;
        self.host_schemas.visit_definition_ids(visit, cancel)?;
        self.host_paths.visit_definition_ids(visit, cancel)
    }
}

impl RemapDefinitions for ExecutableModule {
    fn remap_definitions(
        &self,
        mapper: &mut DefinitionMapper<'_>,
    ) -> Result<Self, DefinitionMappingError> {
        Ok(Self {
            identity: self.identity.clone(),
            native_declarations: self.native_declarations.remap_definitions(mapper)?,
            native_storage: self.native_storage.remap_definitions(mapper)?,
            host_schemas: self.host_schemas.remap_definitions(mapper)?,
            host_paths: self.host_paths.remap_definitions(mapper)?,
        })
    }
}
