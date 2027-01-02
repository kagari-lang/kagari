//! Compiler-free loading and admission of an exact trusted Compact bundle.
use super::{
    AotError, AotPolicy, BUILD_CONTRACT, LibraryOwner, check_cancel, image_digest, load_library,
    read_bounded,
};
use blake3::hash;
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    artifact::{ArtifactKind, CompactArtifact, MAX_ENVELOPE_BYTES},
    native::bundle,
    verify::VerifiedCompactProgram,
};
use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION,
    jit::{JitEntry, JitEntryFn, JitImage},
    native_bundle::{
        BYTECODE_FILE, IMAGE_FILE, MANIFEST_FILE, MAX_PE_IMAGE_BYTES, RELOADABLE_ROW_BYTES,
        RELOADABLE_TABLE, ReloadScope, UpdateMode, companion_file, static_symbol,
    },
};
use kagari_runtime::compact::{
    AotAdmissionError, Engine, Program, Update,
    patch::{Error as PatchError, PatchBase},
};
use libloading::Library;
use std::{fs::File, path::Path, slice, sync::Arc};

/// The complete verified artifact and its optional per-body native implementation.
/// Loading does not install providers or publish a program.
#[derive(Debug)]
pub struct AotBundle {
    artifact: CompactArtifact,
    entries: Vec<Option<JitEntry>>,
    dependent: Vec<usize>,
    owner: Arc<LibraryOwner>,
    updates: UpdateMode,
    scope: ReloadScope,
}

impl AotBundle {
    /// Check the manifest, both digests, the complete bytecode product and every
    /// listed body before opening the DLL. Resolve all symbols before mounting.
    ///
    /// # Safety
    /// The caller must trust the native producer and dependencies to uphold the
    /// update mode, exact body semantics, stack bounds and native ABI without
    /// unwinding. A reloadable image must provide an aligned, readable table
    /// of the declared extent for the lifetime of the library. The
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
        let deployment = verify_deployment(&directory, cancel)?;
        check_cancel(cancel)?;
        // SAFETY: metadata and both digests were checked; the caller guarantees
        // that the same trusted image and dependencies remain at these paths.
        let library = unsafe { load_library(&directory.join(IMAGE_FILE)) }
            .map_err(|error| AotError(format!("open Compact DLL: {}", error.0)))?;
        // SAFETY: the loaded library corresponds to this exact deployment.
        unsafe { Self::resolve(deployment, library, cancel) }
    }

    /// # Safety
    /// The library must implement all verified entries for this deployment
    /// with the declared table extent, alignment and stack bounds.
    unsafe fn resolve(
        deployment: Deployment,
        library: Library,
        cancel: &CancellationToken,
    ) -> Result<Self, AotError> {
        let Deployment {
            artifact,
            bodies,
            updates,
            scope,
        } = deployment;
        let count = artifact.program().program().functions.len();
        let mut entries = Vec::new();
        entries
            .try_reserve_exact(count)
            .map_err(|_| AotError("cannot allocate native body table".into()))?;
        entries.resize_with(count, || None);
        check_cancel(cancel)?;
        let table = match updates {
            UpdateMode::Static => None,
            // SAFETY: the caller guarantees the trusted table layout and extent.
            UpdateMode::Reloadable => Some(unsafe { reloadable_entries(&library, bodies.len())? }),
        };
        let mut dependent = Vec::new();
        for (
            ordinal,
            bundle::VerifiedBody {
                metadata: body,
                local_roots,
            },
        ) in bodies.into_iter().enumerate()
        {
            check_cancel(cancel)?;
            let function = if let Some(table) = table {
                let row = &table[ordinal];
                if row.function != body.function || row.requires_core > 1 {
                    return Err(AotError(format!(
                        "invalid native entry for body {}",
                        body.function
                    )));
                }
                if row.requires_core == 1 {
                    dependent
                        .try_reserve(1)
                        .map_err(|e| AotError(e.to_string()))?;
                    dependent.push(body.function as usize);
                }
                row.entry.ok_or_else(|| {
                    AotError(format!("null native entry for body {}", body.function))
                })?
            } else {
                // The trusted producer exports exactly one spelling. Never
                // infer the dependency from an editable manifest row.
                let resolve = |core| {
                    let name = static_symbol(body.function, core);
                    // SAFETY: the caller vouches for both static entry ABIs.
                    unsafe { library.get::<JitEntryFn>(name.as_bytes()) }.map(|entry| *entry)
                };
                if let Ok(entry) = resolve(true) {
                    dependent
                        .try_reserve(1)
                        .map_err(|e| AotError(e.to_string()))?;
                    dependent.push(body.function as usize);
                    entry
                } else {
                    resolve(false).map_err(|error| {
                        AotError(format!("resolve Compact body {}: {error}", body.function))
                    })?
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
            scope,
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
        let (program, image, updates, scope) = self.admit(engine.has_bundled_core());
        // SAFETY: load associated this image with this exact verifier seal.
        unsafe {
            engine.link_aot(
                program,
                image,
                updates,
                scope,
                policy == AotPolicy::RequireEntry,
                cancel,
            )
        }
    }

    pub(crate) fn prepare(
        self,
        base: PatchBase,
        expected: [u8; 32],
        cancel: &CancellationToken,
    ) -> Result<Update, PatchError> {
        let (product, image, updates, scope) = self.admit(base.has_bundled_core());
        // SAFETY: the image is paired with its own seal and installation.
        unsafe { base.prepare_aot(expected, product, image, updates, scope, cancel) }
    }

    fn admit(self, official: bool) -> (VerifiedCompactProgram, JitImage, UpdateMode, ReloadScope) {
        let (program, _) = self.artifact.into_parts();
        let mut entries = self.entries;
        if !official {
            for index in self.dependent {
                entries[index] = None;
            }
        }
        // SAFETY: the verified entries keep their DLL alive. The producer
        // propagates installed dependencies through private calls.
        let image = unsafe { JitImage::new(entries, self.owner) };
        (program, image, self.updates, self.scope)
    }
}

#[repr(C)]
struct ReloadableEntry {
    function: u32,
    requires_core: u32,
    entry: Option<JitEntryFn>,
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<ReloadableEntry>() == RELOADABLE_ROW_BYTES);

/// # Safety
/// The trusted Win64 image owns an immutable count followed by that many
/// aligned entry records with valid nullable function pointers.
unsafe fn reloadable_entries(
    library: &Library,
    count: usize,
) -> Result<&[ReloadableEntry], AotError> {
    if count > (MAX_PE_IMAGE_BYTES as usize - 8) / RELOADABLE_ROW_BYTES {
        return Err(AotError("native entry table exceeds PE image size".into()));
    }
    // SAFETY: the trusted data export starts with an aligned u64.
    let header = *unsafe { library.get::<*const u64>(RELOADABLE_TABLE.as_bytes()) }
        .map_err(|e| AotError(format!("resolve native entry table: {e}")))?;
    if header.is_null() || unsafe { header.read() } != count as u64 {
        return Err(AotError("native entry count mismatch".into()));
    }
    // SAFETY: the count agrees with the verified manifest and fits a Win64
    // image. The returned borrow cannot outlive the library owning the rows.
    Ok(unsafe { slice::from_raw_parts(header.add(1).cast::<ReloadableEntry>(), count) })
}

#[derive(Debug)]
struct Deployment {
    artifact: CompactArtifact,
    bodies: Vec<bundle::VerifiedBody>,
    updates: UpdateMode,
    scope: ReloadScope,
}

fn verify_deployment(directory: &Path, cancel: &CancellationToken) -> Result<Deployment, AotError> {
    let decoded = bundle::decode_manifest(
        &read_bounded(&directory.join(MANIFEST_FILE), isize::MAX as u64, cancel)?,
        BUILD_CONTRACT,
    )
    .map_err(|error| AotError(error.to_string()))?;
    let manifest = decoded.metadata();
    if manifest.identity.cancellation != EXECUTION_CANCELLATION {
        return Err(AotError(
            "bundle execution cancellation policy mismatch".into(),
        ));
    }
    let bytecode = read_bounded(&directory.join(BYTECODE_FILE), MAX_ENVELOPE_BYTES, cancel)?;
    if hash(&bytecode).as_bytes() != &manifest.identity.bytecode_digest {
        return Err(AotError("bundle bytecode digest mismatch".into()));
    }
    check_cancel(cancel)?;
    if image_digest(
        manifest.identity.updates,
        &manifest.deployment.scope,
        File::open(directory.join(IMAGE_FILE))?,
        cancel,
    )? != manifest.deployment.image_digest
    {
        return Err(AotError(
            "bundle image is empty or its digest differs".into(),
        ));
    }
    let mut files = Vec::new();
    for (index, digest) in manifest.deployment.companions.iter().enumerate() {
        check_cancel(cancel)?;
        let bytes = read_bounded(
            &directory.join(companion_file(index)),
            MAX_ENVELOPE_BYTES,
            cancel,
        )?;
        if hash(&bytes).as_bytes() != digest {
            return Err(AotError("bundle companion digest mismatch".into()));
        }
        files.try_reserve(1).map_err(|e| AotError(e.to_string()))?;
        files.push(bytes);
    }
    let dependencies: Vec<_> = files.iter().map(Vec::as_slice).collect();
    let artifact = CompactArtifact::from_bytes_with_dependencies(&bytecode, &dependencies, cancel)
        .map_err(|error| AotError(error.to_string()))?;
    if artifact.kind() != ArtifactKind::Package {
        return Err(AotError("AOT bundle requires a bytecode package".into()));
    }
    let updates = manifest.identity.updates;
    let scope = manifest.deployment.scope.clone();
    let bodies = bundle::verify_bodies(decoded, artifact.program(), cancel)
        .map_err(|error| AotError(error.to_string()))?;
    Ok(Deployment {
        artifact,
        bodies,
        updates,
        scope,
    })
}

#[cfg(all(test, feature = "source"))]
mod tests;
