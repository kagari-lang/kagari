use super::verify_deployment;
use crate::aot::{BUILD_CONTRACT, TestDirectory, image_digest};
use blake3::hash;
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_bytecode::{artifact::CompactArtifact, native::bundle, verify::VerifiedCompactProgram};
use kagari_compiler::{
    bytecode::compact_emit::emit_with_level,
    source::{
        admission::CheckedCompilation, lower::instances::MirLoweringOptions,
        program::lower_program_with_demands,
    },
};
use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION,
    ids::FunctionRef,
    native_bundle::{
        BYTECODE_FILE, IMAGE_FILE, MANIFEST_FILE, NativeBody, NativeBundleManifest, UpdateMode,
    },
};
use kagari_mir::passes::OptLevel;
use kagari_sema::db::SemanticDb;
use kagari_source::source_database::{SourceDatabase, SourceLayer};
use std::{fs, path::Path};

const ROOT: &str = include_str!("../../../tests/fixtures/aot/root.kgr");
const MATH: &str = include_str!("../../../tests/fixtures/aot/math.kgr");
const NOT_DLL: &[u8] = b"not an executable Windows image";

fn compile(cancel: &CancellationToken) -> CompactArtifact {
    let mut sources = SourceDatabase::default();
    sources
        .bind_module("root.kgr", ModuleIdentity::root("aot_fixture"))
        .unwrap();
    sources
        .bind_module(
            "math.kgr",
            ModuleIdentity::new("aot_fixture", ["math"]).unwrap(),
        )
        .unwrap();
    let root = sources
        .set("root.kgr", ROOT.into(), SourceLayer::Base)
        .unwrap();
    sources
        .set("math.kgr", MATH.into(), SourceLayer::Base)
        .unwrap();
    let snapshot = SemanticDb::default()
        .snapshot(sources.snapshot(), cancel)
        .unwrap();
    let checked = snapshot.check_program(root, cancel).unwrap();
    let input = CheckedCompilation::from_program(&checked, cancel).unwrap();
    let mir = lower_program_with_demands(&input, &MirLoweringOptions::default(), None).unwrap();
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
    manifest.image_digest = image_digest(manifest.updates, NOT_DLL);
    fs::write(directory.0.join(BYTECODE_FILE), &bytecode).unwrap();
    fs::write(directory.0.join(IMAGE_FILE), NOT_DLL).unwrap();
    write_manifest(&directory.0, &manifest);
    verify_deployment(&directory.0, &cancel).unwrap();

    #[cfg(all(target_arch = "x86_64", target_os = "windows", target_env = "msvc"))]
    {
        // SAFETY: the test owns the directory and knows this is not executable.
        let error = unsafe { super::AotBundle::load(&directory.0, &cancel) }.unwrap_err();
        assert!(error.0.starts_with("open Compact DLL:"), "{error}");
    }

    manifest.updates = UpdateMode::Reloadable;
    write_manifest(&directory.0, &manifest);
    let error = verify_deployment(&directory.0, &cancel).unwrap_err();
    assert_eq!(error.0, "bundle image is empty or its digest differs");
    manifest.updates = UpdateMode::Static;

    assert_eq!(manifest.cancellation, EXECUTION_CANCELLATION);
    manifest.cancellation = !EXECUTION_CANCELLATION;
    write_manifest(&directory.0, &manifest);
    let error = verify_deployment(&directory.0, &cancel).unwrap_err();
    assert_eq!(error.0, "bundle execution cancellation policy mismatch");
    #[cfg(all(target_arch = "x86_64", target_os = "windows", target_env = "msvc"))]
    {
        // SAFETY: a matching digest of an inert image must not reach the loader.
        let public_error = unsafe { super::AotBundle::load(&directory.0, &cancel) }.unwrap_err();
        assert_eq!(public_error.0, error.0);
    }
    manifest.cancellation = EXECUTION_CANCELLATION;

    let callee = manifest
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

    write_manifest(
        &directory.0,
        &NativeBundleManifest {
            bytecode_digest: [0; 32],
            ..manifest
        },
    );
    assert!(
        verify_deployment(&directory.0, &cancel)
            .unwrap_err()
            .0
            .contains("bytecode digest mismatch")
    );
}
