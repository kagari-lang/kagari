//! Build and publish a single-entry deployment bundle.
mod compact;
use crate::aot::{AotError, BUILD_CONTRACT, check_cancel, read_bounded};
use blake3::hash;
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::native::bundle;
use kagari_exec::native_bundle::{
    BYTECODE_FILE, IMAGE_FILE, MANIFEST_FILE, MAX_IMAGE_BYTES, NativeBundleManifest,
};
use std::{
    fs,
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};
/// Unpublished object and metadata, ready for a platform linker.
/// Publication uses a fresh destination directory and never overwrites a deployment.
#[derive(Debug)]
pub struct AotBuild {
    object: Vec<u8>,
    bytecode: Vec<u8>,
    manifest: NativeBundleManifest,
}

impl AotBuild {
    pub fn object(&self) -> &[u8] {
        &self.object
    }

    pub fn symbol(&self) -> &str {
        &self.manifest.symbol
    }

    /// Invoke the supplied linker in a staging directory, then publish atomically.
    /// The destination must be absent; a failed link never replaces existing output.
    /// The callback receives the object path, DLL output path and exported symbol.
    pub fn publish(
        self,
        destination: &Path,
        cancel: &CancellationToken,
        link: impl FnOnce(&Path, &Path, &str) -> Result<(), AotError>,
    ) -> Result<(), AotError> {
        check_cancel(cancel)?;
        if destination.exists() {
            return Err(AotError("bundle destination already exists".into()));
        }
        let parent = destination
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent)?;
        let parent = parent.canonicalize()?;
        let staging = parent.join(format!(
            ".kagari-aot-{}-{}",
            std::process::id(),
            NEXT_STAGING.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&staging)?;
        let result = (|| {
            let object = staging.join("program.obj");
            let image = staging.join(IMAGE_FILE);
            fs::write(&object, &self.object)?;
            link(&object, &image, self.symbol())?;
            check_cancel(cancel)?;
            let image_bytes = read_bounded(&image, MAX_IMAGE_BYTES)?;
            if image_bytes.is_empty() {
                return Err(AotError("linker emitted an empty image".into()));
            }
            let mut manifest = self.manifest;
            manifest.image_digest = *hash(&image_bytes).as_bytes();
            fs::write(staging.join(BYTECODE_FILE), &self.bytecode)?;
            let manifest = bundle::encode_manifest(&manifest, BUILD_CONTRACT)
                .map_err(|error| AotError(error.to_string()))?;
            fs::write(staging.join(MANIFEST_FILE), manifest)?;
            fs::remove_file(object)?;
            check_cancel(cancel)?;
            fs::rename(&staging, destination)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_dir_all(&staging);
        }
        result
    }
}

static NEXT_STAGING: AtomicU64 = AtomicU64::new(0);
