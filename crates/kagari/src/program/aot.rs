//! Prepare and atomically publish a trusted Windows x64 deployment bundle.
use crate::aot::{AotError, BUILD_CONTRACT, check_cancel, image_digest, read_bounded};
use blake3::hash;
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    artifact::{ArtifactKind, CompactArtifact},
    native::{
        bundle,
        jit::{CallPolicy, project_image},
    },
    verify::ClosureEntry,
};
use kagari_codegen::{
    diagnostic::BackendCompileError,
    object::{NativeObjectProduct, ObjectBody},
};
use kagari_codegen_cranelift::CraneliftBackend;
use kagari_codegen_llvm::{
    Module, Unsupported, emit_ir,
    win64::{MachineOutput, tools},
};
use kagari_exec::{
    ids::FunctionRef,
    native_bundle::{
        BYTECODE_FILE, IMAGE_FILE, MANIFEST_FILE, MAX_IMAGE_BYTES, NativeBody,
        NativeBundleManifest, UpdateMode, symbol,
    },
};
use std::{
    env,
    ffi::OsString,
    fs::{self, File},
    io::{BufWriter, Write},
    path::Path,
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};

/// Producer and binding model for a Windows x64 bundle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AotBackend {
    /// Reloadable, built on Windows x64 MSVC.
    Cranelift,
    /// Static, built with the pinned external LLVM tools.
    Llvm,
}

#[derive(Debug)]
enum Product {
    Cranelift(NativeObjectProduct),
    Llvm(Module),
}

#[derive(Debug)]
struct Export {
    function: u32,
    module: u32,
    entry_pc: u32,
}

/// An exact bytecode package and the selected native exports before linking.
#[derive(Debug)]
pub struct AotBuild {
    product: Product,
    bytecode: Vec<u8>,
    exports: Vec<Export>,
    has_normal_entry: bool,
}

fn backend_error(error: BackendCompileError) -> AotError {
    let messages: Vec<_> = error.diagnostics.into_iter().map(|d| d.message).collect();
    AotError(messages.join("\n"))
}

impl AotBuild {
    /// Prepare a baseline object or an LLVM module for a verified package.
    /// Returns `None` when there is no body to emit. A library needs no `main`.
    pub fn prepare(
        artifact: CompactArtifact,
        backend: AotBackend,
        cancel: &CancellationToken,
    ) -> Result<Option<Self>, AotError> {
        check_cancel(cancel)?;
        if artifact.kind() != ArtifactKind::Package {
            return Err(AotError("AOT bundle requires a bytecode package".into()));
        }
        let program = artifact.program();
        let projected = project_image(program, CallPolicy::Canonical, cancel)
            .map_err(|error| AotError(error.to_string()))?;
        if projected.iter().all(Option::is_none) {
            return Ok(None);
        }
        let product = match backend {
            AotBackend::Cranelift => {
                let object = CraneliftBackend::for_aot()
                    .map_err(|error| AotError(error.to_string()))?
                    .emit_compact_object(&projected, cancel)
                    .map_err(backend_error)?;
                if object.bytes.is_empty()
                    || object
                        .bodies
                        .iter()
                        .map(Option::is_some)
                        .ne(projected.iter().map(Option::is_some))
                {
                    return Err(AotError(
                        "object does not match the projected body table".into(),
                    ));
                }
                Product::Cranelift(object)
            }
            AotBackend::Llvm => Product::Llvm(
                emit_ir(&projected, Unsupported::Interpret, cancel).map_err(backend_error)?,
            ),
        };
        drop(projected);
        Self::from_product(&artifact, product, cancel)
    }

    fn from_product(
        artifact: &CompactArtifact,
        product: Product,
        cancel: &CancellationToken,
    ) -> Result<Option<Self>, AotError> {
        let program = artifact.program();
        let draft = program.program();
        let mut exports = Vec::new();
        let mut has_normal_entry = false;
        for (index, body) in draft.functions.iter().enumerate() {
            check_cancel(cancel)?;
            let selected = match &product {
                Product::Cranelift(object) => object.bodies[index].is_some(),
                Product::Llvm(module) => module.selected[index],
            };
            if !selected {
                continue;
            }
            let function = FunctionRef::new(index);
            let module = program.owner_module(function).expect("verified body owner");
            let identity = &body.identity;
            has_normal_entry |= draft.exports.entry.as_ref().is_some_and(|entry| {
                identity.arguments.is_empty() && identity.named_declaration() == Some(entry)
            });
            exports.push(Export {
                function: index as u32,
                module: module.index() as u32,
                entry_pc: program
                    .closure_entry(function)
                    .map_or(0, ClosureEntry::entry_pc) as u32,
            });
        }
        if exports.is_empty() {
            return Ok(None);
        }
        let bytecode = artifact
            .to_bytes(cancel)
            .map_err(|error| AotError(error.to_string()))?;
        Ok(Some(Self {
            product,
            bytecode,
            exports,
            has_normal_entry,
        }))
    }

    pub fn has_normal_entry(&self) -> bool {
        self.has_normal_entry
    }

    /// Link with `lld-link` (or `KAGARI_AOT_LINKER`) in a private staging directory.
    /// The destination must be absent; neither failure nor cancellation publishes a bundle.
    pub fn publish(self, destination: &Path, cancel: &CancellationToken) -> Result<(), AotError> {
        let llvm = matches!(self.product, Product::Llvm(_));
        self.publish_with(destination, cancel, |work, probe, image| {
            let linker = env::var_os("KAGARI_AOT_LINKER").unwrap_or_else(|| "lld-link".into());
            if llvm {
                tools::check_version(Path::new(&linker), cancel).map_err(backend_error)?;
            }
            link_dll(Path::new(&linker), work, probe, image)
        })
    }

    fn publish_with(
        self,
        destination: &Path,
        cancel: &CancellationToken,
        link: impl FnOnce(&Path, bool, &Path) -> Result<(), AotError>,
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
            let work = staging.join("work");
            fs::create_dir(&work)?;
            let image = staging.join(IMAGE_FILE);
            let mut definitions = BufWriter::new(File::create(work.join("program.def"))?);
            writeln!(definitions, "EXPORTS")?;
            for export in &self.exports {
                check_cancel(cancel)?;
                writeln!(definitions, "  {}", symbol(export.function))?;
            }
            definitions.flush()?;
            drop(definitions);
            let linked = self.product.link(&work, &image, cancel, link)?;
            let mut bodies = Vec::with_capacity(self.exports.len());
            for export in self.exports {
                check_cancel(cancel)?;
                let body = linked.evidence[export.function as usize]
                    .ok_or_else(|| AotError("missing machine evidence".into()))?;
                bodies.push(NativeBody {
                    function: export.function,
                    module: export.module,
                    entry_pc: export.entry_pc,
                    stack_bytes: body.stack_bytes,
                    code_bytes: body.code_bytes,
                });
            }
            let mut manifest = NativeBundleManifest::new(
                BUILD_CONTRACT,
                linked.updates,
                *hash(&self.bytecode).as_bytes(),
                bodies,
            );
            manifest.image_digest = image_digest(linked.updates, &linked.bytes);
            fs::write(staging.join(BYTECODE_FILE), &self.bytecode)?;
            let manifest = bundle::encode_manifest(&manifest, BUILD_CONTRACT)
                .map_err(|error| AotError(error.to_string()))?;
            fs::write(staging.join(MANIFEST_FILE), manifest)?;
            fs::remove_dir_all(work)?;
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

struct Linked {
    updates: UpdateMode,
    evidence: Vec<Option<ObjectBody>>,
    bytes: Vec<u8>,
}

impl Product {
    fn link(
        self,
        work: &Path,
        image: &Path,
        cancel: &CancellationToken,
        link: impl FnOnce(&Path, bool, &Path) -> Result<(), AotError>,
    ) -> Result<Linked, AotError> {
        let link_image = |probe| {
            check_cancel(cancel)?;
            link(work, probe, image)?;
            check_cancel(cancel)?;
            let bytes = read_bounded(image, MAX_IMAGE_BYTES)?;
            if bytes.is_empty() {
                return Err(AotError("linker emitted an empty image".into()));
            }
            Ok(bytes)
        };
        let (updates, evidence, image_bytes) = match self {
            Product::Cranelift(object) => {
                fs::write(work.join("program.obj"), object.bytes)?;
                (UpdateMode::Reloadable, object.bodies, link_image(false)?)
            }
            Product::Llvm(module) => {
                let emission = tools::compile(work, &module.ir, cancel).map_err(backend_error)?;
                let bytes = link_image(emission.probe_object.is_some())?;
                let bodies = MachineOutput {
                    object: &emission.object,
                    stack_sizes: &emission.stack_sizes,
                    dll: &bytes,
                    probe_object: emission.probe_object.as_deref(),
                }
                .reconcile(&module.selected, cancel)
                .map_err(backend_error)?;
                (UpdateMode::Static, bodies, bytes)
            }
        };
        Ok(Linked {
            updates,
            evidence,
            bytes: image_bytes,
        })
    }
}

fn link_dll(linker: &Path, work: &Path, probe: bool, image: &Path) -> Result<(), AotError> {
    // A definition file avoids putting a symbol for every body on the Windows command line.
    let mut definition = OsString::from("/DEF:");
    definition.push(work.join("program.def"));
    let mut output = OsString::from("/OUT:");
    output.push(image);
    let mut command = Command::new(linker);
    command
        .args([
            "/DLL",
            "/NOENTRY",
            "/NODEFAULTLIB",
            "/MACHINE:X64",
            "/NOLOGO",
            "/NOIMPLIB",
            "/OPT:NOICF",
        ])
        .arg(definition)
        .arg(output)
        .arg(work.join("program.obj"));
    if probe {
        command.arg(work.join("probe.obj"));
    }
    let result = command.output().map_err(|error| {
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

#[cfg(all(test, feature = "source"))]
mod tests;
