//! Validation errors for optional exact source records in an executable envelope.

pub(crate) mod validation;

use kagari_base::identity::references::DefinitionReferenceError;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SourcePackageError {
    #[error("source package identity or resource error: {0}")]
    Identity(#[from] DefinitionReferenceError),
    #[error("source package does not match the executable product")]
    ExecutableMismatch,
    #[error("executable product has no compiler-captured source manifest")]
    MissingManifest,
    #[error("invalid source document identity, content or UTF-8 definition extent")]
    InvalidDocument,
    #[error("source declaration inventory differs from checked executable evidence")]
    DeclarationMismatch,
    #[error("source association differs from checked executable origin evidence")]
    OriginMismatch,
}
