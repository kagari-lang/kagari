//! Linkable package and application envelopes over the same Compact records.
//! Executable fingerprints cover the canonical linked KBC2 graph. Optional
//! diagnostic source and delivery policy remain outside executable identity.

pub(crate) mod framing;

#[cfg(test)]
mod tests;

use crate::{
    program::CompactProgram,
    source_package::{SourcePackage, SourcePackageError},
    verify::{VerifiedCompactProgram, VerifyError},
    wire::{
        self, CompactCodecError, MAX_FILE_BYTES,
        archive::{self, Catalog, Delivery},
    },
};
use kagari_base::{
    cancellation::CancellationToken, identity::references::DefinitionReferenceError,
};
use thiserror::Error;

/// Maximum number of explicit project dependency inputs.
pub const MAX_DEPENDENCIES: usize = 1024;

/// Delivery contract carried by the bytes, independent of the filename.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArtifactKind {
    Package,
    Application,
}

impl ArtifactKind {
    /// Read only the bounded envelope and kind. This never authorizes execution.
    pub fn detect(bytes: &[u8]) -> Result<Self, CompactArtifactError> {
        Ok(archive::detect(framing::decode(bytes)?.0)?)
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Package => "kbc",
            Self::Application => "kapp",
        }
    }
}

/// One package output. Use the exact identity when indexing dependency bytes.
#[derive(Debug)]
pub struct PackageBytes {
    pub id: String,
    pub root: bool,
    pub bytes: Vec<u8>,
}

pub(crate) fn payload(bytes: &[u8]) -> Result<&[u8], CompactCodecError> {
    let (payload, source) = framing::decode(bytes)?;
    if source.is_some() {
        return Err(CompactCodecError::Invalid("unexpected dependency source"));
    }
    Ok(payload)
}

/// Encode an editable graph for independent verifier and malformed-input tests.
/// This grants no verified executable or provider authority.
#[doc(hidden)]
pub fn encode_unverified(
    program: &CompactProgram,
    cancel: &CancellationToken,
) -> Result<Vec<u8>, CompactArtifactError> {
    let files = archive::encode(program, Delivery::Package, archive::installed(), 0, cancel)?;
    Ok(framing::encode(&files[0].bytes, None, cancel)?)
}

/// Verified code and, only on explicit request, exact retained source records.
/// An attachment is diagnostic data, not an executable or publication lease.
#[derive(Debug)]
pub struct CompactArtifact {
    program: VerifiedCompactProgram,
    fingerprint: u64,
    source: Option<SourcePackage>,
    provider: Option<String>,
    kind: ArtifactKind,
    pub(crate) summary: Vec<String>,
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
        let fingerprint = wire::fingerprint(program.program(), cancel)?;
        Ok(Self {
            program,
            fingerprint,
            source: None,
            provider: None,
            kind: ArtifactKind::Package,
            summary: Vec::new(),
        })
    }

    /// Bind optional source to this exact executable and its captured anchors.
    /// Rejects mismatched or oversized records without granting trust in authorship.
    pub fn with_source_package(
        mut self,
        package: SourcePackage,
        cancel: &CancellationToken,
    ) -> Result<Self, CompactArtifactError> {
        self.check_fingerprint(&package)?;
        package.validate(self.program.program(), cancel)?;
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

    /// Consistency fingerprint of the canonical `KBC2` graph, excluding diagnostics
    /// as well as publication data and the envelope. Never authenticates a supplier.
    pub fn executable_fingerprint(&self) -> u64 {
        self.fingerprint
    }

    pub fn source_package(&self) -> Option<&SourcePackage> {
        self.source.as_ref()
    }

    /// Transfer verified executable authority and separate diagnostic records.
    pub fn into_parts(self) -> (VerifiedCompactProgram, Option<SourcePackage>) {
        (self.program, self.source)
    }

    /// Return the delivery contract verified when reading this artifact.
    pub fn kind(&self) -> ArtifactKind {
        self.kind
    }

    fn delivery(&self) -> Delivery<'_> {
        match self.provider.as_deref() {
            Some(group) => Delivery::Platform(group),
            None if self.kind == ArtifactKind::Application => Delivery::Application,
            None => Delivery::Package,
        }
    }

    /// Encode this product. A root with external project dependencies needs
    /// its companion packages from [Self::to_packages] when loading.
    pub fn to_bytes(&self, cancel: &CancellationToken) -> Result<Vec<u8>, CompactArtifactError> {
        Ok(self
            .files(self.delivery(), archive::installed(), cancel)?
            .remove(0)
            .bytes)
    }

    /// Emit the root followed by each project dependency once in identity order.
    pub fn to_packages(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Vec<PackageBytes>, CompactArtifactError> {
        self.files(Delivery::Package, archive::installed(), cancel)
    }

    /// Pack a runnable script closure for a matching standard installation.
    pub fn to_application_bytes(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Vec<u8>, CompactArtifactError> {
        Ok(self
            .files(Delivery::Application, archive::installed(), cancel)?
            .remove(0)
            .bytes)
    }

    /// Generate and independently verify an offline provider using only its
    /// supplied earlier products. Never consult a stale embedded build.
    #[doc(hidden)]
    pub fn build_provider(
        &self,
        group: &str,
        products: &[(&str, &[u8])],
        cancel: &CancellationToken,
    ) -> Result<(Vec<u8>, Self), CompactArtifactError> {
        let catalog = Catalog::new(products);
        let bytes = self
            .files(Delivery::Platform(group), &catalog, cancel)?
            .remove(0)
            .bytes;
        let decoded = Self::load(&bytes, &[], &catalog, cancel)?;
        Ok((bytes, decoded))
    }

    fn files(
        &self,
        delivery: Delivery<'_>,
        catalog: &Catalog<'_>,
        cancel: &CancellationToken,
    ) -> Result<Vec<PackageBytes>, CompactArtifactError> {
        let mut remaining = MAX_FILE_BYTES;
        let files = archive::encode(
            self.program.program(),
            delivery,
            catalog,
            self.source.as_ref().map_or(0, framing::source_size),
            cancel,
        )?;
        if files.len() > MAX_DEPENDENCIES + 1 {
            return Err(CompactCodecError::Limit("package count").into());
        }
        files
            .into_iter()
            .enumerate()
            .map(|(index, file)| {
                let root = index == 0;
                let source = if root { self.source.as_ref() } else { None };
                let bytes = framing::encode(&file.bytes, source, cancel)?;
                remaining = remaining
                    .checked_sub(bytes.len())
                    .ok_or(CompactCodecError::Limit("package graph bytes"))?;
                Ok(PackageBytes {
                    id: file.id,
                    root,
                    bytes,
                })
            })
            .collect()
    }

    /// Verify and link a product without external project packages.
    pub fn from_bytes(
        bytes: &[u8],
        cancel: &CancellationToken,
    ) -> Result<Self, CompactArtifactError> {
        Self::from_bytes_with_dependencies(bytes, &[], cancel)
    }

    /// Resolve a root against this exact, request-local package set.
    pub fn from_bytes_with_dependencies(
        bytes: &[u8],
        deps: &[&[u8]],
        cancel: &CancellationToken,
    ) -> Result<Self, CompactArtifactError> {
        Self::load(bytes, deps, archive::installed(), cancel)
    }

    fn load(
        bytes: &[u8],
        deps: &[&[u8]],
        catalog: &Catalog<'_>,
        cancel: &CancellationToken,
    ) -> Result<Self, CompactArtifactError> {
        check_cancel(cancel)?;
        if deps.len() > MAX_DEPENDENCIES {
            return Err(CompactCodecError::Limit("package count").into());
        }
        let (executable, source) = framing::decode(bytes)?;
        let mut remaining = MAX_FILE_BYTES - bytes.len();
        let mut payloads = Vec::new();
        for dep in deps {
            check_cancel(cancel)?;
            remaining = remaining
                .checked_sub(dep.len())
                .ok_or(CompactCodecError::Limit("package graph bytes"))?;
            payloads.push(payload(dep)?);
        }
        let linked = archive::decode(
            executable,
            &payloads,
            catalog,
            source.map_or(0, <[u8]>::len),
            cancel,
        )?;
        let program = VerifiedCompactProgram::new(linked.program, cancel)?;
        let fingerprint = wire::fingerprint(program.program(), cancel)?;
        let mut artifact = Self {
            program,
            fingerprint,
            source: None,
            provider: linked.provider,
            kind: linked.kind,
            summary: linked.summary,
        };
        if let Some(source) = source {
            // Outer framing and execution are already checked. A stale or
            // malformed attachment only disables source inspection.
            let attachment = || -> Result<_, CompactArtifactError> {
                let program = artifact.program.program();
                let manifest = program
                    .source_manifest
                    .as_ref()
                    .ok_or(SourcePackageError::MissingManifest)?;
                let package = framing::decode_source(source, manifest, fingerprint, cancel)?;
                package.validate(program, cancel)?;
                Ok(package)
            };
            artifact.source = attachment().ok();
            check_cancel(cancel)?;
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

fn check_cancel(cancel: &CancellationToken) -> Result<(), CompactCodecError> {
    cancel.check().map_err(|_| CompactCodecError::Cancelled)
}
