//! Callback-free projection of one installed provider's executable contracts.

pub mod bundled;

use crate::{
    declarations::{
        NativeDeclaration, TypeDeclaration, TypeDefKind,
        host::{HostFieldRef, validate_fields},
        verify::type_definition_valid,
    },
    decode_limits::MAX_NESTED_RECORDS,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        ModuleIdentity,
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
    },
};
use std::collections::BTreeMap;

/// Executable evidence for one canonical source module.
///
/// Callables name authored implementations, not inherited placements. Storage records
/// name local Native types; Host schemas and fields belong to the defining module.
/// None of these records supplies names, exports, callbacks or installation authority.
#[derive(Debug, Clone)]
pub struct ExecutableModule {
    pub identity: ModuleIdentity,
    pub native_declarations: Vec<NativeDeclaration>,
    /// Checked type contracts for the module's independently sealed Native storage.
    pub native_storage: Vec<TypeDeclaration>,
    pub host_schemas: Vec<TypeDeclaration>,
    /// Exact local fields requiring bindings; the schemas supply type and access.
    pub host_fields: Vec<HostFieldRef>,
}

impl ExecutableModule {
    /// Validate the local Host schema and field tables before provider admission.
    /// Each registered field must be unique and readable in a checked local Host
    /// root schema. Nonreadable fields may be declared but cannot register.
    /// The runtime checks the getter and requires a setter exactly for mutable fields.
    /// Returns `InvalidContract` for invalid tables, or `Cancelled` if interrupted.
    pub fn validate_host_fields(
        &self,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        let invalid = DefinitionReferenceError::InvalidContract;
        if self.host_schemas.len() > MAX_NESTED_RECORDS {
            return Err(invalid);
        }
        let mut schemas = BTreeMap::new();
        for schema in &self.host_schemas {
            check_cancel(cancel)?;
            let id = &schema.declaration;
            if id.module() != &self.identity
                || !matches!(schema.definition.kind, TypeDefKind::Host(_))
                || !type_definition_valid(&schema.definition, id, cancel)
                || schemas.insert(id, &schema.definition).is_some()
            {
                check_cancel(cancel)?;
                return Err(invalid);
            }
        }
        validate_fields(
            &self.identity,
            &self.host_fields,
            |owner| schemas.get(owner).copied(),
            cancel,
        )
    }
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
        self.host_fields.visit_definition_ids(visit, cancel)
    }
}
