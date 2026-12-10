//! Failures of query preparation and conversion, separate from script diagnostics.

use kagari_base::{
    cancellation::Cancelled,
    identity::{ModuleIdentityError, references::DefinitionReferenceError},
};
use kagari_hir::imports::solver::ImportSolveError;
use kagari_source::identity::FileId;
use kagari_types::declaration::DeclarationError;

/// Failure to construct analysis; ordinary source errors are carried as diagnostics instead.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AnalysisError {
    /// An independently supplied inline source no longer identifies a module body.
    #[error("invalid inline source extent for {0:?}")]
    InvalidSourceRange(FileId),
    /// An inline source owner exceeds the path representation limit.
    #[error("invalid module identity: {0}")]
    ModuleIdentity(#[from] ModuleIdentityError),
    /// Cooperative cancellation interrupted analysis preparation.
    #[error("analysis cancelled")]
    Cancelled,
    /// Import fixed-point preparation failed without publishing partial facts.
    #[error("{0}")]
    Imports(ImportSolveError),
    /// A declaration identity or reference could not be represented or validated.
    #[error("invalid analysis definition: {0}")]
    Identity(DefinitionReferenceError),
    /// Invalid Native API or reserved language constructor declaration.
    #[error("invalid installed native API: {0}")]
    NativeApi(#[from] DeclarationError),
}

impl From<Cancelled> for AnalysisError {
    fn from(_: Cancelled) -> Self {
        Self::Cancelled
    }
}

impl From<DefinitionReferenceError> for AnalysisError {
    fn from(error: DefinitionReferenceError) -> Self {
        match error {
            DefinitionReferenceError::Cancelled => Self::Cancelled,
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
