//! Traversal of identity-bearing records, independent of declaration authority.

use crate::{cancellation::CancellationToken, identity::definition::DefinitionId};
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum DefinitionReferenceError {
    #[error("definition reference validation cancelled")]
    Cancelled,
    #[error("definition reference validation limit exceeded")]
    LimitExceeded,
    #[error("invalid definition reference or declaration contract")]
    InvalidContract,
}

/// Visits the definition references and identity keys retained by a record.
/// The caller supplies membership and access policy at its admission boundary.
pub trait DefinitionReferences {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError>;
}

impl<T: DefinitionReferences> DefinitionReferences for Vec<T> {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        for record in self {
            check_cancel(cancel)?;
            record.visit_definition_ids(visit, cancel)?;
        }
        Ok(())
    }
}

pub fn check_cancel(cancel: &CancellationToken) -> Result<(), DefinitionReferenceError> {
    cancel
        .check()
        .map_err(|_| DefinitionReferenceError::Cancelled)
}
