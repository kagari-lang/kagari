//! Build and publish a single-entry deployment bundle.
mod compact;
use crate::aot::{AotError, BUILD_CONTRACT, check_cancel, read_bounded};
use blake3::hash;
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::compact::native::bundle;
use kagari_exec::native_bundle::{
    BYTECODE_FILE, IMAGE_FILE, MANIFEST_FILE, MAX_IMAGE_BYTES, NativeBundleManifest,
};
use std::{
    fs,
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};
#[cfg(all(
    test,
    feature = "source",
    target_arch = "x86_64",
    target_os = "windows",
    target_env = "msvc"
))]
use {
    crate::program::Compilation,
    kagari_bytecode::artifact::KbcArtifact,
    kagari_codegen::{BackendFunctionInput, object::ObjectBackend},
    kagari_exec::{
        abi::{
            native::{ExecutableEntryPoint, NativeLinkDescription},
            version::{KAGARI_RUNTIME_ABI_VERSION, KAGARI_RUNTIME_HELPER_ABI_VERSION},
        },
        native_bundle::TARGET,
    },
    kagari_mir::ids::InstanceId,
    kagari_runtime::module::entry::ProgramEntry,
};

/// Unpublished object and metadata, ready for a platform linker.
/// Publication uses a fresh destination directory and never overwrites a deployment.
#[derive(Debug)]
pub struct AotBuild {
    object: Vec<u8>,
    bytecode: Vec<u8>,
    manifest: NativeBundleManifest,
    points: Points,
}

#[derive(Debug)]
enum Points {
    #[cfg(all(
        test,
        feature = "source",
        target_arch = "x86_64",
        target_os = "windows",
        target_env = "msvc"
    ))]
    MirOrigins,
    CompactWords,
}

impl AotBuild {
    /// Emit one entry from a checked source compilation's matched bytecode and MIR.
    /// Requires source preparation with `retain_native_input: true`; missing input,
    /// unsupported entries and backend contract mismatches are build errors.
    #[cfg(all(
        test,
        feature = "source",
        target_arch = "x86_64",
        target_os = "windows",
        target_env = "msvc"
    ))]
    pub(crate) fn compile(
        compilation: Compilation,
        entry: ProgramEntry<'_>,
        backend: &mut dyn ObjectBackend,
        cancel: &CancellationToken,
    ) -> Result<Self, AotError> {
        check_cancel(cancel)?;
        let missing_input = || {
            AotError("AOT build requires a source compilation with retained native input".into())
        };
        let bytecode = compilation.aot_bytecode().ok_or_else(missing_input)?;
        let mir = compilation.mir.as_ref().ok_or_else(missing_input)?;
        let target = entry
            .resolve_program(compilation.program().bytecode())
            .ok_or_else(|| AotError("selected AOT entry does not exist".into()))?;
        let links = NativeLinkDescription::scalar();
        let input = BackendFunctionInput::new(
            &mir.modules()[target.module.index()],
            InstanceId::new(target.function.index()),
            &links,
        )
        .ok_or_else(|| AotError("entry missing from MIR".into()))?;
        let configuration = backend.configuration();
        if configuration.target.triple != TARGET
            || configuration.target.pointer_width != 64
            || configuration.backend.as_str() != "cranelift"
            || configuration.target.features != ["sse2"]
        {
            return Err(AotError(
                "AOT requires baseline Windows x64 backend configuration".into(),
            ));
        }
        let product = backend
            .emit_object(input)
            .map_err(|e| AotError(format!("native object compilation: {e:?}")))?;
        let code = &product.artifact.code;
        if backend.configuration() != configuration
            || code.target != configuration.target
            || code.backend != configuration.backend
            || product.artifact.function != target.function
            || code.runtime_abi_version != KAGARI_RUNTIME_ABI_VERSION
            || code.runtime_helper_abi_version != KAGARI_RUNTIME_HELPER_ABI_VERSION
            || product
                .artifact
                .safepoints
                .iter()
                .any(|point| !point.stack_map.live_slots.is_empty())
        {
            return Err(AotError(
                "object product differs from requested contract".into(),
            ));
        }
        let ExecutableEntryPoint::Symbol(symbol) = &code.entry else {
            return Err(AotError("object entry must be symbolic".into()));
        };
        // Export the sealed bytecode, including diagnostic origins, without source or MIR.
        let bytecode = KbcArtifact::from_verified(bytecode.clone(), Default::default(), cancel)
            .map_err(|e| AotError(e.to_string()))?
            .to_bytes()
            .map_err(|e| AotError(e.to_string()))?;
        let manifest = NativeBundleManifest {
            magic: *b"KGAO",
            format: 1,
            build_contract: BUILD_CONTRACT.into(),
            runtime_abi: KAGARI_RUNTIME_ABI_VERSION.into(),
            helper_abi: KAGARI_RUNTIME_HELPER_ABI_VERSION.into(),
            backend: configuration.backend.to_string(),
            target: configuration.target.triple,
            pointer_width: 64,
            cpu_features: configuration.target.features,
            backend_options: configuration.options,
            bytecode_digest: *hash(&bytecode).as_bytes(),
            image_digest: [0; 32],
            export: match entry {
                ProgramEntry::Main => None,
                ProgramEntry::Export(path) => Some(path.into()),
            },
            module: target.module.index() as u32,
            function: target.function.index() as u32,
            symbol: symbol.clone(),
            safepoints: product
                .artifact
                .safepoints
                .iter()
                .map(|point| point.instruction_offset as u32)
                .collect(),
            overflow_points: code
                .traps
                .iter()
                .map(|point| point.instruction_offset as u32)
                .collect(),
        };
        manifest.validate().map_err(AotError)?;
        check_cancel(cancel)?;
        Ok(Self {
            object: product.bytes,
            bytecode,
            manifest,
            points: Points::MirOrigins,
        })
    }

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
            let manifest = match self.points {
                #[cfg(all(
                    test,
                    feature = "source",
                    target_arch = "x86_64",
                    target_os = "windows",
                    target_env = "msvc"
                ))]
                Points::MirOrigins => manifest.encode().map_err(AotError)?,
                Points::CompactWords => bundle::encode_manifest(&manifest, BUILD_CONTRACT)
                    .map_err(|error| AotError(error.to_string()))?,
            };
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
