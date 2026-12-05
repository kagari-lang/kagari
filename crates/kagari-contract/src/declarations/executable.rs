//! Callback-free projection of one installed provider's executable contracts.

use crate::declarations::{NativeDeclaration, TypeDeclaration, path::HostPathDeclaration};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        ModuleIdentity,
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences},
    },
};

/// Executable evidence for one canonical source module.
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
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        self.native_declarations
            .visit_definition_ids(visit, cancel)?;
        self.native_storage.visit_definition_ids(visit, cancel)?;
        self.host_schemas.visit_definition_ids(visit, cancel)?;
        self.host_paths.visit_definition_ids(visit, cancel)
    }
}
