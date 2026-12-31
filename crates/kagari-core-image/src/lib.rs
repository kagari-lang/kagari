//! Shared source-free executable evidence for the built-in core and alloc providers.

use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_bytecode::{
    artifact::{CompactArtifact, CompactArtifactError},
    program::sections::Diagnostics,
    wire::CompactCodecError,
};
use kagari_exec::declarations::executable::{ExecutableModule, bundled};
use kagari_image_data::CORE;
use std::{
    ptr,
    sync::{LazyLock, Mutex, OnceLock},
};

/// Bundled Compact artifact and its selector map.
pub static PAIR: (&[u8], &str) = (CORE, include_str!("../core.map"));

static IMAGE: EmbeddedImage = EmbeddedImage::new(PAIR.0);

/// Independent verification of a fixed embedded image, shared by its readers.
/// A cancelled or failed attempt does not publish a seal.
#[doc(hidden)]
pub struct EmbeddedImage {
    bytes: &'static [u8],
    verified: OnceLock<CompactArtifact>,
    late_anchors: OnceLock<Diagnostics>,
    initializing: Mutex<()>,
}

/// Source projection needs checked documents from Debug, not just executable evidence.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct SourceImage<'a> {
    pub artifact: &'a CompactArtifact,
    pub anchors: &'a Diagnostics,
}

impl EmbeddedImage {
    pub const fn new(bytes: &'static [u8]) -> Self {
        Self {
            bytes,
            verified: OnceLock::new(),
            late_anchors: OnceLock::new(),
            initializing: Mutex::new(()),
        }
    }

    /// Provider installation can reuse a tooling admission, but needs no Debug of its own.
    pub fn verified(
        &self,
        cancel: &CancellationToken,
    ) -> Result<&CompactArtifact, CompactArtifactError> {
        self.load(&self.verified, cancel, || {
            CompactArtifact::provider_from_bytes(self.bytes, false, cancel)
        })
    }

    pub fn source(
        &self,
        cancel: &CancellationToken,
    ) -> Result<SourceImage<'_>, CompactArtifactError> {
        let artifact = self.load(&self.verified, cancel, || tooling_image(self.bytes, cancel))?;
        let anchors = match &artifact.program().program().source_manifest {
            Some(anchors) => anchors,
            // A provider already discarded Debug. Read the original image in full,
            // but retain only the checked documents, never a second executable seal.
            None => self.load(&self.late_anchors, cancel, || {
                let (program, _) = tooling_image(self.bytes, cancel)?.into_parts();
                program
                    .into_parts()
                    .program
                    .source_manifest
                    .ok_or(MISSING_ANCHORS.into())
            })?,
        };
        Ok(SourceImage { artifact, anchors })
    }

    fn load<'a, T>(
        &self,
        slot: &'a OnceLock<T>,
        cancel: &CancellationToken,
        admit: impl FnOnce() -> Result<T, CompactArtifactError>,
    ) -> Result<&'a T, CompactArtifactError> {
        cancel.check().map_err(|_| CompactCodecError::Cancelled)?;
        if let Some(value) = slot.get() {
            return Ok(value);
        }
        let _initializing = self
            .initializing
            .lock()
            .expect("embedded image lock poisoned");
        cancel.check().map_err(|_| CompactCodecError::Cancelled)?;
        if let Some(value) = slot.get() {
            return Ok(value);
        }
        let value = admit()?;
        cancel.check().map_err(|_| CompactCodecError::Cancelled)?;
        Ok(slot.get_or_init(|| value))
    }
}

const MISSING_ANCHORS: CompactCodecError =
    CompactCodecError::Invalid("missing library source anchors");

fn tooling_image(
    bytes: &[u8],
    cancel: &CancellationToken,
) -> Result<CompactArtifact, CompactArtifactError> {
    let artifact = CompactArtifact::provider_from_bytes(bytes, true, cancel)?;
    if artifact.program().program().source_manifest.is_none() {
        return Err(MISSING_ANCHORS.into());
    }
    Ok(artifact)
}

/// The official Core image. Its selector map and bindings are admitted separately.
#[doc(hidden)]
pub fn verified(
    cancel: &CancellationToken,
) -> Result<&'static CompactArtifact, CompactArtifactError> {
    IMAGE.verified(cancel)
}

/// The official Core image and its independently checked source anchors.
#[doc(hidden)]
pub fn source(cancel: &CancellationToken) -> Result<SourceImage<'static>, CompactArtifactError> {
    IMAGE.source(cancel)
}

/// Recover the official seal only if the installer actually selected it.
/// Loading a separate image, even an internally consistent one, cannot
/// grant implementation assumptions about the built-in library.
#[doc(hidden)]
pub fn official(artifact: &CompactArtifact) -> Option<&'static CompactArtifact> {
    IMAGE
        .verified
        .get()
        .filter(|image| ptr::eq(*image, artifact))
}

/// Callback-free Core and Alloc provider contracts from the verified Compact image.
pub fn evidence() -> Result<&'static [ExecutableModule], &'static str> {
    static EVIDENCE: LazyLock<Result<Vec<ExecutableModule>, String>> = LazyLock::new(load_evidence);
    EVIDENCE.as_deref().map_err(String::as_str)
}

fn load_evidence() -> Result<Vec<ExecutableModule>, String> {
    let cancel = CancellationToken::default();
    let artifact = verified(&cancel).map_err(|error| error.to_string())?;
    if artifact.source_package().is_some() {
        return Err("bundled Core image must not carry source text".into());
    }
    let product = artifact.program();
    let owners = product
        .program()
        .modules
        .iter()
        .map(|module| &module.identity)
        .filter(|owner| owns(owner));
    bundled::read(
        PAIR.1,
        artifact
            .executable_fingerprint(&cancel)
            .map_err(|e| e.to_string())?,
        owners,
        &cancel,
    )
    .map_err(|error| error.to_string())
}

/// Whether this module belongs to one of the two bundled foundation packages.
pub fn owns(module: &ModuleIdentity) -> bool {
    matches!(module.package().as_str(), "kagari-core" | "kagari-alloc")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelled_load_leaves_the_embedded_image_available_to_other_readers() {
        let image = EmbeddedImage::new(PAIR.0);
        let cancelled = CancellationToken::default();
        cancelled.cancel();
        assert!(matches!(
            image.verified(&cancelled),
            Err(CompactArtifactError::Codec(CompactCodecError::Cancelled))
        ));
        assert!(image.verified.get().is_none());

        let cancel = CancellationToken::default();
        let first = image.verified(&cancel).unwrap();
        assert!(ptr::eq(first, image.verified(&cancel).unwrap()));
        assert!(first.program().program().source_manifest.is_none());
        assert!(first.program().lazy_diagnostics().is_none());
        assert!(!first.program().diagnostics_preserved());
        assert!(matches!(
            image.source(&cancelled),
            Err(CompactArtifactError::Codec(CompactCodecError::Cancelled))
        ));
        assert!(image.late_anchors.get().is_none());
        let projected = image.source(&cancel).unwrap();
        assert!(ptr::eq(first, projected.artifact));
        assert!(!projected.anchors.documents.is_empty());
        assert!(ptr::eq(
            projected.anchors,
            image.source(&cancel).unwrap().anchors
        ));
    }

    #[test]
    fn source_first_shares_the_full_seal_without_granting_official_identity() {
        let cancel = CancellationToken::default();
        let image = EmbeddedImage::new(PAIR.0);
        let source = image.source(&cancel).unwrap();
        let provider = image.verified(&cancel).unwrap();
        assert!(ptr::eq(source.artifact, provider));
        assert!(ptr::eq(
            source.anchors,
            provider
                .program()
                .program()
                .source_manifest
                .as_ref()
                .unwrap()
        ));
        assert!(image.late_anchors.get().is_none());

        let core = verified(&cancel).unwrap();
        assert_eq!(
            provider.executable_fingerprint(&cancel).unwrap(),
            core.executable_fingerprint(&cancel).unwrap()
        );
        assert!(official(provider).is_none());
        assert!(ptr::eq(official(core).unwrap(), core));
        assert!(ptr::eq(super::source(&cancel).unwrap().artifact, core));
        assert!(ptr::eq(official(core).unwrap(), core));
    }

    #[test]
    fn embedded_images_cannot_publish_invalid_bytes_or_a_degraded_source_tail() {
        let cancel = CancellationToken::default();
        let mut bytes = PAIR.0.to_vec();
        bytes[8..12].copy_from_slice(&1u32.to_le_bytes());
        bytes.push(0xff);
        let tailed = EmbeddedImage::new(bytes.leak());
        assert!(tailed.source(&cancel).is_err());
        assert!(tailed.verified(&cancel).is_err());
        assert!(tailed.verified.get().is_none());

        let truncated = EmbeddedImage::new(&PAIR.0[..PAIR.0.len() - 1]);
        assert!(matches!(
            truncated.verified(&cancel),
            Err(CompactArtifactError::Codec(CompactCodecError::Invalid(_)))
        ));
        assert!(truncated.verified.get().is_none());
    }
}
