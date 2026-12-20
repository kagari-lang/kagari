//! Diagnostic kinds and failures of trusted provider installation.

use thiserror::Error;

use crate::api::runtime::dynamic::ValType;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeErrorKind {
    UnsupportedExecution,
    Cancelled,
    EngineFault,
    ScriptTrap,
    ScriptPanic,
    AssertionFailed,
    WrongVariant,
    IndexOutOfBounds,
    HostBorrowConflict,
    HostCallFailure,
    ModuleValidation,
    ResourceLimitExceeded,
    StackOverflow,
    AllocationFailure,
    MetadataConflict,
    StaleHandle,
    InvalidHandle,
    ArgumentCountMismatch {
        expected: usize,
        actual: usize,
    },
    ArgumentTypeMismatch {
        index: usize,
        expected: ValType,
        actual: ValType,
    },
}

impl RuntimeErrorKind {
    pub fn code(&self) -> &'static str {
        match self {
            Self::UnsupportedExecution => "KG_RUNTIME_UNSUPPORTED_EXECUTION",
            Self::Cancelled => "KG_RUNTIME_CANCELLED",
            Self::EngineFault => "KG_RUNTIME_ENGINE_FAULT",
            Self::ScriptPanic => "KG_RUNTIME_SCRIPT_PANIC",
            Self::AssertionFailed => "KG_RUNTIME_ASSERTION_FAILED",
            Self::WrongVariant => "KG_RUNTIME_WRONG_VARIANT",
            Self::ScriptTrap => "KG_RUNTIME_SCRIPT_TRAP",
            Self::IndexOutOfBounds => "KG_RUNTIME_INDEX_OUT_OF_BOUNDS",
            Self::HostBorrowConflict => "KG_RUNTIME_HOST_BORROW_CONFLICT",
            Self::HostCallFailure => "KG_RUNTIME_HOST_CALL_FAILURE",
            Self::ModuleValidation => "KG_RUNTIME_MODULE_VALIDATION",
            Self::ResourceLimitExceeded => "KG_RUNTIME_RESOURCE_LIMIT_EXCEEDED",
            Self::StackOverflow => "KG_RUNTIME_STACK_OVERFLOW",
            Self::AllocationFailure => "KG_RUNTIME_ALLOCATION_FAILURE",
            Self::MetadataConflict => "KG_RUNTIME_METADATA_CONFLICT",
            Self::ArgumentCountMismatch { .. } => "KG_RUNTIME_ARGUMENT_COUNT_MISMATCH",
            Self::ArgumentTypeMismatch { .. } => "KG_RUNTIME_ARGUMENT_TYPE_MISMATCH",
            Self::InvalidHandle => "KG_RUNTIME_INVALID_HANDLE",
            Self::StaleHandle => "KG_RUNTIME_STALE_HANDLE",
        }
    }
}

/// A failure while preparing a trusted provider set for linking.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RuntimeError {
    #[error("provider declaration correspondence cancelled")]
    Cancelled,
    #[error("module validation: {0}")]
    ModuleValidation(String),
    #[error("metadata conflict: {0}")]
    MetadataConflict(String),
}

impl RuntimeError {
    pub fn cancelled() -> Self {
        Self::Cancelled
    }

    pub fn module_validation(message: impl Into<String>) -> Self {
        Self::ModuleValidation(message.into())
    }

    pub fn metadata_conflict(message: impl Into<String>) -> Self {
        Self::MetadataConflict(message.into())
    }

    pub fn kind(&self) -> RuntimeErrorKind {
        match self {
            Self::Cancelled => RuntimeErrorKind::Cancelled,
            Self::ModuleValidation(_) => RuntimeErrorKind::ModuleValidation,
            Self::MetadataConflict(_) => RuntimeErrorKind::MetadataConflict,
        }
    }
}
