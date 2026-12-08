//! Optional source transport around a verified Compact executable.
//!
//! The executable retains its existing `KBC2` encoding, including source-free
//! anchors and provenance. Optional source text lives only in this envelope;
//! neither attachment nor stripping can change executable identity.

mod framing;
pub mod provider;
mod source;

#[cfg(test)]
mod tests;

use self::source::Inventory;
use crate::{
    compact::{
        verify::{VerifiedCompactProgram, VerifyError},
        wire::{self, CompactCodecError},
    },
    source_package::SourcePackageError,
};
use kagari_base::{
    cancellation::CancellationToken, identity::references::DefinitionReferenceError,
};
use kagari_exec::source::{ExecutableSource, SourcePackage};
use thiserror::Error;

/// Verified code and, only on explicit request, exact retained source records.
/// An attachment is diagnostic data, not an executable or publication lease.
#[derive(Debug)]
pub struct CompactArtifact {
    program: VerifiedCompactProgram,
    fingerprint: u64,
    source: Option<SourcePackage>,
}

#[derive(Debug, Error)]
pub enum CompactArtifactError {
    #[error(transparent)]
    Codec(#[from] CompactCodecError),
    #[error(transparent)]
    Verification(#[from] VerifyError),
    #[error(transparent)]
    Source(#[from] SourcePackageError),
}

impl From<DefinitionReferenceError> for CompactArtifactError {
    fn from(error: DefinitionReferenceError) -> Self {
        SourcePackageError::from(error).into()
    }
}

impl CompactArtifact {
    /// Prepare an artifact from independently verified code, stripped by default.
    /// Returns a codec error if its canonical executable cannot fit the envelope.
    pub fn from_verified(
        program: VerifiedCompactProgram,
        cancel: &CancellationToken,
    ) -> Result<Self, CompactArtifactError> {
        let executable = wire::encode(program.program(), cancel)?;
        framing::check_size(executable.len(), 0)?;
        Ok(Self {
            program,
            fingerprint: fingerprint(&executable, cancel)?,
            source: None,
        })
    }

    /// Bind optional source to this exact executable and its captured anchors.
    /// Rejects mismatched or oversized records without granting trust in authorship.
    pub fn with_source_package(
        mut self,
        package: SourcePackage,
        cancel: &CancellationToken,
    ) -> Result<Self, CompactArtifactError> {
        package.validate_limits(cancel)?;
        self.check_fingerprint(&package)?;
        Inventory::new(&self.program, cancel)?.validate(&package, cancel)?;
        self.source = Some(package);
        Ok(self)
    }

    /// Strip text and associations without stripping executable anchors or origins.
    pub fn without_source_package(mut self) -> Self {
        self.source = None;
        self
    }

    pub fn program(&self) -> &VerifiedCompactProgram {
        &self.program
    }

    /// Consistency fingerprint of the canonical `KBC2` payload, including anchors
    /// and evidence but not the envelope. Not a signature or authentication.
    pub fn executable_fingerprint(&self) -> u64 {
        self.fingerprint
    }

    pub fn source_package(&self) -> Option<&SourcePackage> {
        self.source.as_ref()
    }

    /// Derive exact associations for a producer preparing a package for this
    /// artifact. Requires a captured manifest, even when no text is retained.
    pub fn executable_sources(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Vec<ExecutableSource>, SourcePackageError> {
        Ok(Inventory::new(&self.program, cancel)?.executables)
    }

    /// Transfer verified executable authority and separate diagnostic records.
    pub fn into_parts(self) -> (VerifiedCompactProgram, Option<SourcePackage>) {
        (self.program, self.source)
    }

    /// Encode the bounded whole envelope. The combined executable and optional
    /// source section must fit the same file limit as a Compact executable.
    pub fn to_bytes(&self, cancel: &CancellationToken) -> Result<Vec<u8>, CompactArtifactError> {
        let executable = wire::encode(self.program.program(), cancel)?;
        framing::encode(&executable, self.source.as_ref(), cancel)
    }

    /// Decode, independently verify, and check any attachment before returning
    /// either code or source. No source parser or installed host is required.
    pub fn from_bytes(
        bytes: &[u8],
        cancel: &CancellationToken,
    ) -> Result<Self, CompactArtifactError> {
        check_cancel(cancel)?;
        let (executable, source) = framing::decode(bytes)?;
        let program = VerifiedCompactProgram::new(wire::decode(executable, cancel)?, cancel)?;
        if executable != wire::encode(program.program(), cancel)? {
            return Err(CompactCodecError::Invalid("noncanonical executable payload").into());
        }
        let mut artifact = Self {
            program,
            fingerprint: fingerprint(executable, cancel)?,
            source: None,
        };
        if let Some(source) = source {
            let inventory = Inventory::new(&artifact.program, cancel)?;
            let package = framing::decode_source(source, &inventory, cancel)?;
            artifact.check_fingerprint(&package)?;
            inventory.validate(&package, cancel)?;
            artifact.source = Some(package);
        }
        Ok(artifact)
    }

    fn check_fingerprint(&self, package: &SourcePackage) -> Result<(), SourcePackageError> {
        if package.executable_fingerprint != self.fingerprint {
            return Err(SourcePackageError::ExecutableMismatch);
        }
        Ok(())
    }
}

fn fingerprint(executable: &[u8], cancel: &CancellationToken) -> Result<u64, CompactCodecError> {
    let hash = |initial: u64, bytes: &[u8]| {
        bytes.iter().fold(initial, |hash, &byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
        })
    };
    let mut result = hash(0xcbf29ce484222325, b"kagari-compact-executable-v2\0");
    for chunk in executable.chunks(16 * 1024) {
        check_cancel(cancel)?;
        result = hash(result, chunk);
    }
    check_cancel(cancel)?;
    Ok(result)
}

fn check_cancel(cancel: &CancellationToken) -> Result<(), CompactCodecError> {
    cancel.check().map_err(|_| CompactCodecError::Cancelled)
}
