//! Deployment-specific boundaries; scalar arithmetic remains covered by backend tests.
use super::{AotError, BUILD_CONTRACT, LibraryOwner, check_cancel, load_library, read_bounded};
use crate::{
    context::{ExecutionContext, JitPolicy},
    engine::{KagariEngine, source::PreparationOptions},
    program::{Program, aot::AotBuild},
    runtime::Runtime,
};
use bincode::{DefaultOptions, Options};
use blake3::hash;
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::artifact::{KbcArtifact, MAX_ARTIFACT_BYTES};
use kagari_codegen_cranelift::CraneliftBackend;
use kagari_exec::{
    abi::{native_call::JitCompiledFunction, representation::ValueType},
    native::NativeCompilationProduct,
    native_bundle::{
        BYTECODE_FILE, IMAGE_FILE, MANIFEST_FILE, MAX_IMAGE_BYTES, MAX_MANIFEST_BYTES,
        NativeBundleManifest,
    },
};
use kagari_mir::passes::OptLevel;
use kagari_runtime::execution::JitExecutionStatus;
use kagari_runtime::execution::native::PreparedNativeEntry;
use kagari_runtime::module::{InstalledProgram, entry::ProgramEntry, retention::RetentionOrigin};
use kagari_runtime::reload::ReloadValidationError;
use kagari_runtime::{
    Runtime as CoreRuntime,
    error::RuntimeError,
    frame::ExecutionFrame,
    module::ExecutableModule,
    session::{ExecutionEvent, ExecutionObserver},
};
use kagari_source::source::SourceFile;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

static NEXT: AtomicU64 = AtomicU64::new(0);

struct Directory(PathBuf);

impl Directory {
    fn new() -> Self {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let path = root.join("target").join(format!(
            "aot-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        // Fresh absolute target child created by this test; no user paths are removed.
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn standard_engine() -> KagariEngine {
    let mut builder = KagariEngine::builder().unwrap();
    builder
        .install_standard_library(None, &Default::default())
        .unwrap();
    builder.build().unwrap()
}

fn compile(engine: &KagariEngine, source: &str, entry: ProgramEntry<'_>) -> AotBuild {
    let mut options = PreparationOptions {
        retain_native_input: true,
        ..Default::default()
    };
    options.lowering.optimization.level = OptLevel::None;
    let compilation = engine
        .compile(SourceFile::new("deployment.kgr", source), options)
        .unwrap();
    AotBuild::compile(
        compilation,
        entry,
        &mut CraneliftBackend::for_aot().unwrap(),
        &Default::default(),
    )
    .unwrap()
}

pub(super) fn link(object: &Path, image: &Path, symbol: &str) -> Result<(), AotError> {
    let linker = env::var_os("KAGARI_AOT_LINKER").unwrap_or_else(|| "lld-link".into());
    let result = Command::new(linker)
        .args([
            "/DLL",
            "/NOENTRY",
            "/NODEFAULTLIB",
            "/MACHINE:X64",
            "/NOLOGO",
        ])
        .arg(format!("/OUT:{}", image.display()))
        .arg(format!("/EXPORT:{symbol}"))
        .arg(object)
        .output()?;
    if !result.status.success() {
        return Err(AotError(
            String::from_utf8_lossy(&result.stderr).into_owned(),
        ));
    }
    Ok(())
}

fn bundle(engine: &KagariEngine, directory: &Path, source: &str) -> LegacyBundle {
    compile(engine, source, ProgramEntry::Main)
        .publish(directory, &Default::default(), link)
        .unwrap();
    // SAFETY: freshly generated code, isolated immutable directory, matching runtime.
    unsafe { LegacyBundle::load(directory, &Default::default()) }.unwrap()
}

fn native_context() -> ExecutionContext {
    ExecutionContext {
        jit_policy: JitPolicy::Enabled,
        ..Default::default()
    }
}

fn result(
    runtime: &mut Runtime,
    loaded: &ExecutableModule,
    prepared: &PreparedNativeEntry,
    expected: i32,
) {
    let mut session = runtime
        .begin_execution(loaded, native_context().runtime_options())
        .unwrap();
    let runtime = session.runtime_mut();
    let report = runtime
        .execute_prepared_module(
            loaded,
            ProgramEntry::Main,
            prepared,
            runtime.execution_options(),
        )
        .unwrap();
    assert_eq!(
        report.jit.as_ref().unwrap().status,
        JitExecutionStatus::Native
    );
    assert_eq!(report.return_value.as_i32(), Some(expected));
}

#[test]
fn installed_images_pin_versions_share_bindings_and_release_after_last_owner() {
    let directory = Directory::new();
    let engine = standard_engine();
    let old_bundle = bundle(
        &engine,
        &directory.0.join("old"),
        "fn main() -> i32 { 40 + 2 }",
    );
    let new_bundle = bundle(
        &engine,
        &directory.0.join("new"),
        "fn main() -> i32 { 40 + 3 }",
    );
    let old_owner = Arc::downgrade(&old_bundle.product.owner);
    let new_owner = Arc::downgrade(&new_bundle.product.owner);
    let mut first = engine.runtime(native_context());
    let mut second = engine.runtime(native_context());
    let old = first
        .load_program(old_bundle.program(), Default::default())
        .unwrap();
    let other = second
        .load_program(old_bundle.program(), Default::default())
        .unwrap();
    first.collect_garbage().unwrap();
    second.collect_garbage().unwrap();
    let first_roots = first.gc_stats().root_registrations;
    let second_roots = second.gc_stats().root_registrations;
    let old_native = old_bundle.install(&mut first, &old).unwrap();
    let other_native = old_bundle.install(&mut second, &other).unwrap();
    assert!(old_bundle.install(&mut second, &old).is_err());
    let old_selected = first.select_program(&old).unwrap();
    first
        .program(&old)
        .map_err(ReloadValidationError::Runtime)
        .and_then(|base| base.prepare_replacement(new_bundle.program(), &Default::default()))
        .and_then(|candidate| first.replace_program(&old, &candidate, Default::default()))
        .unwrap();
    let new = old.clone();
    assert!(old_bundle.install(&mut first, &new).is_err());
    let new_native = new_bundle.install(&mut first, &new).unwrap();
    let incompatible = engine
        .compile_to_artifact(
            SourceFile::new("deployment.kgr", "fn main() -> bool { true }"),
            Default::default(),
        )
        .unwrap();
    let incompatible =
        Program::from_artifact(incompatible, &Default::default(), &Default::default()).unwrap();
    assert!(
        first
            .program(&new)
            .map_err(ReloadValidationError::Runtime)
            .and_then(|base| base.prepare_replacement(&incompatible, &Default::default()))
            .and_then(|candidate| first.replace_program(&new, &candidate, Default::default()))
            .is_err()
    );
    drop((old_bundle, new_bundle));
    let stale = first
        .execute_prepared_module(
            &old_selected,
            ProgramEntry::Main,
            &old_native,
            first.execution_options(),
        )
        .unwrap_err();
    assert!(
        matches!(stale, ref error if error.to_string().contains("different function or execution version"))
    );
    let other_selected = second.select_program(&other).unwrap();
    result(&mut second, &other_selected, &other_native, 42);
    let new_selected = first.select_program(&new).unwrap();
    result(&mut first, &new_selected, &new_native, 43);
    drop(old_native);
    assert!(old_owner.upgrade().is_some());
    drop(other_native);
    assert!(old_owner.upgrade().is_none());
    drop(new_native);
    assert!(new_owner.upgrade().is_none());
    first.collect_garbage().unwrap();
    second.collect_garbage().unwrap();
    assert_eq!(first.gc_stats().root_registrations, first_roots);
    assert_eq!(second.gc_stats().root_registrations, second_roots);
}

#[derive(Debug)]
struct Observer;

impl ExecutionObserver for Observer {
    fn observe(
        &mut self,
        _: &CoreRuntime,
        _: ExecutionEvent,
        _: &[ExecutionFrame],
    ) -> Result<(), RuntimeError> {
        Ok(())
    }
}

#[test]
fn deployed_failures_keep_origins_cleanup_and_pre_entry_observer_routing() {
    let directory = Directory::new();
    let engine = standard_engine();
    let overflow = bundle(
        &engine,
        &directory.0.join("overflow"),
        "fn main() -> i32 { 2147483647 + 1 }",
    );
    let mut runtime = engine.runtime(native_context());
    let loaded = runtime
        .load_program(overflow.program(), Default::default())
        .unwrap();
    let prepared = overflow.install(&mut runtime, &loaded).unwrap();
    let expected_origin = *overflow.manifest.overflow_points.last().unwrap() as usize;
    let bytecode = overflow.program().bytecode();
    assert!(bytecode.source_package().is_none());
    let function = bytecode.modules()[bytecode.root().index()]
        .functions
        .iter()
        .find(|function| function.name == "main")
        .unwrap();
    let origin = &function.metadata.origins[expected_origin];
    runtime.collect_garbage().unwrap();
    let roots = runtime.gc_stats().root_registrations;
    let native_error = runtime
        .execute_prepared(
            &loaded,
            ProgramEntry::Main,
            &[],
            &native_context(),
            &prepared,
        )
        .unwrap_err();
    let interpreted_error = runtime
        .execute(&loaded, ProgramEntry::Main, &[], &Default::default())
        .unwrap_err();
    assert_eq!(native_error.code(), interpreted_error.code());
    assert_eq!(
        native_error.trace().unwrap().frames[0].instruction_offset,
        origin.instruction
    );
    assert_eq!(
        native_error.trace().unwrap().frames[0].semantic_origin,
        Some(expected_origin)
    );
    assert_eq!(
        interpreted_error.trace().unwrap().frames[0].semantic_origin,
        Some(expected_origin)
    );
    assert_eq!(
        native_error.trace().unwrap().frames[0].source_span,
        Some(origin.span)
    );
    assert_eq!(
        native_error.trace().unwrap().frames[0].source_span,
        interpreted_error.trace().unwrap().frames[0].source_span
    );
    assert_eq!(runtime.resources().counters().current_call_depth, 0);
    runtime.collect_garbage().unwrap();
    assert_eq!(runtime.gc_stats().root_registrations, roots);

    let good = bundle(
        &engine,
        &directory.0.join("good"),
        "fn main() -> i32 { 42 }",
    );
    let loaded = runtime
        .load_program(good.program(), Default::default())
        .unwrap();
    let prepared = good.install(&mut runtime, &loaded).unwrap();
    let context = native_context();
    context.cancellation.cancel();
    assert!(
        runtime
            .execute_prepared(&loaded, ProgramEntry::Main, &[], &context, &prepared)
            .is_err()
    );
    assert_eq!(runtime.resources().counters().current_call_depth, 0);
    let selected = runtime.select_program(&loaded).unwrap();
    result(&mut runtime, &selected, &prepared, 42);
    runtime.set_execution_observer(Observer).unwrap();
    let selected = runtime.select_program(&loaded).unwrap();
    runtime.collect_garbage().unwrap();
    let roots = runtime.gc_stats().root_registrations;
    let mut session = runtime
        .begin_execution(&selected, runtime.execution_options())
        .unwrap();
    session.runtime_mut().attach_execution_observer().unwrap();
    let report = session
        .runtime_mut()
        .execute_prepared(
            &loaded,
            ProgramEntry::Main,
            &[],
            &native_context(),
            &prepared,
        )
        .unwrap();
    assert_eq!(
        report.jit.as_ref().unwrap().status,
        JitExecutionStatus::InterpreterFallback
    );
    assert_eq!(report.return_value.as_i32(), Some(42));
    drop(report);
    drop(session);
    runtime.collect_garbage().unwrap();
    assert_eq!(runtime.gc_stats().root_registrations, roots);
}

#[test]
fn malformed_deployments_are_rejected_before_loading_native_code() {
    let directory = Directory::new();
    let engine = standard_engine();
    let path = directory.0.join("input");
    let original = bundle(&engine, &path, "fn main() -> i32 { 42 }");
    let original_manifest = original.manifest.clone();
    drop(original);
    for case in 0..12 {
        let mut manifest = original_manifest.clone();
        match case {
            0 => manifest.build_contract = "0".repeat(64),
            1 => manifest.runtime_abi = "stale".into(),
            2 => manifest.helper_abi = "stale".into(),
            3 => manifest.target = "aarch64-pc-windows-msvc".into(),
            4 => manifest.cpu_features.push("avx512f".into()),
            5 => manifest.bytecode_digest[0] ^= 1,
            6 => manifest.image_digest[0] ^= 1,
            7 => manifest.export = Some("missing".into()),
            8 => manifest.module += 1,
            9 => manifest.symbol = "missing".into(),
            10 => manifest.safepoints.push(0),
            _ => {
                manifest.function += 1;
                manifest.symbol = format!("kagari_native_{}", manifest.function);
            }
        }
        // Bypass the writer's validation deliberately to test the reader boundary.
        let bytes = DefaultOptions::new()
            .with_fixint_encoding()
            .with_little_endian()
            .serialize(&manifest)
            .unwrap();
        fs::write(path.join(MANIFEST_FILE), bytes).unwrap();
        assert!(
            unsafe { LegacyBundle::load(&path, &Default::default()) }.is_err(),
            "case {case}"
        );
    }
    let encoded = original_manifest.encode().unwrap();
    assert!(NativeBundleManifest::decode(&encoded[..encoded.len() - 1], BUILD_CONTRACT).is_err());
    let mut trailing = encoded.clone();
    trailing.push(0);
    assert!(NativeBundleManifest::decode(&trailing, BUILD_CONTRACT).is_err());
    fs::write(path.join(MANIFEST_FILE), encoded).unwrap();
    let image = fs::read(path.join(IMAGE_FILE)).unwrap();
    fs::write(path.join(IMAGE_FILE), &image[..image.len() - 1]).unwrap();
    assert!(unsafe { LegacyBundle::load(&path, &Default::default()) }.is_err());
    fs::write(path.join(IMAGE_FILE), image).unwrap();
    assert!(unsafe { LegacyBundle::load(Path::new("relative"), &Default::default()) }.is_err());
    assert!(unsafe { LegacyBundle::load(&path, &Default::default()) }.is_ok());
    let bytecode_only = engine
        .compile_to_artifact(
            SourceFile::new("deployment.kgr", "fn main() -> i64 { 42i64 }"),
            Default::default(),
        )
        .unwrap();
    let bytes = bytecode_only.to_bytes().unwrap();
    let mut wrong_signature = original_manifest;
    wrong_signature.bytecode_digest = *hash(&bytes).as_bytes();
    fs::write(path.join(BYTECODE_FILE), bytes).unwrap();
    fs::write(path.join(MANIFEST_FILE), wrong_signature.encode().unwrap()).unwrap();
    let error = unsafe { LegacyBundle::load(&path, &Default::default()) }.unwrap_err();
    assert!(error.0.contains("signature/points"), "{error}");
}

#[test]
fn publication_is_complete_and_build_errors_preserve_existing_deployments() {
    let directory = Directory::new();
    let engine = standard_engine();
    let source = || SourceFile::new("host.kgr", "fn main() -> i32 { 42 }");
    let without_native_input = engine.compile(source(), Default::default()).unwrap();
    let error = AotBuild::compile(
        without_native_input,
        ProgramEntry::Main,
        &mut CraneliftBackend::for_aot().unwrap(),
        &Default::default(),
    )
    .unwrap_err();
    assert!(error.0.contains("retained native input"), "{error}");

    let native_options = PreparationOptions {
        retain_native_input: true,
        ..Default::default()
    };
    let host_specific = engine.compile(source(), native_options.clone()).unwrap();
    let error = AotBuild::compile(
        host_specific,
        ProgramEntry::Main,
        &mut CraneliftBackend::for_host().unwrap(),
        &Default::default(),
    )
    .unwrap_err();
    assert!(error.0.contains("baseline"), "{error}");
    let failed = directory.0.join("failed");
    let build = compile(&engine, "fn main() -> i32 { 42 }", ProgramEntry::Main);
    assert!(
        build
            .publish(&failed, &Default::default(), |_, image, _| {
                fs::write(image, b"incomplete")?;
                Err(AotError("link failed".into()))
            })
            .is_err()
    );
    assert!(!failed.exists());
    assert_eq!(fs::read_dir(&directory.0).unwrap().count(), 0);
    let destination = directory.0.join("export");
    compile(
        &engine,
        "mod implementation { pub fn answer() -> i32 { 42 } } pub use crate::implementation::answer;",
        ProgramEntry::Export("answer"),
    )
    .publish(&destination, &Default::default(), link)
    .unwrap();
    let manifest = fs::read(destination.join(MANIFEST_FILE)).unwrap();
    let build = compile(
        &engine,
        "mod implementation { pub fn answer() -> i32 { 43 } } pub use crate::implementation::answer;",
        ProgramEntry::Export("answer"),
    );
    assert!(
        build
            .publish(&destination, &Default::default(), |_, _, _| panic!(
                "must not link over deployment"
            ))
            .is_err()
    );
    assert_eq!(manifest, fs::read(destination.join(MANIFEST_FILE)).unwrap());
    let loaded = unsafe { LegacyBundle::load(&destination, &Default::default()) }.unwrap();
    let mut runtime = engine.runtime(native_context());
    let module = runtime
        .load_program(loaded.program(), Default::default())
        .unwrap();
    let prepared = loaded.install(&mut runtime, &module).unwrap();
    let report = runtime
        .execute_prepared(&module, loaded.entry(), &[], &native_context(), &prepared)
        .unwrap();
    assert_eq!(
        report.jit.as_ref().unwrap().status,
        JitExecutionStatus::Native
    );
    assert_eq!(report.return_value.as_i32(), Some(42));
    let unsupported = engine
        .compile(
            SourceFile::new(
                "unsupported.kgr",
                "fn main() -> i32 { var x = 1; x += 2; x }",
            ),
            native_options,
        )
        .unwrap();
    let error = AotBuild::compile(
        unsupported,
        ProgramEntry::Main,
        &mut CraneliftBackend::for_aot().unwrap(),
        &Default::default(),
    )
    .unwrap_err();
    assert!(error.0.contains("native object compilation"), "{error}");
}

/// A verified bytecode Program and trusted loaded image, independent of any runtime.
/// Clones and installed entries retain the same immutable library owner.
#[derive(Debug, Clone)]
pub struct LegacyBundle {
    manifest: NativeBundleManifest,
    program: Program,
    product: Arc<NativeCompilationProduct>,
}

impl LegacyBundle {
    /// Load a native bundle from an absolute immutable deployment directory.
    /// Rejects malformed/mismatched bytecode, image digests, targets and contracts.
    ///
    /// # Safety
    /// The caller must trust the producer's machine code and all image dependencies,
    /// including loader initialization/destruction, to obey Kagari's native ABI and
    /// exact function semantics without unwinding. The directory and dependencies
    /// must remain immutable through validation, loading and all retained uses;
    /// other actors must not replace files or redirect paths. Hashes are not proof
    /// of provenance or code correctness. Loading a DLL can execute initialization.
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
        let manifest = NativeBundleManifest::decode(
            &read_bounded(&directory.join(MANIFEST_FILE), MAX_MANIFEST_BYTES)?,
            BUILD_CONTRACT,
        )
        .map_err(AotError)?;
        let bytecode = read_bounded(&directory.join(BYTECODE_FILE), MAX_ARTIFACT_BYTES)?;
        let image = read_bounded(&directory.join(IMAGE_FILE), MAX_IMAGE_BYTES)?;
        if hash(&bytecode).as_bytes() != &manifest.bytecode_digest
            || hash(&image).as_bytes() != &manifest.image_digest
        {
            return Err(AotError("bundle content digest mismatch".into()));
        }
        let artifact = KbcArtifact::from_bytes(&bytecode).map_err(|e| AotError(e.to_string()))?;

        let program = Program::from_artifact(artifact, &Default::default(), cancel)
            .map_err(|e| AotError(e.to_string()))?;
        let target = match manifest.export.as_deref() {
            Some(path) => program.bytecode().exported_function(path),
            None => program.bytecode().entry_function(),
        }
        .ok_or_else(|| AotError("native entry is absent from bytecode exports".into()))?;
        if target.module.index() != manifest.module as usize
            || target.function.index() != manifest.function as usize
        {
            return Err(AotError("native entry differs from bytecode export".into()));
        }
        let function =
            &program.bytecode().modules()[target.module.index()].functions[target.function.index()];
        if function.parameter_count != 0
            || !matches!(
                function.metadata.return_type,
                ValueType::Unit | ValueType::Bool | ValueType::I32
            )
            || function.metadata.effects.may_suspend
            || function.metadata.origins.len() != manifest.safepoints.len()
        {
            return Err(AotError(
                "native signature/points differ from bytecode".into(),
            ));
        }
        check_cancel(cancel)?;
        // SAFETY: the caller supplies trusted immutable deployment inputs. Only
        // explicit DLL-directory and system-directory dependency lookup is enabled.
        let library = unsafe { load_library(&directory.join(IMAGE_FILE))? };
        let address = *unsafe { library.get::<JitCompiledFunction>(manifest.symbol.as_bytes()) }
            .map_err(|e| AotError(e.to_string()))? as usize;
        check_cancel(cancel)?;
        let product = Arc::new(NativeCompilationProduct {
            artifact: manifest.artifact(address),
            owner: Arc::new(LibraryOwner { _library: library }),
        });
        Ok(Self {
            manifest,
            program,
            product,
        })
    }

    pub fn program(&self) -> &Program {
        &self.program
    }

    pub fn entry(&self) -> ProgramEntry<'_> {
        self.manifest
            .export
            .as_deref()
            .map_or(ProgramEntry::Main, ProgramEntry::Export)
    }

    /// Install only into a runtime loaded from this exact prepared Program.
    /// Installation is separate from execution and does not run script code.
    pub fn install(
        &self,
        runtime: &mut Runtime,
        program: &InstalledProgram,
    ) -> Result<PreparedNativeEntry, AotError> {
        let loaded = runtime
            .select_program(program)
            .map_err(|error| AotError(error.to_string()))?;
        if !self
            .program
            .bytecode()
            .same_version(loaded.verified_program())
        {
            return Err(AotError(
                "bundle belongs to another prepared Program".into(),
            ));
        }
        let (owner, function) = self
            .entry()
            .resolve(&loaded)
            .ok_or_else(|| AotError("entry missing".into()))?;
        if owner.slot().index() != self.manifest.module as usize
            || function.index() != self.manifest.function as usize
        {
            return Err(AotError("installed entry differs from bundle".into()));
        }
        // SAFETY: load's caller guarantees code correctness; verified correspondence
        // and the retained library owner bind this exact immutable Program and entry.
        let installed = unsafe {
            runtime.install_native_function(&owner, self.product.clone(), RetentionOrigin::Current)
        }
        .map_err(|e| AotError(e.to_string()))?;
        Ok(PreparedNativeEntry::Native(installed))
    }
}
