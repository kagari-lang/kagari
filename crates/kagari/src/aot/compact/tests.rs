use super::verify_deployment;
#[cfg(feature = "aot-build")]
use crate::aot::AotPolicy;
use crate::aot::{BUILD_CONTRACT, TestDirectory, image_digest};
#[cfg(feature = "aot-build")]
use crate::program::aot::{AotBackend, AotBuild};
#[cfg(feature = "jit")]
use crate::{JitMode, engine::with_jit};
use blake3::hash;
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_bytecode::{
    artifact::CompactArtifact,
    native::bundle,
    verify::VerifiedCompactProgram,
    word::{Opcode, Operands},
};
use kagari_compiler::{
    bytecode::compact_emit::emit_with_level,
    source::{
        admission::CheckedCompilation, lower::instances::MirLoweringOptions, program::lower_program,
    },
};
use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION,
    ids::FunctionRef,
    native_bundle::{
        BYTECODE_FILE, IMAGE_FILE, MANIFEST_FILE, NativeBody, NativeBundleManifest, UpdateMode,
    },
    roots::Point,
};
use kagari_mir::passes::OptLevel;
#[cfg(feature = "aot-build")]
use kagari_runtime::compact::LinkError;
use kagari_runtime::{
    compact::{Engine, RuntimeLimits, SharedProgram, gc_stress::Schedule, jit::BackendCounts},
    error::RuntimeErrorKind,
};
use kagari_sema::db::SemanticDb;
use kagari_source::{
    package::{PackageEnvironment, PackageScope},
    source_database::{SourceDatabase, SourceLayer},
};
use std::{
    fs,
    num::NonZeroU64,
    path::Path,
    thread,
    time::{Duration, Instant},
};

const ROOT: &str = include_str!("../../../tests/fixtures/aot/root.kgr");
const MATH: &str = include_str!("../../../tests/fixtures/aot/math.kgr");
const NOT_DLL: &[u8] = b"not an executable Windows image";

fn compile(cancel: &CancellationToken) -> CompactArtifact {
    compile_pair(ROOT, MATH, cancel)
}

fn compile_pair(root: &str, math: &str, cancel: &CancellationToken) -> CompactArtifact {
    compile_modules(root, math, false, cancel)
}

fn compile_modules(
    root: &str,
    math: &str,
    dependency: bool,
    cancel: &CancellationToken,
) -> CompactArtifact {
    let mut sources = SourceDatabase::default();
    sources
        .bind_module("root.kgr", ModuleIdentity::root("aot_fixture"))
        .unwrap();
    sources
        .bind_module(
            "math.kgr",
            if dependency {
                ModuleIdentity::root("utility")
            } else {
                ModuleIdentity::new("aot_fixture", ["math"]).unwrap()
            },
        )
        .unwrap();
    let root = sources
        .set("root.kgr", root.into(), SourceLayer::Base)
        .unwrap();
    sources
        .set("math.kgr", math.into(), SourceLayer::Base)
        .unwrap();
    let mut snapshot = sources.snapshot();
    if dependency {
        snapshot = snapshot.with_packages(
            PackageEnvironment::new(
                [
                    (
                        "aot_fixture".into(),
                        PackageScope {
                            dependency_aliases: [("math".into(), "utility".into())].into(),
                            ..Default::default()
                        },
                    ),
                    ("utility".into(), PackageScope::default()),
                ]
                .into(),
            )
            .unwrap(),
        );
    }
    let snapshot = SemanticDb::default().snapshot(snapshot, cancel).unwrap();
    let checked = snapshot.check_program(root, cancel).unwrap();
    let input = CheckedCompilation::from_program(&checked, cancel).unwrap();
    let mir = lower_program(&input, &MirLoweringOptions::default()).unwrap();
    let compact = emit_with_level(&mir, OptLevel::None, cancel).unwrap();
    let verified = VerifiedCompactProgram::new(compact, cancel).unwrap();
    CompactArtifact::from_verified(verified, cancel).unwrap()
}

fn write_manifest(directory: &Path, manifest: &NativeBundleManifest) {
    fs::write(
        directory.join(MANIFEST_FILE),
        bundle::encode_manifest(manifest, BUILD_CONTRACT).unwrap(),
    )
    .unwrap();
}

#[test]
fn callee_metadata_is_rejected_with_both_digests_intact_before_opening_the_dll() {
    let directory = TestDirectory::new();
    let cancel = CancellationToken::default();
    let artifact = compile(&cancel);
    let program = artifact.program();
    let bytecode = artifact.to_bytes(&cancel).unwrap();
    let functions = &program.program().functions;
    let bodies: Vec<_> = functions
        .iter()
        .enumerate()
        .filter_map(|(index, body)| {
            let name = body.identity.declaration.name()?;
            if !matches!(name, "main" | "answer") {
                return None;
            }
            Some(NativeBody {
                function: index as u32,
                module: program
                    .owner_module(FunctionRef::new(index))
                    .unwrap()
                    .index() as u32,
                entry_pc: 0,
                stack_bytes: 256,
                code_bytes: 1,
            })
        })
        .collect();
    assert_eq!(bodies.len(), 2);
    let mut manifest = NativeBundleManifest::new(
        BUILD_CONTRACT,
        UpdateMode::Static,
        *hash(&bytecode).as_bytes(),
        bodies,
    );
    manifest.deployment.image_digest = image_digest(
        manifest.identity.updates,
        &manifest.deployment.scope,
        NOT_DLL,
        &cancel,
    )
    .unwrap();
    fs::write(directory.0.join(BYTECODE_FILE), &bytecode).unwrap();
    fs::write(directory.0.join(IMAGE_FILE), NOT_DLL).unwrap();
    write_manifest(&directory.0, &manifest);
    let deployment = verify_deployment(&directory.0, &cancel).unwrap();
    assert_eq!(deployment.bodies.len(), 2);
    for body in &deployment.bodies {
        let id = FunctionRef::new(body.metadata.function as usize);
        if functions[id.index()].identity.declaration.name() == Some("answer") {
            assert!(body.local_roots.is_none());
            continue;
        }
        let roots = body.local_roots.as_ref().unwrap();
        let ops = program.instructions(id).unwrap();
        let call = ops
            .iter()
            .rfind(|op| op.opcode == Opcode::CallDirect)
            .unwrap()
            .start_pc as u32;
        let read = ops
            .iter()
            .rfind(|op| op.opcode == Opcode::GetStructFieldScalar)
            .unwrap();
        let Operands::AggregateRead { receiver, .. } = read.operands else {
            panic!("expected the last use of input");
        };
        // The unoptimized caller keeps input in its local across the
        // call, then copies it to the last field read's receiver.
        let copy = ops.iter().rfind(|op| op.opcode == Opcode::MoveRef).unwrap();
        let Operands::Ab { a, b: local } = copy.operands else {
            panic!("expected a local copy");
        };
        assert_eq!(a, receiver);
        let read = read.start_pc as u32;
        assert!(call < copy.start_pc as u32 && (copy.start_pc as u32) < read);
        let live = |point| roots.masks(point).collect::<Vec<_>>();
        assert_eq!(live(Point::suspended(call)), [1u64 << local]);
        assert_eq!(live(Point::before(read)), [1u64 << receiver]);
        assert_eq!(live(Point::after(read)), [0]);
    }

    #[cfg(all(target_arch = "x86_64", target_os = "windows", target_env = "msvc"))]
    {
        // SAFETY: the test owns the directory and knows this is not executable.
        let error = unsafe { super::AotBundle::load(&directory.0, &cancel) }.unwrap_err();
        assert!(error.0.starts_with("open Compact DLL:"), "{error}");
    }

    manifest.identity.updates = UpdateMode::Reloadable;
    write_manifest(&directory.0, &manifest);
    let error = verify_deployment(&directory.0, &cancel).unwrap_err();
    assert_eq!(error.0, "bundle image is empty or its digest differs");
    manifest.identity.updates = UpdateMode::Static;

    assert_eq!(manifest.identity.cancellation, EXECUTION_CANCELLATION);
    manifest.identity.cancellation = !EXECUTION_CANCELLATION;
    write_manifest(&directory.0, &manifest);
    let error = verify_deployment(&directory.0, &cancel).unwrap_err();
    assert_eq!(error.0, "bundle execution cancellation policy mismatch");
    #[cfg(all(target_arch = "x86_64", target_os = "windows", target_env = "msvc"))]
    {
        // SAFETY: a matching digest of an inert image must not reach the loader.
        let public_error = unsafe { super::AotBundle::load(&directory.0, &cancel) }.unwrap_err();
        assert_eq!(public_error.0, error.0);
    }
    manifest.identity.cancellation = EXECUTION_CANCELLATION;

    let callee = manifest
        .identity
        .bodies
        .iter_mut()
        .find(|body| {
            functions[body.function as usize]
                .identity
                .declaration
                .name()
                == Some("answer")
        })
        .unwrap();
    callee.entry_pc = 1;
    let function = callee.function;
    write_manifest(&directory.0, &manifest);
    let error = verify_deployment(&directory.0, &cancel).unwrap_err();
    assert!(
        error
            .0
            .contains(&format!("native body {function} entry word PC mismatch")),
        "{error}"
    );
    #[cfg(all(target_arch = "x86_64", target_os = "windows", target_env = "msvc"))]
    {
        // SAFETY: the same inert image is still at the unchanged path.
        let public_error = unsafe { super::AotBundle::load(&directory.0, &cancel) }.unwrap_err();
        assert_eq!(public_error.0, error.0);
    }

    manifest.identity.bytecode_digest = [0; 32];
    write_manifest(&directory.0, &manifest);
    assert!(
        verify_deployment(&directory.0, &cancel)
            .unwrap_err()
            .0
            .contains("bytecode digest mismatch")
    );
}

fn first_word(product: &VerifiedCompactProgram, name: &str, opcode: Opcode) -> usize {
    let function = product
        .program()
        .functions
        .iter()
        .position(|f| f.identity.declaration.name() == Some(name))
        .unwrap();
    product
        .instructions(FunctionRef::new(function))
        .unwrap()
        .iter()
        .find(|op| op.opcode == opcode)
        .unwrap()
        .start_pc
}

#[test]
fn interpreted_caller_retires_dead_locals_before_child_collection() {
    let cancel = CancellationToken::default();
    let artifact = compile(&cancel);
    let allocation = first_word(artifact.program(), "consume", Opcode::ArrayRepeatScalar);
    let read = first_word(artifact.program(), "advance", Opcode::ArrayGetRef);
    let vm = Engine::default()
        .link(artifact.into_parts().0, &cancel)
        .unwrap()
        .into_shared();
    check_handoff(
        &vm,
        allocation,
        read,
        BackendCounts {
            aot: 0,
            interpreted: 2,
            jit: 0,
        },
    );
}

#[cfg(feature = "aot-build")]
#[test]
#[ignore = "requires KAGARI_LLVM_BIN and lld-link 23.x"]
fn static_llvm_package_preserves_the_interpreted_caller() {
    let directory = TestDirectory::new();
    let output = directory.0.join("bundle");
    let cancel = CancellationToken::default();
    let bytes = compile(&cancel).to_bytes(&cancel).unwrap();
    let stripped = CompactArtifact::from_bytes(&bytes, &cancel).unwrap();
    assert!(stripped.source_package().is_none());
    let allocation = first_word(stripped.program(), "consume", Opcode::ArrayRepeatScalar);
    let read = first_word(stripped.program(), "advance", Opcode::ArrayGetRef);
    let build =
        AotBuild::partial_llvm(&stripped, &["main", "grow", "pressure", "advance"], &cancel);
    let full = AotBuild::prepare(stripped, AotBackend::Llvm, &cancel)
        .unwrap()
        .unwrap();
    assert!(full.has_normal_entry());
    let complete = directory.0.join("complete");
    full.publish(&complete, &cancel).unwrap();
    let all = verify_deployment(&complete, &cancel).unwrap();
    assert_eq!(all.updates, UpdateMode::Static);
    assert_eq!(all.bodies.len(), 9);
    assert_eq!(fs::read(complete.join(BYTECODE_FILE)).unwrap(), bytes);
    assert!(!build.has_normal_entry());
    build.publish(&output, &cancel).unwrap();
    assert_eq!(fs::read_dir(&output).unwrap().count(), 3);
    assert_eq!(fs::read(output.join(BYTECODE_FILE)).unwrap(), bytes);
    let deployment = verify_deployment(&output, &cancel).unwrap();
    assert_eq!(deployment.updates, UpdateMode::Static);
    let artifact = deployment.artifact;
    let functions = &artifact.program().program().functions;
    let admitted = |name| {
        deployment
            .bodies
            .iter()
            .find(|b| {
                functions[b.metadata.function as usize]
                    .identity
                    .declaration
                    .name()
                    == Some(name)
            })
            .unwrap()
    };
    assert_eq!(deployment.bodies.len(), 5);
    assert!(admitted("shifted").metadata.code_bytes > 0);
    assert!(admitted("consume").local_roots.is_some());
    let body = &admitted("answer").metadata;
    assert!(body.stack_bytes >= 16 && body.code_bytes > 0);
    let managed = admitted("adjust");
    assert!(managed.local_roots.is_some());
    let main = functions
        .iter()
        .position(|f| f.identity.declaration.name() == Some("main"))
        .unwrap();
    let decoded = bundle::decode_manifest(
        &fs::read(output.join(MANIFEST_FILE)).unwrap(),
        BUILD_CONTRACT,
    )
    .unwrap();
    let manifest = decoded.metadata();
    let mut extra = manifest.clone();
    extra.identity.bodies.push(NativeBody {
        function: main as u32,
        module: artifact
            .program()
            .owner_module(FunctionRef::new(main))
            .unwrap()
            .index() as u32,
        ..*body
    });
    extra.identity.bodies.sort_by_key(|b| b.function);
    write_manifest(&output, &extra);
    // The omitted caller has a valid canonical projection. Only the symbol
    // lookup can distinguish this claim from a real machine entry.
    verify_deployment(&output, &cancel).unwrap();
    if cfg!(all(
        target_arch = "x86_64",
        target_os = "windows",
        target_env = "msvc"
    )) {
        // SAFETY: all executable bytes are unchanged. The only new record
        // names an absent symbol, and no entry is invoked.
        let error = unsafe { super::AotBundle::load(&output, &cancel) }.unwrap_err();
        assert!(
            error
                .0
                .starts_with(&format!("resolve Compact body {main}:")),
            "{error}"
        );
    }
    write_manifest(&output, manifest);
    if cfg!(all(
        target_arch = "x86_64",
        target_os = "windows",
        target_env = "msvc"
    )) {
        // SAFETY: both immutable directories were produced above with
        // the trusted pinned tools and this exact verified fixture.
        let bundle = unsafe { super::AotBundle::load(&output, &cancel) }.unwrap();
        let entry = bundle.entries[managed.metadata.function as usize]
            .as_ref()
            .unwrap();
        assert_eq!(entry.local_roots(), managed.local_roots.as_ref());
        // main -> adjust -> grow twice, then answer(40) -> answer(39).
        let mixed = run_package(
            bundle,
            AotPolicy::AllowFallback,
            BackendCounts {
                aot: 3,
                interpreted: 3,
                jit: 0,
            },
            &cancel,
        );
        check_handoff(
            &mixed,
            allocation,
            read,
            BackendCounts {
                aot: 1,
                interpreted: 1,
                jit: 0,
            },
        );
        // SAFETY: as above. This image includes both allocating bodies.
        let full = unsafe { super::AotBundle::load(&complete, &cancel) }.unwrap();
        let native = run_package(
            full,
            AotPolicy::RequireEntry,
            BackendCounts {
                aot: 6,
                interpreted: 0,
                jit: 0,
            },
            &cancel,
        );
        check_handoff(
            &native,
            allocation,
            read,
            BackendCounts {
                aot: 2,
                interpreted: 0,
                jit: 0,
            },
        );
    }
}

#[cfg(feature = "aot-build")]
fn run_package(
    bundle: super::AotBundle,
    policy: AotPolicy,
    expected: BackendCounts,
    cancel: &CancellationToken,
) -> SharedProgram {
    let program = bundle
        .link(&Engine::default(), policy, cancel)
        .unwrap()
        .into_shared();
    assert!(matches!(
        program.patch_base().directory(),
        Err(LinkError::StaticAotUpdate)
    ));
    let mut actor = program.runtime(Default::default());
    actor.start_backend_observation();
    assert_eq!(
        actor.run_entry_with_cancel(cancel).unwrap().scalar::<i32>(),
        Some(42)
    );
    assert_eq!(actor.take_backend_observation(), Some(expected));
    program
}

fn check_handoff(program: &SharedProgram, allocation: usize, read: usize, expected: BackendCounts) {
    check_cards(
        program,
        BackendCounts {
            aot: u64::from(expected.aot > 0),
            interpreted: u64::from(expected.aot == 0),
            jit: 0,
        },
    );
    let pressure = program.bind::<(u64,), i32>("pressure").unwrap();
    // Three 4 KiB payloads fit. The child requires the last-use argument
    // and the suspended caller's kept array, but expired must be dead.
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 14 * 1024,
        ..Default::default()
    });
    let err = actor.call(pressure, (2048,)).unwrap_err();
    assert_eq!(err.kind(), RuntimeErrorKind::ResourceLimitExceeded);
    let site = err.location().unwrap();
    assert_eq!(site.function().declaration.name(), Some("consume"));
    assert_eq!(site.word_pc(), allocation);
    actor.start_backend_observation();
    assert_eq!(actor.call(pressure, (1024,)).unwrap(), 42);
    assert_eq!(actor.take_backend_observation(), Some(expected));

    // The same caller/callee split applies to advance -> Point.shifted.
    // Fail before the first write, then reuse the actor for three steps.
    let advance = program.bind::<(u64, u64), i32>("advance").unwrap();
    let mut actor = program.runtime(Default::default());
    actor.start_backend_observation();
    let err = actor.call(advance, (1 << 32, 3)).unwrap_err();
    assert_eq!(err.kind(), RuntimeErrorKind::IndexOutOfBounds);
    let site = err.location().unwrap();
    assert_eq!(site.function().declaration.name(), Some("advance"));
    assert_eq!(site.word_pc(), read);
    assert_eq!(
        actor.take_backend_observation(),
        Some(BackendCounts {
            interpreted: u64::from(expected.interpreted > 0),
            aot: u64::from(expected.interpreted == 0),
            jit: 0,
        })
    );
    actor.start_backend_observation();
    assert_eq!(actor.call(advance, (1, 3)).unwrap(), 42);
    assert_eq!(actor.take_backend_observation(), Some(expected));
}

fn check_cards(program: &SharedProgram, expected: BackendCounts) {
    let cards = program.bind::<(u64,), i32>("cards").unwrap();
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 8704,
        ..Default::default()
    });
    actor.set_gc_stress(Schedule::Every(NonZeroU64::MIN));
    if program.tiered_stats().is_some() {
        let start = Instant::now();
        while actor.jit_entries() == 0 {
            assert_eq!(actor.call(cards, (128,)).unwrap(), 42);
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "{:?}",
                program.tiered_stats()
            );
            thread::yield_now();
        }
    }
    // Only one wide child fits. Keep enough room for the partial result
    // and four 520-byte children on retry, so hard pressure cannot hide
    // a missed card behind a full trace.
    actor.start_backend_observation();
    let failed = actor.call(cards, (1024,)).unwrap_err();
    assert_eq!(failed.kind(), RuntimeErrorKind::ResourceLimitExceeded);
    assert_eq!(
        failed.location().unwrap().function().declaration.name(),
        Some("cards")
    );
    assert_eq!(actor.take_backend_observation(), Some(expected));
    let before = actor.gc_stress_statistics().unwrap();
    actor.start_backend_observation();
    assert_eq!(actor.call(cards, (128,)).unwrap(), 42);
    assert_eq!(actor.take_backend_observation(), Some(expected));
    let after = actor.gc_stress_statistics().unwrap();
    let minors = after.minors - before.minors;
    assert!(minors >= 4);
    assert!(after.interleaved_minors > before.interleaved_minors);
    assert!(
        after.sweeping_minors > before.sweeping_minors,
        "{before:?} {after:?}"
    );
    assert_eq!(after.completed - before.completed, minors);
}

#[cfg(feature = "jit")]
#[test]
fn native_cards_survive_quota_failure_and_tier_transition() {
    let cancel = CancellationToken::default();
    let bytes = compile(&cancel).to_bytes(&cancel).unwrap();
    for engine in [
        with_jit(Engine::default(), JitMode::Eager).unwrap(),
        with_jit(Engine::default(), JitMode::Tiered).unwrap(),
    ] {
        let (product, _) = CompactArtifact::from_bytes(&bytes, &cancel)
            .unwrap()
            .into_parts();
        let program = engine.link(product, &cancel).unwrap().into_shared();
        check_cards(
            &program,
            BackendCounts {
                jit: 1,
                ..Default::default()
            },
        );
    }
}

#[cfg(all(
    feature = "aot-build",
    target_arch = "x86_64",
    target_os = "windows",
    target_env = "msvc"
))]
mod guarded_exports;

#[cfg(all(
    feature = "aot-build",
    target_arch = "x86_64",
    target_os = "windows",
    target_env = "msvc"
))]
mod dll_reentry;

#[cfg(feature = "aot-build")]
#[test]
#[ignore = "requires LLVM 23.x and lld-link"]
fn static_llvm_package_cross_module_instance() {
    let directory = TestDirectory::new();
    let output = directory.0.join("bundle");
    let cancel = CancellationToken::default();
    let artifact = compile_pair(
        include_str!("../../../tests/fixtures/aot/generic.kgr"),
        include_str!("../../../tests/fixtures/aot/generic-math.kgr"),
        &cancel,
    );
    AotBuild::prepare(artifact, AotBackend::Llvm, &cancel)
        .unwrap()
        .unwrap()
        .publish(&output, &cancel)
        .unwrap();
    let verified = verify_deployment(&output, &cancel).unwrap();
    assert_eq!(verified.bodies.len(), 2);
    let engine = Engine::default();
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    {
        // SAFETY: freshly built private fixture.
        let bundle = unsafe { super::AotBundle::load(&output, &cancel) }.unwrap();
        let p = bundle
            .link(&engine, AotPolicy::RequireEntry, &cancel)
            .unwrap();
        let mut actor = p.runtime(Default::default());
        assert_eq!(
            actor
                .run_entry_with_cancel(&cancel)
                .unwrap()
                .scalar::<i32>(),
            Some(42)
        );
        assert!(actor.aot_entries() > 0);
    }
    let p = engine
        .link(verified.artifact.into_parts().0, &cancel)
        .unwrap();
    assert_eq!(
        p.runtime(Default::default())
            .run_entry_with_cancel(&cancel)
            .unwrap()
            .scalar::<i32>(),
        Some(42)
    );
}

#[cfg(feature = "aot-build")]
#[test]
#[ignore = "requires LLVM 23.x and lld-link"]
fn reloadable_llvm_package_binds_scope_before_loading() {
    let dir = TestDirectory::new();
    let path = dir.0.join("bundle");
    let cancel = CancellationToken::default();
    let backend = AotBackend::LlvmReloadable {
        packages: Some(vec!["aot_fixture".into()]),
    };
    AotBuild::prepare(compile(&cancel), backend, &cancel)
        .unwrap()
        .unwrap()
        .publish(&path, &cancel)
        .unwrap();
    let verified = verify_deployment(&path, &cancel).unwrap();
    assert_eq!(verified.updates, UpdateMode::Reloadable);
    assert_eq!(verified.bodies.len(), 9);
    assert_eq!(verified.scope.0.unwrap()[0].as_str(), "aot_fixture");
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    {
        // SAFETY: the producer just linked the immutable test image.
        let bundle = unsafe { super::AotBundle::load(&path, &cancel) }.unwrap();
        let p = bundle
            .link(&Engine::default(), AotPolicy::AllowFallback, &cancel)
            .unwrap();
        let mut actor = p.runtime(Default::default());
        assert_eq!(
            actor
                .run_entry_with_cancel(&cancel)
                .unwrap()
                .scalar::<i32>(),
            Some(42)
        );
        assert_eq!(actor.aot_entries(), 6);
    }
    let raw = fs::read(path.join(MANIFEST_FILE)).unwrap();
    let mut changed = bundle::decode_manifest(&raw, BUILD_CONTRACT)
        .unwrap()
        .metadata()
        .clone();
    changed.deployment.scope = Default::default();
    write_manifest(&path, &changed);
    assert!(
        verify_deployment(&path, &cancel)
            .err()
            .unwrap()
            .to_string()
            .contains("digest differs")
    );
}

#[cfg(all(
    feature = "aot-build",
    any(
        target_os = "macos",
        all(target_arch = "x86_64", target_os = "windows", target_env = "msvc")
    )
))]
mod versions;

#[cfg(feature = "aot-build")]
#[test]
#[ignore = "requires LLVM 23.x and lld-link"]
fn reloadable_root_can_inline_a_sealed_dependency() {
    let cancel = CancellationToken::default();
    let directory = TestDirectory::new();
    let root =
        include_str!("../../../tests/fixtures/aot/generic.kgr").replace("crate::math", "math");
    let math = include_str!("../../../tests/fixtures/aot/generic-math.kgr");
    let input = compile_modules(&root, math, true, &cancel);
    let draft = input.program().program();
    let dependency = draft
        .functions
        .iter()
        .position(|f| f.identity.module().package() == "utility")
        .unwrap();
    let build = AotBuild::prepare(
        input,
        AotBackend::LlvmReloadable {
            packages: Some(vec!["aot_fixture".into()]),
        },
        &cancel,
    )
    .unwrap()
    .unwrap();
    assert!(build.test_ir().contains(&format!(
        " = notail call fastcc {{i64, i64}} @kagari_core_{dependency}("
    )));
    assert!(!build.test_ir().contains("@general_"));
    let path = directory.0.join("root");
    build.publish(&path, &cancel).unwrap();
    let deployment = verify_deployment(&path, &cancel).unwrap();
    assert!(deployment.scope.writable(&"aot_fixture".into()));
    assert!(!deployment.scope.writable(&"utility".into()));
    fs::write(path.join("dependency-0.kbc"), b"changed").unwrap();
    assert!(
        verify_deployment(&path, &cancel)
            .unwrap_err()
            .0
            .contains("companion digest mismatch")
    );
}
