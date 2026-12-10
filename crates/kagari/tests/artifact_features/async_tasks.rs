//! Decode and execute the example without needing its source frontend.
// The source-free consumer and example share the checked Native provider and event loop.
#[path = "../../examples/async_tasks/host.rs"]
mod host;
#[path = "../../examples/async_tasks/provider.rs"]
mod provider;
#[cfg(feature = "stdlib")]
#[path = "../../examples/async_tasks/source.rs"]
mod task_source;

use std::error::Error;
#[cfg(all(feature = "source", not(feature = "stdlib")))]
use std::process::Command;
#[cfg(not(feature = "stdlib"))]
use std::{
    env, fs,
    path::{Path, PathBuf},
};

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
    let task = runtime.submit(run, (), &cancel).unwrap();
    let mut yields = 0;
    for _ in 0..1000 {
        match runtime.drive_bounded(1).unwrap() {
            DriveStatus::Runnable => yields += 1,
            DriveStatus::Idle => break,
            DriveStatus::Waiting => panic!("a script-only Future has no external wait"),
        }
    }
    assert!(yields > 1);
    assert_eq!(task.outcome().unwrap().result().unwrap(), 42);
    assert_eq!(runtime.drive_bounded(1).unwrap(), DriveStatus::Idle);
}

#[cfg(any(feature = "stdlib", not(feature = "source")))]
#[test]
fn source_free_structured_pair_contract() {
    let cancel = CancellationToken::default();
    #[cfg(feature = "stdlib")]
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

    let queued = runtime.submit(run, (), &cancel).unwrap();
    assert!(queued.outcome().is_none());
    assert_eq!(runtime.drive_ready().unwrap(), DriveStatus::Idle);
    assert_eq!(queued.outcome().unwrap().result().unwrap(), 34);

    let scope = runtime.task_scope();
    let cold = runtime.call(factory, (), &cancel).unwrap();
    let task = scope.spawn(&mut runtime, &cold).unwrap();
    drop(cold);
    assert!(task.outcome().is_none());
    assert_eq!(runtime.drive_ready().unwrap(), DriveStatus::Idle);
    assert_eq!(task.outcome().unwrap().result().unwrap(), 34);
    scope.close(&mut runtime).unwrap();
}

#[cfg(feature = "stdlib")]
fn async_tasks_bytes(cancel: &CancellationToken) -> Vec<u8> {
    task_source::artifact_bytes(cancel).unwrap()
}

#[cfg(not(feature = "stdlib"))]
fn async_tasks_bytes(_cancel: &CancellationToken) -> Vec<u8> {
    if let Some(path) = env::var_os("KAGARI_ASYNC_TASKS_ARTIFACT") {
        return fs::read(PathBuf::from(path)).expect("read the emitted async_tasks artifact");
    }
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .unwrap();
    let path = workspace.join("target/fixtures/async_tasks.kbc");
    #[cfg(feature = "source")]
    {
        // A normal source build need not enable the optional stdlib profile.
        let output = Command::new(env!("CARGO"))
            .current_dir(workspace)
            .args([
                "run",
                "--locked",
                "--offline",
                "-p",
                "kagari",
                "--no-default-features",
                "--features",
                "stdlib",
                "--example",
                "async_tasks",
                "--",
            ])
            .arg(&path)
            .output()
            .expect("run the authored async_tasks emitter");
        assert!(
            output.status.success(),
            "async_tasks emitter failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    fs::read(path).expect("emit the async_tasks example artifact first")
}

#[test]
fn source_free_async_execution_contract() {
    let cancel = CancellationToken::default();
    host::run_artifact(&async_tasks_bytes(&cancel), &cancel).unwrap();
}
