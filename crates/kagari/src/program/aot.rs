//! Prepare and atomically publish a trusted Windows x64 deployment bundle.
use crate::aot::{AotError, BUILD_CONTRACT, check_cancel, read_bounded};
use blake3::hash;
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    artifact::CompactArtifact,
    native::{
        bundle,
        jit::{CallPolicy, project},
    },
    verify::ClosureEntry,
};
use kagari_codegen_cranelift::CraneliftBackend;
use kagari_exec::{
    ids::FunctionRef,
    native_bundle::{
        BYTECODE_FILE, IMAGE_FILE, MANIFEST_FILE, MAX_IMAGE_BYTES, NativeBody,
        NativeBundleManifest, symbol,
    },
};
use std::{
    env,
    fs::{self, File},
    io::{BufWriter, Write},
    path::Path,
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};

/// Unpublished object and complete bytecode image, bound by a deployment manifest.
#[derive(Debug)]
pub struct AotBuild {
    object: Vec<u8>,
    bytecode: Vec<u8>,
    manifest: NativeBundleManifest,
    has_normal_entry: bool,
}

impl AotBuild {
    /// Compile the eligible bodies of an independently verified artifact.
    /// Returns `None` when there is no body to emit; a library needs no `main`.
    pub fn prepare(
        artifact: CompactArtifact,
        cancel: &CancellationToken,
    ) -> Result<Option<Self>, AotError> {
        check_cancel(cancel)?;
        let backend =
            CraneliftBackend::for_aot().map_err(|error| AotError(format!("{error:?}")))?;
        let program = artifact.program();
        let draft = program.program();
        let projected = (0..draft.functions.len())
            .map(|index| {
                project(
                    program,
                    FunctionRef::new(index),
                    CallPolicy::Canonical,
                    cancel,
                )
            })
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| AotError(error.to_string()))?;
        if projected.iter().all(Option::is_none) {
            return Ok(None);
        }
        let product = backend
            .emit_compact_object(&projected, cancel)
            .map_err(|error| AotError(format!("{error:?}")))?;
        if product.bodies.len() != draft.functions.len() || product.bytes.is_empty() {
            return Err(AotError(
                "object does not match the projected body table".into(),
            ));
        }
        let mut bodies = Vec::new();
        let mut has_normal_entry = false;
        for (index, body) in product.bodies.into_iter().enumerate() {
            check_cancel(cancel)?;
            if body.is_some() != projected[index].is_some() {
                return Err(AotError(
                    "object does not match projected body eligibility".into(),
                ));
            }
            let Some(body) = body else { continue };
            let function = FunctionRef::new(index);
            let module = program.owner_module(function).expect("verified body owner");
            let identity = &draft.functions[index].identity;
            has_normal_entry |= draft.exports.entry.as_ref().is_some_and(|entry| {
                identity.arguments.is_empty() && identity.named_declaration() == Some(entry)
            });
            bodies.push(NativeBody {
                function: index as u32,
                module: module.index() as u32,
                entry_pc: program
                    .closure_entry(function)
                    .map_or(0, ClosureEntry::entry_pc) as u32,
                stack_bytes: body.stack_bytes,
                code_bytes: body.code_bytes,
            });
        }
        let bytecode = artifact
            .to_bytes(cancel)
            .map_err(|error| AotError(error.to_string()))?;
        let manifest =
            NativeBundleManifest::new(BUILD_CONTRACT, *hash(&bytecode).as_bytes(), bodies);
        bundle::validate_manifest(&manifest, BUILD_CONTRACT)
            .map_err(|error| AotError(error.to_string()))?;
        Ok(Some(Self {
            object: product.bytes,
            bytecode,
            manifest,
            has_normal_entry,
        }))
    }

    pub fn has_normal_entry(&self) -> bool {
        self.has_normal_entry
    }

    /// Link with `lld-link` (or `KAGARI_AOT_LINKER`) in a private staging directory.
    /// The destination must be absent; neither failure nor cancellation publishes a bundle.
    pub fn publish(self, destination: &Path, cancel: &CancellationToken) -> Result<(), AotError> {
        self.publish_with(destination, cancel, link_dll)
    }

    fn publish_with(
        self,
        destination: &Path,
        cancel: &CancellationToken,
        link: impl FnOnce(&Path, &Path, &Path) -> Result<(), AotError>,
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
            let exports = staging.join("program.def");
            let image = staging.join(IMAGE_FILE);
            fs::write(&object, &self.object)?;
            let mut definitions = BufWriter::new(File::create(&exports)?);
            writeln!(definitions, "EXPORTS")?;
            for body in &self.manifest.bodies {
                check_cancel(cancel)?;
                writeln!(definitions, "  {}", symbol(body.function))?;
            }
            definitions.flush()?;
            drop(definitions);
            link(&object, &exports, &image)?;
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
            fs::remove_file(exports)?;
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

fn link_dll(object: &Path, exports: &Path, image: &Path) -> Result<(), AotError> {
    let linker = env::var_os("KAGARI_AOT_LINKER").unwrap_or_else(|| "lld-link".into());
    // A definition file avoids putting a symbol for every body on the Windows command line.
    let result = Command::new(&linker)
        .args([
            "/DLL",
            "/NOENTRY",
            "/NODEFAULTLIB",
            "/MACHINE:X64",
            "/NOLOGO",
            "/NOIMPLIB",
        ])
        .arg(format!("/OUT:{}", image.display()))
        .arg(format!("/DEF:{}", exports.display()))
        .arg(object)
        .output()
        .map_err(|error| {
            AotError(format!(
                "cannot run linker {linker:?}: {error}; set KAGARI_AOT_LINKER"
            ))
        })?;
    if !result.status.success() {
        return Err(AotError(format!(
            "linker failed ({}): {}{}",
            result.status,
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        )));
    }
    Ok(())
}

static NEXT_STAGING: AtomicU64 = AtomicU64::new(0);

#[cfg(all(test, feature = "source", windows))]
mod tests;
