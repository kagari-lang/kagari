//! Compiler-free loading and admission of an exact trusted Compact bundle.
use super::{
    AotError, AotPolicy, BUILD_CONTRACT, LibraryOwner, check_cancel, core_symbol, image_digest,
    load_library, read_bounded,
};
use blake3::hash;
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    artifact::{ArtifactKind, CompactArtifact, MAX_ENVELOPE_BYTES},
    native::bundle,
};
use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION,
    jit::{JitEntry, JitEntryFn, JitImage},
    native_bundle::{BYTECODE_FILE, IMAGE_FILE, MANIFEST_FILE, UpdateMode, symbol},
};
use kagari_runtime::compact::{AotAdmissionError, Engine, Program};
use std::{fs::File, path::Path, sync::Arc};

/// The complete verified artifact and its optional per-body native implementation.
/// Loading does not install providers or publish a program.
#[derive(Debug)]
pub struct AotBundle {
    artifact: CompactArtifact,
    entries: Vec<Option<JitEntry>>,
    dependent: Vec<usize>,
    owner: Arc<LibraryOwner>,
    updates: UpdateMode,
}

impl AotBundle {
    /// Check the manifest, both digests, the complete bytecode product and every
    /// listed body before opening the DLL. Resolve all symbols before mounting.
    ///
    /// # Safety
    /// The caller must trust the native producer and dependencies to uphold the
    /// update mode, exact body semantics, stack bounds and native ABI without unwinding. The
    /// absolute deployment directory and dependencies must remain immutable,
    /// including path resolution, through verification and all retained uses.
    /// Digests do not authenticate a publisher. The OS can execute initialization
    /// and destruction code.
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
        let Deployment {
            artifact,
            bodies,
            updates,
        } = verify_deployment(&directory, cancel)?;
        let count = artifact.program().program().functions.len();
        let mut entries = Vec::new();
        entries
            .try_reserve_exact(count)
            .map_err(|_| AotError("cannot allocate native body table".into()))?;
        entries.resize_with(count, || None);
        check_cancel(cancel)?;
        // SAFETY: metadata and both digests were checked; the caller guarantees
        // that the same trusted image and dependencies remain at these paths.
        let library = unsafe { load_library(&directory.join(IMAGE_FILE)) }
            .map_err(|error| AotError(format!("open Compact DLL: {}", error.0)))?;
        let mut dependent = Vec::new();
        for bundle::VerifiedBody {
            metadata: body,
            local_roots,
        } in bodies
        {
            check_cancel(cancel)?;
            let name = symbol(body.function);
            // SAFETY: load's caller vouches for the exported function's ABI,
            // stack bound and exact correspondence to this verified body.
            let function = unsafe { library.get::<JitEntryFn>(name.as_bytes()) };
            let function = match function {
                Ok(entry) => *entry,
                Err(_) if updates == UpdateMode::Reloadable => {
                    let name = core_symbol(body.function);
                    // SAFETY: the guarded export uses the same ABI and owner.
                    let entry =
                        unsafe { library.get::<JitEntryFn>(name.as_bytes()) }.map_err(|error| {
                            AotError(format!("resolve Compact body {}: {error}", body.function))
                        })?;
                    dependent
                        .try_reserve(1)
                        .map_err(|e| AotError(e.to_string()))?;
                    dependent.push(body.function as usize);
                    *entry
                }
                Err(error) => {
                    return Err(AotError(format!(
                        "resolve Compact body {}: {error}",
                        body.function
                    )));
                }
            };
            // SAFETY: admission derived the map from this exact body at
            // original word PCs. The DLL exports no private leaf pointers.
            entries[body.function as usize] = Some(unsafe {
                JitEntry::new(
                    function,
                    body.stack_bytes as usize,
                    body.code_bytes as usize,
                )
                .with_linkage(local_roots, None)
            });
        }
        check_cancel(cancel)?;

        Ok(Self {
            artifact,
            entries,
            dependent,
            owner: Arc::new(LibraryOwner { _library: library }),
            updates,
        })
    }

    pub fn artifact(&self) -> &CompactArtifact {
        &self.artifact
    }

    /// Link against installed providers and atomically mount the verified image.
    pub fn link(
        self,
        engine: &Engine,
        policy: AotPolicy,
        cancel: &CancellationToken,
    ) -> Result<Program, AotAdmissionError> {
        let (program, _) = self.artifact.into_parts();
        let mut entries = self.entries;
        if !engine.has_bundled_core() {
            for index in self.dependent {
                entries[index] = None;
            }
        }
        // SAFETY: the verified entries keep their DLL alive. Reloadable
        // ordinary calls go through Runtime, so omitted bodies cannot be
        // reached via a private edge from a surviving entry.
        let image = unsafe { JitImage::new(entries, self.owner) };
        // SAFETY: load associated this image with this exact verifier seal.
        unsafe {
            engine.link_aot(
                program,
                image,
                self.updates,
                policy == AotPolicy::RequireEntry,
                cancel,
            )
        }
    }
}

#[derive(Debug)]
struct Deployment {
    artifact: CompactArtifact,
    bodies: Vec<bundle::VerifiedBody>,
    updates: UpdateMode,
}

fn verify_deployment(directory: &Path, cancel: &CancellationToken) -> Result<Deployment, AotError> {
    let decoded = bundle::decode_manifest(
        &read_bounded(&directory.join(MANIFEST_FILE), isize::MAX as u64, cancel)?,
        BUILD_CONTRACT,
    )
    .map_err(|error| AotError(error.to_string()))?;
    let manifest = decoded.metadata();
    if manifest.cancellation != EXECUTION_CANCELLATION {
        return Err(AotError(
            "bundle execution cancellation policy mismatch".into(),
        ));
    }
    let bytecode = read_bounded(&directory.join(BYTECODE_FILE), MAX_ENVELOPE_BYTES, cancel)?;
    if hash(&bytecode).as_bytes() != &manifest.bytecode_digest {
        return Err(AotError("bundle bytecode digest mismatch".into()));
    }
    check_cancel(cancel)?;
    if image_digest(
        manifest.updates,
        File::open(directory.join(IMAGE_FILE))?,
        cancel,
    )? != manifest.image_digest
    {
        return Err(AotError(
            "bundle image is empty or its digest differs".into(),
        ));
    }
    let artifact = CompactArtifact::from_bytes(&bytecode, cancel)
        .map_err(|error| AotError(error.to_string()))?;
    if artifact.kind() != ArtifactKind::Package {
        return Err(AotError("AOT bundle requires a bytecode package".into()));
    }
    let updates = manifest.updates;
    let bodies = bundle::verify_bodies(decoded, artifact.program(), cancel)
        .map_err(|error| AotError(error.to_string()))?;
    Ok(Deployment {
        artifact,
        bodies,
        updates,
    })
}

#[cfg(all(test, feature = "source"))]
mod tests;
