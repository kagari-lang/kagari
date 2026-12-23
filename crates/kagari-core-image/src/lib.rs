//! Shared source-free executable evidence for the built-in core and alloc providers.

use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_bytecode::{
    artifact::{CompactArtifact, CompactArtifactError},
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
    initializing: Mutex<()>,
}

impl EmbeddedImage {
    pub const fn new(bytes: &'static [u8]) -> Self {
        Self {
            bytes,
            verified: OnceLock::new(),
            initializing: Mutex::new(()),
        }
    }

    pub fn verified(
        &self,
        cancel: &CancellationToken,
    ) -> Result<&CompactArtifact, CompactArtifactError> {
        cancel.check().map_err(|_| CompactCodecError::Cancelled)?;
        if let Some(artifact) = self.verified.get() {
            return Ok(artifact);
        }
        let _initializing = self
            .initializing
            .lock()
            .expect("embedded image lock poisoned");
        cancel.check().map_err(|_| CompactCodecError::Cancelled)?;
        if let Some(artifact) = self.verified.get() {
            return Ok(artifact);
        }
        let artifact = CompactArtifact::from_bytes(self.bytes, cancel)?;
        Ok(self.verified.get_or_init(|| artifact))
    }
}

/// The official Core image. Its selector map and bindings are admitted separately.
#[doc(hidden)]
pub fn verified(
    cancel: &CancellationToken,
) -> Result<&'static CompactArtifact, CompactArtifactError> {
    IMAGE.verified(cancel)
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
    }
}
