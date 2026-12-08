use super::{CompactJitError, link_entry};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::compact::{artifact::CompactArtifact, verify::VerifiedCompactProgram};
use kagari_codegen_cranelift::CraneliftBackend;
use kagari_compiler::{
    bytecode::compact_emit::emit_with_level,
    source::{
        admission::CheckedCompilation, lower::instances::MirLoweringOptions,
        program::lower_program_with_demands,
    },
};
use kagari_mir::passes::OptLevel;
use kagari_runtime::{
    compact::{Engine, Limits},
    error::RuntimeErrorKind,
};
use kagari_sema::db::SemanticDb;
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};
use std::sync::Arc;

const MAIN: &str = include_str!("../../../../tests/fixtures/compact-jit-main.kgr");
const INELIGIBLE: &str = include_str!("../../../../tests/fixtures/compact-jit-ineligible.kgr");

fn strip(source: &str, cancel: &CancellationToken) -> Vec<u8> {
    let file = Arc::new(SourceFile::new("compact-jit.kgr", source));
    let root = file.id();
    let checked = SemanticDb::default()
        .snapshot(SourceSnapshot::single_file(file), cancel)
        .unwrap()
        .check_program(root, cancel)
        .unwrap();
    let input = CheckedCompilation::from_program(&checked, cancel).unwrap();
    let mut options = MirLoweringOptions::default();
    options.optimization.level = OptLevel::None;
    let mir = lower_program_with_demands(&input, &options, None).unwrap();
    let draft = emit_with_level(&mir, OptLevel::None, cancel).unwrap();
    let seal = VerifiedCompactProgram::new(draft, cancel).unwrap();
    CompactArtifact::from_verified(seal, cancel)
        .unwrap()
        .to_bytes(cancel)
        .unwrap()
}

fn read(bytes: &[u8], cancel: &CancellationToken) -> VerifiedCompactProgram {
    let (seal, attachment) = CompactArtifact::from_bytes(bytes, cancel)
        .unwrap()
        .into_parts();
    assert!(attachment.is_none());
    seal
}

#[test]
fn compact_jit_links_the_normal_entry_and_the_actor_retains_code() {
    let cancel = CancellationToken::default();
    let bytes = strip(MAIN, &cancel);
    let mut actor = {
        let engine = Engine::default();
        let backend = CraneliftBackend::for_host().unwrap();
        let program = link_entry(&engine, read(&bytes, &cancel), &backend, &cancel).unwrap();
        program.runtime(Limits::default())
    };
    let denied = actor
        .start_entry(&cancel)
        .err()
        .expect("cannot queue a native entry");
    assert_eq!(denied.kind(), RuntimeErrorKind::UnsupportedExecution);
    assert_eq!(actor.run_entry(&cancel).unwrap().scalar::<i32>(), Some(42));
}

#[test]
fn compact_jit_rejects_ineligible_main_instead_of_linking_interpreter() {
    let cancel = CancellationToken::default();
    let bytes = strip(INELIGIBLE, &cancel);
    let engine = Engine::default();
    let backend = CraneliftBackend::for_host().unwrap();
    let result = link_entry(&engine, read(&bytes, &cancel), &backend, &cancel);
    let Err(CompactJitError::Compile(error)) = result else {
        panic!("ineligible JIT input must fail during compilation, without producing a program");
    };
    assert!(error.is_unsupported());
    assert!(
        error
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message.contains("i16"))
    );

    // The same seal is valid for interpretation only when explicitly linked that way.
    let interpreted = engine.link(read(&bytes, &cancel), &cancel).unwrap();
    let mut actor = interpreted.runtime(Limits::default());
    assert_eq!(actor.run_entry(&cancel).unwrap().scalar::<i16>(), Some(42));
}
