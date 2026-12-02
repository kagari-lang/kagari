//! Failures of query preparation and conversion, separate from script diagnostics.

use crate::imports::solver::ImportSolveError;
use kagari_common::{
    cancellation::Cancelled,
    identity::{ModuleIdentityError, mapping::DefinitionMappingError},
};
use kagari_source::identity::FileId;
use kagari_types::declaration::module::DeclarationError;

/// Failure to construct analysis; ordinary source errors are carried as diagnostics instead.
#[derive(Debug, thiserror::Error)]
pub enum AnalysisError {
    /// An independently supplied inline source no longer identifies a module body.
    #[error("invalid inline source extent for {0:?}")]
    InvalidSourceRange(FileId),
    /// An inline source owner exceeds the path representation limit.
    #[error("invalid module identity: {0}")]
    ModuleIdentity(#[from] ModuleIdentityError),
    /// Cooperative cancellation interrupted preparation or identity mapping.
    #[error("analysis cancelled")]
    Cancelled,
    /// Import fixed-point preparation failed without publishing partial facts.
    #[error("{0}")]
    Imports(ImportSolveError),
    /// Scoped/portable definition metadata could not be mapped consistently.
    #[error("invalid analysis identity metadata: {0}")]
    Identity(DefinitionMappingError),
    /// Invalid Native API or reserved language constructor declaration.
    #[error("invalid installed native API: {0}")]
    NativeApi(#[from] DeclarationError),
}

impl From<Cancelled> for AnalysisError {
    fn from(_: Cancelled) -> Self {
        Self::Cancelled
    }
}

impl From<DefinitionMappingError> for AnalysisError {
    fn from(error: DefinitionMappingError) -> Self {
        match error {
            DefinitionMappingError::Cancelled => Self::Cancelled,
            error => Self::Identity(error),
        }
    }
}

impl From<ImportSolveError> for AnalysisError {
    fn from(error: ImportSolveError) -> Self {
        match error {
            ImportSolveError::Cancelled => Self::Cancelled,
            error => Self::Imports(error),
        }
    }
}
