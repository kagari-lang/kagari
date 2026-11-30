use crate::{
    BytecodeArtifact, context::ExecutionContext, engine::KagariEngine, program::Program,
    test_support::cancellation::cancel_after,
};
use kagari_runtime::{error::RuntimeErrorKind, host::HostError, module::entry::ProgramEntry};
use kagari_source::source::SourceFile;
use kagari_stdlib::{io, portable};
use std::sync::{Arc, Mutex};

fn output(events: Arc<Mutex<Vec<(String, &'static str)>>>) -> io::OutputBindings {
    io::bindings(move |cx, message, suffix| {
        let message = cx
            .read_string(message, str::to_owned)
            .map_err(|error| HostError::new(error.to_string()))?;
        events.lock().unwrap().push((message, suffix));
        Ok(())
    })
}

#[test]
fn never_preserves_effects_and_releases_resources_on_traps_and_cancellation() {
    let authoring_events = Arc::new(Mutex::new(Vec::new()));
    let mut builder = KagariEngine::builder().unwrap();
    builder
        .install_standard_library(Some(output(authoring_events.clone())), &Default::default())
        .unwrap();
    let compiler = builder.build().unwrap();
    let artifact = compiler
        .compile_to_artifact(
            SourceFile::new(
                "never-effects.kgr",
                include_str!("../../../../../tests/fixtures/language/never/never-effects.kgr"),
            ),
            Default::default(),
        )
        .unwrap();
    assert!(
        authoring_events.lock().unwrap().is_empty(),
        "authoring must not write"
    );
    let without_output = portable::installation(None, &Default::default()).unwrap();
    let effects = Arc::new(Mutex::new(Vec::new()));
    let with_output =
        portable::installation(Some(output(effects.clone())), &Default::default()).unwrap();
    for encoded in [false, true] {
        let artifact = if encoded {
            BytecodeArtifact::from_bytes(
                &artifact.records().to_bytes(artifact.definitions()).unwrap(),
            )
            .unwrap()
        } else {
            artifact.clone()
        };
        let context = ExecutionContext::default();

        let prepared =
            Program::from_artifact(artifact, &Default::default(), &context.cancellation).unwrap();
        let mut missing = without_output.runtime(Default::default());
        let error = missing
            .load_program(&prepared, Default::default())
            .unwrap_err();
        assert_eq!(error.kind(), RuntimeErrorKind::ModuleValidation);
        assert!(
            error
                .to_string()
                .contains("native binding is not installed"),
            "{error}"
        );
        assert_eq!(missing.modules().loaded_count(), 0);

        effects.lock().unwrap().clear();
        let mut runtime = with_output.runtime(Default::default());
        runtime.set_default_context(context.clone());
        let loaded = runtime.load_program(&prepared, Default::default()).unwrap();
        assert!(effects.lock().unwrap().is_empty(), "loading must not write");
        runtime.collect_garbage().unwrap();
        let roots = runtime.gc_stats().root_registrations;
        let error = runtime
            .execute(&loaded, ProgramEntry::Main, &[], &context)
            .unwrap_err();
        assert_eq!(error.code(), "KG_RUNTIME_SCRIPT_TRAP");
        assert_eq!(*effects.lock().unwrap(), [("before 20".to_owned(), "")]);
        assert!(runtime.execution_root().is_none());
        runtime.collect_garbage().unwrap();
        assert_eq!(runtime.gc_stats().root_registrations, roots);

        let selected = runtime.select_program(&loaded).unwrap();
        let mut cancellation = cancel_after(&mut runtime, &selected, 20);
        let error = cancellation
            .runtime_mut()
            .execute(&loaded, ProgramEntry::Export("forever"), &[], &context)
            .unwrap_err();
        assert_eq!(error.code(), "KG_RUNTIME_CANCELLED");
        drop(cancellation);
        assert!(runtime.execution_root().is_none());
        runtime.collect_garbage().unwrap();
        assert_eq!(runtime.gc_stats().root_registrations, roots);

        assert_eq!(
            runtime
                .execute(
                    &loaded,
                    ProgramEntry::Export("healthy"),
                    &[],
                    &ExecutionContext::default(),
                )
                .unwrap()
                .return_value
                .as_i32()
                .unwrap(),
            42
        );
        assert_eq!(*effects.lock().unwrap(), [("before 20".to_owned(), "")]);
    }
    assert!(
        authoring_events.lock().unwrap().is_empty(),
        "portable execution must not call the authoring sink"
    );
}
