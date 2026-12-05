//! Implementation selectors and receiver policy for executable declarations.

use crate::declarations::reference::ReferenceAccess;
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
    },
};
use serde::{Deserialize, Serialize};

/// Declaration policy is independent of the implementation's provider or entry.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MethodPolicy {
    /// A short Rust payload loan required by an explicitly registered member.
    /// This does not change the nominal receiver's storage or expose Rust traits.
    pub receiver_access: Option<ReferenceAccess>,
}

/// A requirement has no executable entry until implementation selection resolves
/// it. Script bodies and registered Rust entries are executable targets.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum CallableImplementation {
    Required,
    Script,
    Native(DefinitionId),
}

impl DefinitionReferences for CallableImplementation {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        if let Self::Native(binding) = self {
            check_cancel(cancel)?;
            visit(binding)?;
        }
        Ok(())
    }
}
