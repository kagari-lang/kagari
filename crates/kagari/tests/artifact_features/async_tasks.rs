//! Decode and execute the example without needing its source frontend.
// The source-free consumer and example share the checked Native provider and event loop.
#[path = "../../examples/async_tasks/admission.rs"]
mod admission;
#[path = "../../examples/async_tasks/host.rs"]
mod host;
#[path = "../../examples/async_tasks/provider.rs"]
mod provider;
#[cfg(feature = "source")]
#[path = "../../examples/async_tasks/source.rs"]
mod task_source;

#[cfg(not(feature = "source"))]
use std::path::{Path, PathBuf};
use std::{env, error::Error, fs};

#[cfg(feature = "source")]
use kagari::engine::source::{SourceSession, export};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::artifact::CompactArtifact;
#[cfg(feature = "source")]
use kagari_runtime::compact::CompactProviders;
use kagari_runtime::compact::DriveStatus;
#[cfg(any(feature = "stdlib", not(feature = "source")))]
use kagari_runtime::compact::FutureRoot;
#[cfg(feature = "source")]
use kagari_source::source::SourceFile;
#[cfg(any(feature = "stdlib", not(feature = "source")))]
use kagari_stdlib::portable;

type HostResult<T> = Result<T, Box<dyn Error>>;

#[cfg(feature = "source")]
#[test]
fn source_free_authored_future_runs_without_providers() {
    let cancel = CancellationToken::default();
    let source = SourceSession::core(None, &cancel).unwrap();
    let checked = source
        .compile_source(SourceFile::new(
            "authored-future.kgr",
            include_str!("../fixtures/authored_future.kgr"),
        ))
        .unwrap();
    let bytes = export(&checked, Default::default())
        .unwrap()
        .to_bytes(&cancel)
        .unwrap();
    let (product, source) = CompactArtifact::from_bytes(&bytes, &cancel)
        .unwrap()
        .into_parts();
    assert!(source.is_none());
    let program = CompactProviders::core(&cancel)
        .unwrap()
        .into_engine()
        .link(product, &cancel)
        .unwrap();
    let mut runtime = program.runtime(Default::default());
    let run = program.bind_async::<(), i32>("run").unwrap();
    let task = runtime.submit_with_cancel(run, (), &cancel).unwrap();
    assert!(task.outcome().is_none(), "admission performs no drive");
    assert_eq!(runtime.drive_ready().unwrap(), DriveStatus::Idle);
    assert_eq!(task.outcome().unwrap().result().unwrap(), 42);
    assert_eq!(runtime.drive_ready().unwrap(), DriveStatus::Idle);
}

#[cfg(any(feature = "stdlib", not(feature = "source")))]
#[test]
fn source_free_structured_pair_contract() {
    let cancel = CancellationToken::default();
    #[cfg(feature = "source")]
    let bytes = {
        let source = SourceSession::standard(None, &cancel).unwrap();
        let checked = source
            .compile_source(SourceFile::new(
                "async-pairs.kgr",
                include_str!("../fixtures/async_pairs.kgr"),
            ))
            .unwrap();
        export(&checked, Default::default())
            .unwrap()
            .to_bytes(&cancel)
            .unwrap()
    };
    #[cfg(not(feature = "source"))]
    let bytes = fs::read(env::var_os("KAGARI_ASYNC_PAIRS_ARTIFACT").map_or_else(
        || Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/fixtures/async_pairs.kbc"),
        PathBuf::from,
    ))
    .expect("emit async_pairs.kbc with scripts/check_features.py first");
    let (product, source) = CompactArtifact::from_bytes(&bytes, &cancel)
        .unwrap()
        .into_parts();
    assert!(source.is_none());
    let program = portable::installation(Default::default(), &cancel)
        .unwrap()
        .into_engine()
        .link(product, &cancel)
        .unwrap();
    let run = program.bind_async::<(), i32>("run").unwrap();
    let factory = program.bind::<(), FutureRoot<i32>>("run").unwrap();
    let mut runtime = program.runtime(Default::default());

    let queued = runtime.submit_with_cancel(run, (), &cancel).unwrap();
    assert!(queued.outcome().is_none());
    assert_eq!(runtime.drive_ready().unwrap(), DriveStatus::Idle);
    assert_eq!(queued.outcome().unwrap().result().unwrap(), 34);

    let scope = runtime.task_scope();
    let cold = runtime.call_with_cancel(factory, (), &cancel).unwrap();
    let task = scope.spawn(&mut runtime, &cold).unwrap();
    drop(cold);
    assert!(task.outcome().is_none());
    assert_eq!(runtime.drive_ready().unwrap(), DriveStatus::Idle);
    assert_eq!(task.outcome().unwrap().result().unwrap(), 34);
    scope.close(&mut runtime).unwrap();
}

#[test]
fn source_free_async_execution_contract() {
    let cancel = CancellationToken::default();
    let bytes = match env::var_os("KAGARI_ASYNC_TASKS_ARTIFACT") {
        Some(path) => fs::read(path).expect("read the emitted async_tasks artifact"),
        #[cfg(feature = "source")]
        None => task_source::artifact_bytes(&cancel).unwrap(),
        #[cfg(not(feature = "source"))]
        None => fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/fixtures/async_tasks.kbc"),
        )
        .expect("emit the async_tasks example artifact first"),
    };
    assert!(
        CompactArtifact::from_bytes(&bytes, &cancel)
            .unwrap()
            .source_package()
            .is_none()
    );
    host::run_artifact(&bytes, &cancel).unwrap();
}
