//! Check the cross-module closure of admitted Host schemas.

use super::{AdmissionError, CheckedModule};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind,
        references::{DefinitionReferenceError, DefinitionReferences},
    },
};
use kagari_hir::collections::HashSet;

pub(super) fn validate_schema_closure(
    modules: &[CheckedModule<'_>],
    cancel: &CancellationToken,
) -> Result<(), AdmissionError> {
    let schemas = modules.iter().flat_map(|m| m.registered_host_schemas());
    let mut owners = HashSet::default();
    for schema in schemas.clone() {
        cancel.check().map_err(|_| AdmissionError::Cancelled)?;
        owners.insert(&schema.declaration);
    }
    // Each checked Host declaration has exactly one provider. Checking all direct
    // references establishes transitive closure without rescanning recursive schemas.
    for schema in schemas {
        schema
            .visit_definition_ids(
                &mut |id| {
                    if id.kind() == Some(DefinitionKind::HostType) && !owners.contains(id) {
                        return Err(DefinitionReferenceError::InvalidContract);
                    }
                    Ok(())
                },
                cancel,
            )
            .map_err(AdmissionError::invalid_evidence)?;
    }
    Ok(())
}
