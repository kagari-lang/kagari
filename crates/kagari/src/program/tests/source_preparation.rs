use crate::{
    context::ExecutionContext,
    engine::{
        KagariEngine,
        source::{LegacyArtifactOptions, PreparationOptions},
    },
    error::EmbeddingError,
    program::{Program, ProgramPreparationError},
};
use kagari_runtime::module::entry::ProgramEntry;
use kagari_source::source::SourceFile;

pub(super) fn standard_engine() -> KagariEngine {
    let mut builder = KagariEngine::builder().unwrap();
    builder
        .install_standard_library(None, &Default::default())
        .unwrap();
    builder.build().unwrap()
}

#[test]
fn prepared_source_survives_session_disposal_and_independent_runtime_binding() {
    fn send_sync<T: Send + Sync>() {}

    send_sync::<Program>();
    let program = {
        let engine = standard_engine();
        engine
            .compile_to_program(
                SourceFile::new("detached.kgr", "fn main() -> i32 { 42 }"),
                PreparationOptions::default(),
            )
            .unwrap()
    };
    // The same canonical product is directly installable without an SDK Runtime.
    let mut direct = standard_engine()
        .native_installation()
        .runtime(Default::default());
    let installed = direct
        .load_verified_program("direct", program.clone().into_verified())
        .unwrap();
    let mut vm = direct;
    let loaded = vm.select_program(&installed).unwrap();
    vm.collect_garbage().unwrap();
    let roots = vm.gc_stats().root_registrations;
    let result = vm
        .execute_module(&loaded, ProgramEntry::Main, vm.execution_options())
        .unwrap();
    assert_eq!(result.return_value.as_i32().unwrap(), 42);
    drop(result);
    vm.collect_garbage().unwrap();
    assert_eq!(vm.gc_stats().root_registrations, roots);
    for _ in 0..2 {
        // Independent engines install the same verified executable separately.
        let engine = standard_engine();
        let context = ExecutionContext::default();
        let mut runtime = engine.runtime(context.clone());
        let loaded = runtime.load_program(&program, Default::default()).unwrap();
        assert_eq!(
            runtime
                .execute(&loaded, ProgramEntry::Main, &[], &context)
                .unwrap()
                .return_value
                .as_i32()
                .unwrap(),
            42
        );
    }
}

#[test]
fn cancelled_preparation_rejects_source_checked_and_artifact_input() {
    let engine = standard_engine();
    let checked = engine
        .compile_source(SourceFile::new("cancelled.kgr", "fn main() -> i32 { 42 }"))
        .unwrap();
    let artifact = engine.emit_artifact(&checked, Default::default()).unwrap();
    let export = LegacyArtifactOptions {
        retain_source: true,
        ..Default::default()
    };
    export.lowering.cancel.cancel();
    assert!(matches!(
        engine.emit_artifact(&checked, export),
        Err(EmbeddingError::Cancelled)
    ));
    let options = PreparationOptions::default();
    options.lowering.cancel.cancel();
    assert!(matches!(
        Program::from_artifact(artifact, &Default::default(), &options.lowering.cancel),
        Err(ProgramPreparationError::Cancelled)
    ));
    assert!(matches!(
        engine.prepare(&checked, options.clone()),
        Err(EmbeddingError::Cancelled)
    ));
    assert!(matches!(
        engine.compile_to_program(
            SourceFile::new("cancelled.kgr", "fn main() -> i32 { 42 }"),
            options,
        ),
        Err(EmbeddingError::Cancelled)
    ));
}
