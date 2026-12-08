//! Compiler-free loading of a trusted Compact bundle, before kernel installation.
use super::{AotError, BUILD_CONTRACT, LibraryOwner, check_cancel, load_library, read_bounded};
use blake3::hash;
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    compact::{artifact::CompactArtifact, native::bundle, wire::MAX_FILE_BYTES},
    program::ModuleRef,
};
use kagari_exec::{
    abi::{native::ExecutableEntryPoint, native_call::JitCompiledFunction},
    native::{ExecutableFunctionArtifact, NativeCompilationProduct},
    native_bundle::{
        BYTECODE_FILE, IMAGE_FILE, MANIFEST_FILE, MAX_IMAGE_BYTES, MAX_MANIFEST_BYTES,
        NativeBundleManifest,
    },
};
use kagari_runtime::compact::{Engine, Program};
use std::{path::Path, sync::Arc};

/// One digest-bound Compact artifact and its verified native entry. The DLL
/// owner stays with the exact verifier seal until both are linked into an engine.
#[derive(Debug)]
pub struct AotBundle {
    artifact: CompactArtifact,
    owner_module: ModuleRef,
    native: NativeCompilationProduct,
}

impl AotBundle {
    /// Independently verify the manifest, digests, complete Compact artifact,
    /// normal artifact entry, owner and exact word-PC metadata before opening
    /// the DLL. Named export bundles are not accepted by this entry path.
    ///
    /// # Safety
    /// The caller must trust the native producer and all image dependencies to
    /// uphold the exact function semantics and native ABI without unwinding.
    /// The absolute deployment directory, including path resolution and image
    /// dependencies, must remain immutable through verification, loading and
    /// all retained uses. Digests do not authenticate a publisher. The OS can
    /// run library initialization and destruction code.
    pub unsafe fn load(directory: &Path, cancel: &CancellationToken) -> Result<Self, AotError> {
        check_cancel(cancel)?;
        if !directory.is_absolute() {
            return Err(AotError("bundle path must be absolute".into()));
        }
        if !cfg!(all(
            target_arch = "x86_64",
            target_os = "windows",
            target_env = "msvc"
        )) {
            return Err(AotError(
                "AOT loading currently requires x86_64 Windows MSVC".into(),
            ));
        }
        let directory = directory.canonicalize()?;
        let (manifest, artifact, mut descriptor) = verify_deployment(&directory, cancel)?;
        check_cancel(cancel)?;
        // SAFETY: all correspondence checks are complete; load's caller guarantees
        // the same trusted image and dependencies remain at these paths.
        let library = unsafe { load_library(&directory.join(IMAGE_FILE)) }
            .map_err(|error| AotError(format!("open Compact DLL: {}", error.0)))?;
        // SAFETY: the caller also vouches for the exported function's exact ABI.
        let address = *unsafe { library.get::<JitCompiledFunction>(manifest.symbol.as_bytes()) }
            .map_err(|error| AotError(format!("resolve Compact entry: {error}")))?
            as usize;
        check_cancel(cancel)?;
        descriptor.code.entry = ExecutableEntryPoint::Native {
            symbol: manifest.symbol,
            address,
        };
        Ok(Self {
            artifact,
            owner_module: ModuleRef::new(manifest.module as usize),
            native: NativeCompilationProduct {
                artifact: descriptor,
                owner: Arc::new(LibraryOwner { _library: library }),
            },
        })
    }

    pub fn artifact(&self) -> &CompactArtifact {
        &self.artifact
    }

    /// Link against the engine's installed providers. The returned program
    /// retains the DLL and requires native execution for its normal entry.
    pub fn link(self, engine: &Engine, cancel: &CancellationToken) -> Result<Program, AotError> {
        let (program, _) = self.artifact.into_parts();
        // SAFETY: the trusted loader established exact image correspondence.
        // The engine consumes that same seal and retains the library owner.
        unsafe { engine.link_native_entry(program, self.owner_module, self.native, cancel) }
            .map_err(|error| AotError(error.to_string()))
    }
}

fn verify_deployment(
    directory: &Path,
    cancel: &CancellationToken,
) -> Result<
    (
        NativeBundleManifest,
        CompactArtifact,
        ExecutableFunctionArtifact,
    ),
    AotError,
> {
    let manifest = bundle::decode_manifest(
        &read_bounded(&directory.join(MANIFEST_FILE), MAX_MANIFEST_BYTES)?,
        BUILD_CONTRACT,
    )
    .map_err(|error| AotError(error.to_string()))?;
    if manifest.export.is_some() {
        return Err(AotError(
            "Compact AOT requires the normal artifact entry, not a named export".into(),
        ));
    }
    let bytecode = read_bounded(&directory.join(BYTECODE_FILE), MAX_FILE_BYTES as u64)?;
    if hash(&bytecode).as_bytes() != &manifest.bytecode_digest {
        return Err(AotError("bundle bytecode digest mismatch".into()));
    }
    check_cancel(cancel)?;
    let image = read_bounded(&directory.join(IMAGE_FILE), MAX_IMAGE_BYTES)?;
    if image.is_empty() || hash(&image).as_bytes() != &manifest.image_digest {
        return Err(AotError(
            "bundle image is empty or its digest differs".into(),
        ));
    }
    drop(image);
    let artifact = CompactArtifact::from_bytes(&bytecode, cancel)
        .map_err(|error| AotError(error.to_string()))?;
    let descriptor = bundle::verify_entry(&manifest, artifact.program(), cancel)
        .map_err(|error| AotError(error.to_string()))?;
    Ok((manifest, artifact, descriptor))
}

#[cfg(all(test, feature = "source"))]
mod tests;
