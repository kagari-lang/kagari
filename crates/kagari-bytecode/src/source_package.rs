//! Source-free validation and immutable ownership of optional exact source packages.
//!
//! Packages are diagnostics, not executable leases or compilation inputs. No source
//! parser, filesystem lookup, external fetch, MIR or stepping metadata is required.
pub(crate) mod validation;

#[cfg(test)]
mod tests;

use crate::{
    artifact::ArtifactFingerprint,
    program::{
        BytecodeProgram,
        verified::{VerifiedBytecodeProgram, VerifiedProductIdentity},
    },
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::references::{DefinitionReferenceError, check_cancel},
};
use kagari_exec::source::{ExecutableSource, SourcePackage};
use std::sync::Arc;

/// Immutable source records checked against one exact canonical executable product.
/// Cloning this value retains text and identity metadata, never executable authority.
#[derive(Debug, Clone)]
pub struct VerifiedSourcePackage {
    product_identity: VerifiedProductIdentity,
    records: Arc<SourcePackage>,
}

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

impl VerifiedSourcePackage {
    /// Validate all source associations against the exact executable product.
    /// Hashes establish consistency, not trusted authorship of arbitrary input text.
    pub fn validate(
        package: SourcePackage,
        program: &VerifiedBytecodeProgram,
        cancel: &CancellationToken,
    ) -> Result<Self, SourcePackageError> {
        package.validate_limits(cancel)?;
        let product_identity = program.product_identity();
        if package.executable_fingerprint != product_identity.fingerprint().0 {
            return Err(SourcePackageError::ExecutableMismatch);
        }
        validation::validate(&package, program.program(), cancel)?;
        check_cancel(cancel)?;
        Ok(Self::from_validated(package, product_identity))
    }

    /// Only bytecode-owned envelope validation may transfer already checked records.
    pub(crate) fn from_validated(
        records: SourcePackage,
        product_identity: VerifiedProductIdentity,
    ) -> Self {
        Self {
            product_identity,
            records: Arc::new(records),
        }
    }

    /// Attach already verified source to the same canonical verified product.
    pub fn for_product(
        &self,
        product_identity: VerifiedProductIdentity,
        cancel: &CancellationToken,
    ) -> Result<Self, SourcePackageError> {
        check_cancel(cancel)?;
        if self.product_identity != product_identity {
            return Err(SourcePackageError::ExecutableMismatch);
        }
        Ok(self.clone())
    }

    pub fn records(&self) -> &SourcePackage {
        &self.records
    }

    /// Returns editable records, not a reusable validation seal.
    pub fn to_unverified(&self) -> SourcePackage {
        self.records.as_ref().clone()
    }
}

/// Construct expected associations from already verified compiler body-owner edges.
/// No display name, debug range or candidate-supplied completeness flag participates.
pub fn executable_sources(
    program: &VerifiedBytecodeProgram,
    cancel: &CancellationToken,
) -> Result<Vec<ExecutableSource>, SourcePackageError> {
    validation::executable_sources(program.program(), cancel)
}

pub(crate) fn validate_records(
    package: &SourcePackage,
    program: &BytecodeProgram,
    cancel: &CancellationToken,
) -> Result<(), SourcePackageError> {
    package.validate_limits(cancel)?;
    if package.executable_fingerprint != ArtifactFingerprint::checked_program(program, cancel)?.0 {
        return Err(SourcePackageError::ExecutableMismatch);
    }
    validation::validate(package, program, cancel)
}
