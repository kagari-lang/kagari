#[cfg(feature = "aot-build")]
mod deployment;

use super::CompactAotBundle;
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
    let manifest = NativeBundleManifest {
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
        bytecode_digest: *hash(&bytecode).as_bytes(),
        image_digest: *hash(NOT_DLL).as_bytes(),
        export: None,
        module: owner as u32,
        function: main.index() as u32,
        symbol: bundle::symbol(main),
        safepoints: vec![0, 4, 5],
        overflow_points: vec![4],
    };
    let dir = Directory::new();
    fs::write(dir.0.join(BYTECODE_FILE), &bytecode).unwrap();
    fs::write(dir.0.join(IMAGE_FILE), NOT_DLL).unwrap();
    let manifest_path = dir.0.join(MANIFEST_FILE);
    let load = |expected: &str| {
        // SAFETY: only the test writes this absolute directory and the image is
        // deliberately non-executable. Each attempt is synchronous.
        let error = unsafe { CompactAotBundle::load(&dir.0, &cancel) }.unwrap_err();
        assert!(
            error.0.contains(expected),
            "expected {expected:?}, got {error}"
        );
    };
    let original = bundle::encode_manifest(&manifest, BUILD_CONTRACT).unwrap();
    fs::write(&manifest_path, &original).unwrap();
    load("open Compact DLL");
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
