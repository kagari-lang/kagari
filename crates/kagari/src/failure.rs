//! Failures crossing the SDK boundary. Script results remain ordinary data.
#[cfg(feature = "source")]
use crate::declaration_export::DeclarationExportError;
use crate::error::EmbeddingError;
use kagari_base::{cancellation::Cancelled, identity::references::DefinitionReferenceError};
use kagari_bytecode::{
    artifact::CompactArtifactError, patch::Error as BytecodePatchError,
    source_package::SourcePackageError, verify::VerifyError, wire::CompactCodecError,
};
#[cfg(all(feature = "jit", not(target_family = "wasm")))]
use kagari_codegen_cranelift::CraneliftBackendError;
#[cfg(all(feature = "aot-load", not(target_family = "wasm")))]
use kagari_runtime::compact::AotAdmissionError;
use kagari_runtime::{
    compact::{
        BindError, ExecutionError, InherentBindError, InstallError, LinkError,
        ReflectionAccessError, StructBindError, StructFieldBindError, TypeMetadataError,
        patch::Error as PatchError,
    },
    error::RuntimeErrorKind,
};
#[cfg(feature = "source")]
use kagari_source::presentation::DiagnosticReport;
use std::io;
use std::result::Result as RustResult;

/// A failure in a host operation, preserving the originating subsystem.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[cfg(feature = "source")]
    #[error(transparent)]
    Declaration(#[from] Box<DeclarationExportError>),
    #[cfg(all(feature = "aot-load", not(target_family = "wasm")))]
    #[error(transparent)]
    Aot(#[from] Box<AotAdmissionError>),
    #[error("invalid engine configuration: {0}")]
    Configuration(String),
    #[error(transparent)]
    Installation(#[from] Box<InstallError>),
    #[error(transparent)]
    Preparation(#[from] Box<EmbeddingError>),
    #[cfg(all(feature = "jit", not(target_family = "wasm")))]
    #[error(transparent)]
    Backend(#[from] CraneliftBackendError),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Artifact(#[from] Box<CompactArtifactError>),
    #[error(transparent)]
    Link(#[from] Box<LinkError>),
    #[error(transparent)]
    Bind(#[from] BindError),
    #[error(transparent)]
    Member(#[from] InherentBindError),
    #[error(transparent)]
    Struct(#[from] StructBindError),
    #[error(transparent)]
    StructField(#[from] StructFieldBindError),
    #[error(transparent)]
    TypeMetadata(#[from] TypeMetadataError),
    #[error(transparent)]
    Execution(#[from] Box<ExecutionError>),
    #[error(transparent)]
    Reflection(#[from] Box<ReflectionAccessError>),
    #[error("operation cancelled")]
    Cancelled,
    #[error("this program has no replayable source inputs")]
    MissingCompilationContext,
    #[error("the prepared update belongs to a different program or stale revision")]
    UpdateConflict,
}

/// Result of SDK configuration, binding or preparation.
pub type Result<T> = RustResult<T, Error>;

macro_rules! boxed {
    ($ty:ty, $case:ident) => {
        impl From<$ty> for Error {
            fn from(error: $ty) -> Self {
                Self::$case(Box::new(error))
            }
        }
    };
}

boxed!(ExecutionError, Execution);
boxed!(ReflectionAccessError, Reflection);
boxed!(CompactArtifactError, Artifact);
boxed!(LinkError, Link);
#[cfg(all(feature = "aot-load", not(target_family = "wasm")))]
boxed!(AotAdmissionError, Aot);
boxed!(EmbeddingError, Preparation);
boxed!(InstallError, Installation);

impl From<PatchError> for Error {
    fn from(value: PatchError) -> Self {
        match value {
            PatchError::Link(error) => error.into(),
            PatchError::Patch(BytecodePatchError::Codec(error)) => {
                CompactArtifactError::Codec(error).into()
            }
            PatchError::Patch(BytecodePatchError::Verify(error)) => {
                CompactArtifactError::Verification(error).into()
            }
        }
    }
}

impl From<Cancelled> for Error {
    fn from(_: Cancelled) -> Self {
        Self::Cancelled
    }
}

impl Error {
    /// Inspect compile, check or reload diagnostics with the failed candidate's text.
    /// Configuration, admission, runtime and cancellation errors have no report.
    #[cfg(feature = "source")]
    pub fn diagnostics(&self) -> Option<&DiagnosticReport> {
        match self {
            Self::Preparation(error) => error.diagnostics(),
            _ => None,
        }
    }

    /// Report cancellation without erasing the original stage or diagnostic.
    pub fn is_cancelled(&self) -> bool {
        match self {
            Self::Cancelled => true,
            #[cfg(all(feature = "aot-load", not(target_family = "wasm")))]
            Self::Aot(error) => matches!(&**error, AotAdmissionError::Link(LinkError::Cancelled)),
            Self::Preparation(error) => match &**error {
                EmbeddingError::Registration { error } => {
                    error.kind() == RuntimeErrorKind::Cancelled
                }
                EmbeddingError::Cancelled => true,
                _ => false,
            },
            Self::Installation(error) => matches!(&**error, InstallError::Cancelled),
            Self::Link(error) => matches!(&**error, LinkError::Cancelled),
            Self::Artifact(error) => matches!(
                &**error,
                CompactArtifactError::Codec(CompactCodecError::Cancelled)
                    | CompactArtifactError::Verification(VerifyError::Cancelled)
                    | CompactArtifactError::Source(SourcePackageError::Identity(
                        DefinitionReferenceError::Cancelled
                    ))
            ),
            Self::Reflection(error) => {
                matches!(&**error, ReflectionAccessError::Fault(error) if error.kind() == RuntimeErrorKind::Cancelled)
            }
            Self::Execution(error) => error.kind() == RuntimeErrorKind::Cancelled,
            _ => false,
        }
    }
}
