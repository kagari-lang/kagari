//! SDK diagnostics and execution error mapping.
#[cfg(feature = "source")]
use crate::engine::source_bindings::BindingError;
#[cfg(feature = "source")]
use kagari_base::identity::references::DefinitionReferenceError;
#[cfg(feature = "source")]
use kagari_bytecode::source_package::SourcePackageError;
#[cfg(feature = "source")]
use kagari_compiler::source::lower::MirLoweringError;
#[cfg(feature = "source")]
use kagari_package::error::PackageError;
use kagari_runtime::error::RuntimeError;
#[cfg(feature = "source")]
use kagari_sema::program::exports::EntryError;
#[cfg(feature = "diagnostic-help")]
use kagari_source::error_codes;
#[cfg(feature = "source")]
use kagari_source::{
    diagnostic::Diagnostic,
    presentation::{DiagnosticRecord, DiagnosticReport},
    source::SourceFile,
    source_database::{SourceDatabaseError, SourceNameError},
};

/// Look up the compiler handbook by code or exact slug without starting an engine.
/// Returns `None` for unknown codes, operational errors and lint names.
#[cfg(feature = "diagnostic-help")]
pub fn explain(query: &str) -> Option<&'static str> {
    error_codes::lookup(query).map(|spec| spec.explanation())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompilationPhase {
    Parse,
    Analyze,
    MirLowering,
    BytecodeLowering,
}

impl CompilationPhase {
    pub fn code(self) -> &'static str {
        match self {
            Self::Parse => "KG_COMPILE_PARSE",
            Self::Analyze => "KG_COMPILE_ANALYZE",
            Self::MirLowering => "KG_COMPILE_IR_LOWERING",
            Self::BytecodeLowering => "KG_COMPILE_BYTECODE_LOWERING",
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum EmbeddingError {
    #[error("{error}")]
    Registration {
        #[source]
        error: RuntimeError,
    },
    #[error("{message}")]
    Source { message: String },
    #[cfg(feature = "source")]
    #[error("invalid entry in `{name}`: {error}")]
    InvalidEntry { name: String, error: EntryError },
    #[cfg(feature = "source")]
    #[error(transparent)]
    ProviderBinding(Box<BindingError>),
    #[cfg(feature = "source")]
    #[error("{error}")]
    SourceName {
        #[from]
        error: SourceNameError,
    },
    #[cfg(feature = "source")]
    #[error("{error}")]
    SourceDatabase {
        #[source]
        error: SourceDatabaseError,
    },
    #[cfg(feature = "source")]
    #[error("{error}")]
    PackageInput {
        #[source]
        error: PackageError,
    },
    /// Complete-source packaging failed, including closures with source-less declarations.
    #[cfg(feature = "source")]
    #[error("{error}")]
    SourcePackage {
        #[source]
        error: SourcePackageError,
    },
    /// The executable has a source manifest, but its exact source text was not retained.
    #[cfg(feature = "source")]
    #[error("exact source text was not retained")]
    SourceNotRetained,
    /// Diagnostic source attachments cannot replace immutable compilation inputs.
    #[cfg(feature = "source")]
    #[error("compilation inputs were not retained")]
    MissingCompilationContext,
    #[error("analysis cancelled")]
    Cancelled,
    #[cfg(feature = "source")]
    #[error("source diagnostics emitted")]
    Diagnostics { report: DiagnosticReport },
    #[error("{message}")]
    Compilation {
        phase: CompilationPhase,
        message: String,
    },
}

impl EmbeddingError {
    pub fn code(&self) -> String {
        match self {
            Self::Registration { error } => error.kind().code().to_owned(),
            Self::Source { .. } => "KG_SOURCE_INPUT".to_owned(),
            #[cfg(feature = "source")]
            Self::InvalidEntry { .. }
            | Self::SourceName { .. }
            | Self::SourceDatabase { .. }
            | Self::PackageInput { .. }
            | Self::ProviderBinding(_) => "KG_SOURCE_INPUT".to_owned(),
            #[cfg(feature = "source")]
            Self::SourcePackage { .. } => "KG_SOURCE_PACKAGE".to_owned(),
            #[cfg(feature = "source")]
            Self::SourceNotRetained => "KG_SOURCE_NOT_RETAINED".to_owned(),
            #[cfg(feature = "source")]
            Self::MissingCompilationContext => "KG_MISSING_COMPILATION_CONTEXT".to_owned(),
            Self::Cancelled => "KG_ANALYSIS_CANCELLED".to_owned(),
            #[cfg(feature = "source")]
            Self::Diagnostics { report } => report
                .records()
                .first()
                .map(|diagnostic| diagnostic.code.clone())
                .unwrap_or_else(|| "KG_DIAGNOSTIC_EMPTY".to_owned()),
            Self::Compilation { phase, .. } => phase.code().to_owned(),
        }
    }

    /// Return the failed candidate's report for source diagnostics.
    #[cfg(feature = "source")]
    pub fn diagnostics(&self) -> Option<&DiagnosticReport> {
        match self {
            Self::Diagnostics { report } => Some(report),
            _ => None,
        }
    }

    #[cfg(feature = "source")]
    pub(crate) fn source_diagnostic(diagnostic: &Diagnostic, source: Option<&SourceFile>) -> Self {
        let record = match source {
            Some(source) => DiagnosticRecord::from_diagnostic(diagnostic, source),
            None => DiagnosticRecord::without_source(diagnostic),
        };
        let report = DiagnosticReport::capture(vec![record], |id| {
            let source = source?;
            if id == source.origin_id() {
                Some(source)
            } else {
                source.copied_sources().find(|copy| copy.id() == id)
            }
        });
        Self::Diagnostics { report }
    }

    #[cfg(feature = "source")]
    pub(crate) fn ir_lowering(error: MirLoweringError, source: Option<&SourceFile>) -> Self {
        if let MirLoweringError::Cancelled = error {
            return Self::Cancelled;
        }
        if let MirLoweringError::Diagnostic(diagnostic) = error {
            return Self::source_diagnostic(&diagnostic, source);
        }
        Self::Compilation {
            phase: CompilationPhase::MirLowering,
            message: match error {
                MirLoweringError::MissingCollectionOperation { demand, method } => {
                    format!("missing or incompatible collection operation `{method}` for {demand}")
                }
                _ => format!("{error:?}"),
            },
        }
    }
}

#[cfg(feature = "source")]
impl From<SourceDatabaseError> for EmbeddingError {
    fn from(error: SourceDatabaseError) -> Self {
        match error {
            SourceDatabaseError::CaptureCancelled => Self::Cancelled,
            error => Self::SourceDatabase { error },
        }
    }
}

#[cfg(feature = "source")]
impl From<PackageError> for EmbeddingError {
    fn from(error: PackageError) -> Self {
        match error {
            PackageError::Cancelled => Self::Cancelled,
            error => Self::PackageInput { error },
        }
    }
}

#[cfg(feature = "source")]
impl From<SourcePackageError> for EmbeddingError {
    fn from(error: SourcePackageError) -> Self {
        match error {
            SourcePackageError::Identity(DefinitionReferenceError::Cancelled) => Self::Cancelled,
            error => Self::SourcePackage { error },
        }
    }
}
