use crate::program::tests::source_preparation::standard_engine;
use crate::{context::ExecutionContext, program::Compilation};
use kagari_bytecode::artifact::KbcArtifact;
use kagari_compiler::{
    bytecode::lower_program_to_bytecode,
    source::{admission::CheckedCompilation, program::lower_program_with_demands},
};
use kagari_runtime::module::entry::ProgramEntry;
use kagari_runtime::reload::ReloadValidationError;
use kagari_sema::db::SemanticDb;
use kagari_source::source_database::{SourceDatabase, SourceLayer};

#[test]

fn prepared_reload_preserves_abi_validation_and_the_previous_version_on_failure() {
    let engine = standard_engine();
    // Author a provider-free ABI fixture and admit only its verified artifact.
    let prepare = |source: &str| {
        let mut sources = SourceDatabase::default();
        let root = sources
            .set("reload", source.into(), SourceLayer::Base)
            .unwrap();
        let mut analysis = SemanticDb::default();
        let checked = analysis
            .snapshot(sources.snapshot(), &Default::default())
            .unwrap()
            .check_program(root, &Default::default())
            .unwrap();
        let mir = lower_program_with_demands(
            &CheckedCompilation::from_program(&checked, &Default::default()).unwrap(),
            &Default::default(),
            None,
        )
        .unwrap();
        let bytecode = lower_program_to_bytecode(&mir, &Default::default()).unwrap();
        let artifact =
            KbcArtifact::from_verified(bytecode, Default::default(), &Default::default()).unwrap();
        Compilation::from_artifact(artifact, &Default::default(), &Default::default()).unwrap()
    };
    let first = prepare("pub fn main() -> i32 { 1 }");
    let second = prepare("pub fn main() -> i32 { 2 }");
    let incompatible = prepare("pub fn main() -> bool { true }");
    let context = ExecutionContext::default();
    let mut runtime = engine.runtime(context.clone());
    let old = runtime
        .load_program(first.program(), Default::default())
        .unwrap();
    let independent = runtime
        .load_program(first.program(), Default::default())
        .unwrap();
    let root = old.root();
    let retained = runtime.bind_function::<(), i32>(&root, "main").unwrap();
    assert_ne!(
        runtime.select_program(&old).unwrap().id,
        runtime.select_program(&independent).unwrap().id
    );
    runtime
        .program(&old)
        .map_err(ReloadValidationError::Runtime)
        .and_then(|base| base.prepare_replacement(second.program(), &Default::default()))
        .and_then(|candidate| runtime.replace_program(&old, &candidate, Default::default()))
        .unwrap();
    let current = old.clone();
    let selected = runtime.select_program(&current).unwrap();
    assert!(
        second
            .program()
            .bytecode()
            .same_version(selected.verified_program())
    );
    let error = runtime
        .program(&current)
        .map_err(ReloadValidationError::Runtime)
        .and_then(|base| base.prepare_replacement(incompatible.program(), &Default::default()))
        .and_then(|candidate| runtime.replace_program(&current, &candidate, Default::default()))
        .unwrap_err();
    assert!(
        matches!(error, ReloadValidationError::PublicExportMismatch),
        "{error:?}"
    );
    assert_eq!(
        runtime.select_program(&current).unwrap().key(),
        selected.key()
    );
    runtime
        .program(&old)
        .map_err(ReloadValidationError::Runtime)
        .and_then(|base| base.prepare_replacement(second.program(), &Default::default()))
        .and_then(|candidate| runtime.replace_program(&old, &candidate, Default::default()))
        .unwrap();
    assert_eq!(runtime.call(&retained, ()).unwrap(), 2);
    let rebound = runtime.bind_function::<(), i32>(&root, "main").unwrap();
    assert_eq!(runtime.call(&rebound, ()).unwrap(), 2);
    let separate = runtime
        .bind_function::<(), i32>(&independent.root(), "main")
        .unwrap();
    assert_eq!(runtime.call(&separate, ()).unwrap(), 1);
    assert_eq!(
        runtime
            .execute(&old, ProgramEntry::Main, &[], &context)
            .unwrap()
            .return_value
            .as_i32()
            .unwrap(),
        2
    );
    assert_eq!(
        runtime
            .execute(&current, ProgramEntry::Main, &[], &context)
            .unwrap()
            .return_value
            .as_i32()
            .unwrap(),
        2
    );
}
