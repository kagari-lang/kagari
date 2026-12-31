//! Linkable package and application envelopes over the same Compact records.
//! Executable fingerprints cover the canonical linked KBC2 graph. Optional
//! diagnostic source and delivery policy remain outside executable identity.

mod delivery;
pub(crate) mod framing;

#[cfg(test)]
mod tests;

use crate::{
    program::CompactProgram,
    source_package::{SourcePackage, SourcePackageError},
    verify::{VerifiedCompactProgram, VerifyError},
    wire::{
        self, CompactCodecError,
        archive::{self, Catalog, DebugPolicy, Delivery, Input},
        decode::DebugSection,
        io::reserve,
    },
};
use kagari_base::{
    cancellation::CancellationToken, identity::references::DefinitionReferenceError, observe,
};
use std::{num::NonZeroUsize, sync::OnceLock};
use thiserror::Error;

/// Maximum file size representable by the two u32 envelope lengths.
pub const MAX_ENVELOPE_BYTES: u64 = framing::HEADER_BYTES + 2 * u32::MAX as u64;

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
    let mut files = archive::encode(
        Input::Raw(program),
        Delivery::Package,
        archive::installed(),
        cancel,
    )?;
    Ok(framing::encode(files.remove(0).bytes, None, cancel)?)
}

/// Diagnostic information needed by the consumer before preparation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdmissionMode {
    /// Keep checked executable facts and defer F6 origins. No Watch liveness.
    Execution,
    /// Check origins, local intervals and Watch liveness before projection.
    Debuggable,
    /// Materialize checked optional records for inspection, export or rebuild.
    Tooling,
}

impl AdmissionMode {
    fn policy(self) -> DebugPolicy {
        match self {
            Self::Execution => DebugPolicy::Defer,
            Self::Debuggable | Self::Tooling => DebugPolicy::Eager,
        }
    }
}

/// Independently verify a delivery without retaining source text. Use
/// `CompactArtifact::from_bytes_with_dependencies` for source inspection.
pub fn admit(
    bytes: &[u8],
    deps: &[&[u8]],
    mode: AdmissionMode,
    cancel: &CancellationToken,
) -> Result<VerifiedCompactProgram, CompactArtifactError> {
    verify_delivery(bytes, deps, mode, NonZeroUsize::MIN, cancel).map(|(_, verified)| verified)
}

/// Admit an independent executable delivery with the caller's worker budget.
pub fn verify_delivery(
    bytes: &[u8],
    deps: &[&[u8]],
    mode: AdmissionMode,
    jobs: NonZeroUsize,
    cancel: &CancellationToken,
) -> Result<(ArtifactKind, VerifiedCompactProgram), CompactArtifactError> {
    let (linked, _) = read_delivery(bytes, deps, archive::installed(), mode.policy(), cancel)?;
    let mut verified = VerifiedCompactProgram::with_jobs(linked.program, jobs, cancel)?;
    verified.attach_debug(linked.debug, cancel)?;
    Ok((linked.kind, verified))
}

fn read_delivery<'a>(
    bytes: &'a [u8],
    deps: &[&[u8]],
    catalog: &Catalog<'_>,
    policy: DebugPolicy,
    cancel: &CancellationToken,
) -> Result<(archive::Linked, Option<&'a [u8]>), CompactArtifactError> {
    check_cancel(cancel)?;
    let (executable, source) = framing::decode(bytes)?;
    let mut payloads = Vec::new();
    for dep in deps {
        check_cancel(cancel)?;
        reserve(&mut payloads, 1)?;
        payloads.push(payload(dep)?);
    }
    Ok((
        archive::decode_with_debug(executable, &payloads, catalog, policy, cancel)?,
        source,
    ))
}

// Destructure exhaustively so adding a program field requires reviewing the
// comparison. Only an identical checked graph may skip the second proof.
fn same_graph(
    expected: &CompactProgram,
    actual: &CompactProgram,
    cancel: &CancellationToken,
) -> Result<bool, CompactCodecError> {
    fn same_rows<T: Eq>(
        a: &[T],
        b: &[T],
        cancel: &CancellationToken,
    ) -> Result<bool, CompactCodecError> {
        if a.len() != b.len() {
            return Ok(false);
        }
        for (x, y) in a.iter().zip(b) {
            check_cancel(cancel)?;
            if x != y {
                return Ok(false);
            }
        }
        Ok(true)
    }
    let CompactProgram {
        overflow,
        root,
        entry,
        modules,
        functions,
        source_manifest,
        reflection,
        reload,
    } = expected;
    Ok(*overflow == actual.overflow
        && *root == actual.root
        && *entry == actual.entry
        && same_rows(modules, &actual.modules, cancel)?
        && same_rows(functions, &actual.functions, cancel)?
        && *source_manifest == actual.source_manifest
        && *reflection == actual.reflection
        && *reload == actual.reload)
}

/// Verified code and, only on explicit request, exact retained source records.
/// An attachment is diagnostic data, not an executable or publication lease.
#[derive(Debug)]
pub struct CompactArtifact {
    program: VerifiedCompactProgram,
    fingerprint: OnceLock<u64>,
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
    /// Encoding and canonical fingerprinting check their own representation bounds.
    pub fn from_verified(
        program: VerifiedCompactProgram,
        cancel: &CancellationToken,
    ) -> Result<Self, CompactArtifactError> {
        check_cancel(cancel)?;
        Ok(Self {
            program,
            fingerprint: OnceLock::new(),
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
        if package.executable_fingerprint != self.executable_fingerprint(cancel)? {
            return Err(SourcePackageError::ExecutableMismatch.into());
        }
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
    /// Computed only for consumers of executable identity. Cancellation or
    /// an unrepresentable canonical graph leaves the result uninitialized.
    pub fn executable_fingerprint(
        &self,
        cancel: &CancellationToken,
    ) -> Result<u64, CompactArtifactError> {
        check_cancel(cancel)?;
        if let Some(&value) = self.fingerprint.get() {
            return Ok(value);
        }
        let value = wire::fingerprint(&self.program, cancel)?;
        Ok(*self.fingerprint.get_or_init(|| value))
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
        self.encode_files(delivery, catalog, cancel)
            .map(|(files, _)| files)
    }

    fn encode_files(
        &self,
        delivery: Delivery<'_>,
        catalog: &Catalog<'_>,
        cancel: &CancellationToken,
    ) -> Result<(Vec<PackageBytes>, bool), CompactArtifactError> {
        let (files, exact) = archive::encode_verified(&self.program, delivery, catalog, cancel)?;
        let mut packages = Vec::new();
        reserve(&mut packages, files.len())?;
        for (index, file) in files.into_iter().enumerate() {
            let root = index == 0;
            let source = if root { self.source.as_ref() } else { None };
            let bytes = framing::encode(file.bytes, source, cancel)?;
            packages.push(PackageBytes {
                id: file.id,
                root,
                bytes,
            });
        }
        Ok((packages, exact))
    }

    /// Reopen a delivery and check its executable against this verified graph.
    /// Decode and link the entire supplier set independently. Only structural
    /// equality can carry verification across that round trip. A different
    /// placement or metadata projection needs its own complete verification.
    /// Returns the kind and whether the linked graph matched exactly.
    /// Successful independent verification of a different graph does not
    /// establish its association with the compiler input.
    pub fn verify_export(
        &self,
        bytes: &[u8],
        deps: &[&[u8]],
        cancel: &CancellationToken,
    ) -> Result<(ArtifactKind, bool), CompactArtifactError> {
        let (linked, _) = read_delivery(
            bytes,
            deps,
            archive::installed(),
            AdmissionMode::Tooling.policy(),
            cancel,
        )?;
        let expected = self.program.program();
        let same = {
            let _stage = observe::span("delivery.compare");
            matches!(linked.debug, DebugSection::Complete)
                && same_graph(expected, &linked.program, cancel)?
        };
        check_cancel(cancel)?;
        if !same {
            observe::count("delivery.recheck", 1);
            VerifiedCompactProgram::new(linked.program, cancel)?;
        }
        Ok((linked.kind, same))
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

    /// Verify an independent source-free provider. Only a source projection
    /// needs Debug anchors; framing and all executable checks remain mandatory.
    #[doc(hidden)]
    pub fn provider_from_bytes(
        bytes: &[u8],
        with_anchors: bool,
        cancel: &CancellationToken,
    ) -> Result<Self, CompactArtifactError> {
        let policy = if with_anchors {
            DebugPolicy::Eager
        } else {
            DebugPolicy::Discard
        };
        let (linked, source) = read_delivery(bytes, &[], archive::installed(), policy, cancel)?;
        if source.is_some() {
            return Err(CompactCodecError::Invalid("unexpected provider source").into());
        }
        Self::from_linked(linked, None, cancel)
    }

    fn load(
        bytes: &[u8],
        deps: &[&[u8]],
        catalog: &Catalog<'_>,
        cancel: &CancellationToken,
    ) -> Result<Self, CompactArtifactError> {
        let (linked, source) = read_delivery(
            bytes,
            deps,
            catalog,
            AdmissionMode::Tooling.policy(),
            cancel,
        )?;
        Self::from_linked(linked, source, cancel)
    }

    fn from_linked(
        linked: archive::Linked,
        source: Option<&[u8]>,
        cancel: &CancellationToken,
    ) -> Result<Self, CompactArtifactError> {
        let mut program = VerifiedCompactProgram::new(linked.program, cancel)?;
        program.attach_debug(linked.debug, cancel)?;
        let mut artifact = Self {
            program,
            fingerprint: OnceLock::new(),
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
                let fingerprint = artifact.executable_fingerprint(cancel)?;
                let package = framing::decode_source(source, manifest, fingerprint, cancel)?;
                package.validate(program, cancel)?;
                Ok(package)
            };
            artifact.source = attachment().ok();
            check_cancel(cancel)?;
        }
        Ok(artifact)
    }
}

fn check_cancel(cancel: &CancellationToken) -> Result<(), CompactCodecError> {
    cancel.check().map_err(|_| CompactCodecError::Cancelled)
}
