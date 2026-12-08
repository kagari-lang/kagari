#[cfg(all(
    feature = "aot-build",
    target_arch = "x86_64",
    target_os = "windows",
    target_env = "msvc"
))]
mod deployment;

#[cfg(all(target_arch = "x86_64", target_os = "windows", target_env = "msvc"))]
use super::AotBundle;
use super::verify_deployment;
use crate::aot::BUILD_CONTRACT;
use bincode::{DefaultOptions, Options};
use blake3::hash;
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_bytecode::{
    compact::{
        artifact::CompactArtifact,
        evidence::project_evidence,
        native::bundle,
        program::CompactProgram,
        verify::VerifiedCompactProgram,
        wire,
        word::{Opcode, decode_at, encode},
    },
    instruction::ConstantOperand,
};
use kagari_compiler::{
    bytecode::compact_emit::emit_with_level,
    source::{
        admission::CheckedCompilation, lower::instances::MirLoweringOptions,
        program::lower_program_with_demands,
    },
};
use kagari_exec::{
    abi::version::{KAGARI_RUNTIME_ABI_VERSION, KAGARI_RUNTIME_HELPER_ABI_VERSION},
    ids::FunctionRef,
    native_bundle::{BYTECODE_FILE, IMAGE_FILE, MANIFEST_FILE, NativeBundleManifest, TARGET},
};
use kagari_mir::passes::OptLevel;
use kagari_sema::db::SemanticDb;
use kagari_source::source_database::{SourceDatabase, SourceLayer};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};
#[cfg(feature = "aot-build")]
use {
    crate::{aot::AotError, program::aot::AotBuild},
    kagari_codegen::{BackendConfiguration, object::NativeObjectProduct},
};

#[cfg(all(
    feature = "aot-build",
    target_arch = "x86_64",
    target_os = "windows",
    target_env = "msvc"
))]
const ROOT: &str = include_str!("../../../tests/fixtures/aot/root.kgr");
const OVERFLOW: &str = include_str!("../../../tests/fixtures/aot/root-overflow.kgr");
const MATH: &str = include_str!("../../../tests/fixtures/aot/math.kgr");
const NOT_DLL: &[u8] = b"Not a PE image; only used to witness the DLL open boundary.";

struct Directory(PathBuf);

impl Directory {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
        let path = target.join(format!(
            "compact-aot-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn emit(root_source: &str, cancel: &CancellationToken) -> CompactProgram {
    let mut sources = SourceDatabase::default();
    let root_id = ModuleIdentity::root("aot_fixture");
    let math = ModuleIdentity::new("aot_fixture", ["math"]).unwrap();
    sources.bind_module("root.kgr", root_id).unwrap();
    sources.bind_module("math.kgr", math).unwrap();
    let root = sources
        .set("root.kgr", root_source.into(), SourceLayer::Base)
        .unwrap();
    sources
        .set("math.kgr", MATH.into(), SourceLayer::Base)
        .unwrap();
    let snapshot = SemanticDb::default()
        .snapshot(sources.snapshot(), cancel)
        .unwrap();
    let checked = snapshot.check_program(root, cancel).unwrap();
    let input = CheckedCompilation::from_program(&checked, cancel).unwrap();
    let mut options = MirLoweringOptions::default();
    options.optimization.level = OptLevel::None;
    let mir = lower_program_with_demands(&input, &options, None).unwrap();
    emit_with_level(&mir, OptLevel::None, cancel).unwrap()
}

fn widen_first_load(program: &mut CompactProgram, id: FunctionRef) {
    let body = &mut program.functions[id.index()];
    let poll = decode_at(&body.words, 0).unwrap();
    assert_eq!(poll.opcode, Opcode::Poll);
    let load = decode_at(&body.words, poll.next_pc).unwrap();
    assert_eq!(load.opcode, Opcode::LoadConst);
    let wide = encode(Opcode::LoadConstWide, load.operands).unwrap();
    body.words
        .splice(load.start_pc..load.next_pc, wide.as_words().iter().copied());
    for origin in &mut body.debug.origins {
        if origin.pc as usize >= load.next_pc {
            origin.pc += 1;
        }
    }
}

fn encode_artifact(draft: CompactProgram, cancel: &CancellationToken) -> Vec<u8> {
    let program = VerifiedCompactProgram::new(draft, cancel).unwrap();
    let artifact = CompactArtifact::from_verified(program, cancel).unwrap();
    assert!(artifact.source_package().is_none());
    artifact.to_bytes(cancel).unwrap()
}

fn overflow_manifest(owner: usize, main: FunctionRef, bytecode: &[u8]) -> NativeBundleManifest {
    NativeBundleManifest {
        magic: *b"KGAO",
        format: 1,
        build_contract: BUILD_CONTRACT.into(),
        runtime_abi: KAGARI_RUNTIME_ABI_VERSION.into(),
        helper_abi: KAGARI_RUNTIME_HELPER_ABI_VERSION.into(),
        backend: "cranelift".into(),
        target: TARGET.into(),
        pointer_width: 64,
        cpu_features: vec!["sse2".into()],
        backend_options: vec![("fixture".into(), "baseline".into())],
        bytecode_digest: *hash(bytecode).as_bytes(),
        image_digest: *hash(NOT_DLL).as_bytes(),
        export: None,
        module: owner as u32,
        function: main.index() as u32,
        symbol: bundle::symbol(main),
        safepoints: vec![0, 4, 5],
        overflow_points: vec![4],
    }
}

#[test]
fn compact_bundle_checks_contract_digests_main_and_word_pcs_before_dll_open() {
    let cancel = CancellationToken::default();
    let mut draft = emit(OVERFLOW, &cancel);
    let find = |name| {
        FunctionRef::new(
            draft
                .functions
                .iter()
                .position(|body| body.identity.declaration.name() == Some(name))
                .unwrap(),
        )
    };
    let main = find("main");
    let answer = find("answer");
    let owner = draft.root.index();
    let answer_owner = draft
        .modules
        .iter()
        .position(|module| &module.identity == draft.functions[answer.index()].identity.module())
        .unwrap();
    assert_ne!(
        answer_owner, owner,
        "the named export belongs to a dependency"
    );
    widen_first_load(&mut draft, main);
    widen_first_load(&mut draft, answer);
    let bytecode = encode_artifact(draft.clone(), &cancel);
    let manifest = overflow_manifest(owner, main, &bytecode);
    let dir = Directory::new();
    fs::write(dir.0.join(BYTECODE_FILE), &bytecode).unwrap();
    fs::write(dir.0.join(IMAGE_FILE), NOT_DLL).unwrap();
    let manifest_path = dir.0.join(MANIFEST_FILE);
    let load = |expected: &str| {
        let error = verify_deployment(&dir.0, &cancel).unwrap_err();
        assert!(
            error.0.contains(expected),
            "expected {expected:?}, got {error}"
        );
    };
    let original = bundle::encode_manifest(&manifest, BUILD_CONTRACT).unwrap();
    fs::write(&manifest_path, &original).unwrap();
    let (_, verified, descriptor) = verify_deployment(&dir.0, &cancel).unwrap();
    assert!(verified.source_package().is_none());
    assert_eq!(descriptor.function, main);
    #[cfg(all(target_arch = "x86_64", target_os = "windows", target_env = "msvc"))]
    {
        // SAFETY: this isolated test directory contains only fixed, immutable
        // fixture data. The file is deliberately not a native image.
        let error = unsafe { AotBundle::load(&dir.0, &cancel) }.unwrap_err();
        assert!(error.0.contains("open Compact DLL"), "{error}");
    }
    let mut trailing = original.clone();
    trailing.push(0);
    fs::write(&manifest_path, trailing).unwrap();
    load("invalid native manifest encoding");

    let reject = |mutate: fn(&mut NativeBundleManifest), expected| {
        let mut changed = manifest.clone();
        mutate(&mut changed);
        // Bypass writer admission so decoding must check the deployment contract.
        let bytes = DefaultOptions::new()
            .with_fixint_encoding()
            .with_little_endian()
            .serialize(&changed)
            .unwrap();
        fs::write(&manifest_path, bytes).unwrap();
        load(expected);
    };
    reject(|m| m.build_contract = "0".repeat(64), "build contract");
    reject(
        |m| m.image_digest[0] ^= 1,
        "image is empty or its digest differs",
    );

    reject(
        |m| m.safepoints[1] = 2,
        "safepoint word PC mismatch (expected Some(4), found Some(2))",
    );
    reject(
        |m| m.overflow_points[0] = 3,
        "overflow trap word PC mismatch (expected Some(4), found Some(3))",
    );
    let mut wrong_owner = manifest.clone();
    wrong_owner.module = answer_owner as u32;
    fs::write(
        &manifest_path,
        bundle::encode_manifest(&wrong_owner, BUILD_CONTRACT).unwrap(),
    )
    .unwrap();
    load("selected verified Compact export and owner");

    // A correctly described named export must still fail before DLL open.
    let mut wrong_entry = wrong_owner;
    wrong_entry.export = Some("answer".into());
    wrong_entry.function = answer.index() as u32;
    wrong_entry.symbol = bundle::symbol(answer);
    let artifact = CompactArtifact::from_bytes(&bytecode, &cancel).unwrap();
    bundle::verify_entry(&wrong_entry, artifact.program(), &cancel).unwrap();
    fs::write(
        &manifest_path,
        bundle::encode_manifest(&wrong_entry, BUILD_CONTRACT).unwrap(),
    )
    .unwrap();
    load("requires the normal artifact entry, not a named export");

    wrong_entry.export = None;
    fs::write(
        &manifest_path,
        bundle::encode_manifest(&wrong_entry, BUILD_CONTRACT).unwrap(),
    )
    .unwrap();
    load("selected verified Compact export and owner");

    // Same global function slot, owner and word PCs, but not the same artifact.
    let limit = draft.modules[owner]
        .constants
        .iter_mut()
        .find(|constant| constant.value == ConstantOperand::I32(i32::MAX))
        .unwrap();
    limit.value = ConstantOperand::I32(i32::MAX - 1);
    // A valid envelope and digest do not excuse stale executable evidence.
    // Start from the source-free envelope header and replace its KBC2 payload.
    let stale = wire::encode(&draft, &cancel).unwrap();
    let mut invalid = bytecode[..12].to_vec();
    invalid[4..8].copy_from_slice(&(stale.len() as u32).to_le_bytes());
    invalid.extend(stale);
    let mut stale_manifest = manifest.clone();
    stale_manifest.bytecode_digest = *hash(&invalid).as_bytes();
    fs::write(
        &manifest_path,
        bundle::encode_manifest(&stale_manifest, BUILD_CONTRACT).unwrap(),
    )
    .unwrap();
    fs::write(dir.0.join(BYTECODE_FILE), invalid).unwrap();
    load("compact update evidence");

    project_evidence(&mut draft, &cancel).unwrap();
    let other_generation = encode_artifact(draft, &cancel);
    assert_ne!(bytecode, other_generation);
    fs::write(&manifest_path, original).unwrap();
    fs::write(dir.0.join(BYTECODE_FILE), other_generation).unwrap();
    load("bytecode digest mismatch");
}

#[cfg(feature = "aot-build")]
#[test]
fn compact_publication_retires_failed_staging_and_keeps_the_first_bundle() {
    let cancel = CancellationToken::default();
    let mut draft = emit(OVERFLOW, &cancel);
    let entry = draft.exports.entry.as_ref().unwrap();
    let main = FunctionRef::new(
        draft
            .functions
            .iter()
            .position(|function| function.identity.named_declaration() == Some(entry))
            .unwrap(),
    );
    let owner = draft.root.index();
    widen_first_load(&mut draft, main);
    let bytecode = encode_artifact(draft, &cancel);
    let decoded = || CompactArtifact::from_bytes(&bytecode, &cancel).unwrap();
    let manifest = overflow_manifest(owner, main, &bytecode);
    let descriptor = bundle::verify_entry(&manifest, decoded().program(), &cancel).unwrap();
    let configuration = BackendConfiguration {
        backend: descriptor.code.backend.clone(),
        target: descriptor.code.target.clone(),
        options: manifest.backend_options,
    };
    let object = b"Non-executable object stand-in for the publication boundary.";
    let prepare = |configuration, artifact| {
        AotBuild::from_object(
            decoded(),
            configuration,
            NativeObjectProduct {
                bytes: object.to_vec(),
                artifact,
            },
            &cancel,
        )
    };
    let prepare_bundle = || prepare(configuration.clone(), descriptor.clone()).unwrap();
    let mut host_configuration = configuration.clone();
    host_configuration.target.features.push("avx512f".into());
    let mut host_descriptor = descriptor.clone();
    host_descriptor.code.target = host_configuration.target.clone();
    let error = prepare(host_configuration, host_descriptor).unwrap_err();
    assert!(
        error.0.contains("unsupported native backend/target/CPU"),
        "{error}"
    );

    let dir = Directory::new();
    let failed = dir.0.join("failed");
    let error = prepare_bundle()
        .publish(&failed, &cancel, |_, image, _| {
            fs::write(image, b"partial")?;
            Err(AotError("fixture linker failure".into()))
        })
        .unwrap_err();
    assert_eq!(error.0, "fixture linker failure");
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 0);

    let runtime_cancel = CancellationToken::default();
    let error = prepare_bundle()
        .publish(&failed, &runtime_cancel, |_, image, _| {
            fs::write(image, NOT_DLL)?;
            runtime_cancel.cancel();
            Ok(())
        })
        .unwrap_err();
    assert_eq!(error.0, "cancelled");
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 0);

    let path = dir.0.join("bundle");
    prepare_bundle()
        .publish(&path, &cancel, |written, image, symbol| {
            assert_eq!(fs::read(written)?, object);
            assert_eq!(symbol, bundle::symbol(main));
            fs::write(image, NOT_DLL)?;
            Ok(())
        })
        .unwrap();
    let (_, artifact, published) = verify_deployment(&path, &cancel).unwrap();
    assert!(artifact.source_package().is_none());
    assert_eq!(published, descriptor);
    let members =
        [BYTECODE_FILE, IMAGE_FILE, MANIFEST_FILE].map(|name| fs::read(path.join(name)).unwrap());
    assert!(!path.join("program.obj").exists());
    let error = prepare_bundle()
        .publish(&path, &cancel, |_, _, _| {
            panic!("must never invoke linker for an existing destination")
        })
        .unwrap_err();
    assert!(error.0.contains("destination already exists"), "{error}");
    assert_eq!(
        [BYTECODE_FILE, IMAGE_FILE, MANIFEST_FILE].map(|name| fs::read(path.join(name)).unwrap()),
        members
    );
}
