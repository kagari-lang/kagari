//! Compile the actual example once, then execute it with no frontend dependency.
// Cross-target sharing keeps the emitter, standalone consumer and example on the
// exact same public provider and host-driving contract.
#[path = "../../examples/async_tasks/host.rs"]
mod host;
#[path = "../../examples/async_tasks/provider.rs"]
mod provider;
#[cfg(feature = "stdlib")]
#[path = "../../examples/async_tasks/source.rs"]
mod task_source;

#[cfg(feature = "source")]
use kagari::engine::KagariEngine;
use kagari::{BytecodeArtifact, program::Program};
use kagari_runtime::native::module::NativeModule;
use kagari_stdlib::portable;

#[cfg(feature = "source")]
use kagari::runtime::Runtime;
#[cfg(feature = "source")]
use kagari_runtime::{execution::owned::DriveResult, session::owned::OwnedExecution};
#[cfg(feature = "source")]
use kagari_source::source::SourceFile;
use provider::FakeIo;
#[cfg(feature = "source")]
use std::num::NonZeroUsize;
#[cfg(all(feature = "source", not(feature = "stdlib")))]
use std::process::Command;
use std::{fs, path::Path};
#[cfg(any(feature = "stdlib", not(feature = "source")))]
use std::{
    future::Future,
    pin::Pin,
    sync::{
        Arc,
        mpsc::{self, SyncSender, TrySendError},
    },
    task::{Context, Poll, Wake, Waker},
    time::Duration,
};

#[cfg(any(feature = "stdlib", not(feature = "source")))]
struct Notify(SyncSender<()>);

#[cfg(any(feature = "stdlib", not(feature = "source")))]
impl Wake for Notify {
    fn wake(self: Arc<Self>) {
        match self.0.try_send(()) {
            Ok(()) | Err(TrySendError::Full(())) => {}
            Err(TrySendError::Disconnected(())) => panic!("artifact driver disconnected"),
        }
    }
}

#[cfg(feature = "source")]
#[test]
fn source_free_authored_future_runs_without_providers() {
    let bytes = {
        let artifact = KagariEngine::default()
            .compile_to_artifact(
                SourceFile::new(
                    "memory://authored-future.kgr",
                    include_str!("../fixtures/authored_future.kgr"),
                ),
                Default::default(),
            )
            .unwrap();
        artifact.records().to_bytes(artifact.definitions()).unwrap()
    };
    let artifact = BytecodeArtifact::from_bytes(&bytes).unwrap();
    let program =
        Program::from_artifact(artifact, &Default::default(), &Default::default()).unwrap();
    assert!(program.bytecode().source_package().is_none());
    let mut runtime = KagariEngine::default().runtime(Default::default());
    let loaded = runtime.load_program(&program, Default::default()).unwrap();
    let selected = runtime.select_program(&loaded).unwrap();
    runtime.collect_garbage().unwrap();
    let baseline = runtime.gc_stats().root_registrations;

    let complete = |runtime: &mut Runtime, owner: OwnedExecution| {
        let slice = NonZeroUsize::new(1).unwrap();
        for _ in 0..1000 {
            match runtime.drive(&owner, slice).unwrap() {
                DriveResult::Runnable => {
                    runtime.collect_garbage().unwrap();
                }
                DriveResult::Complete(value) => return value.unwrap(),
                DriveResult::Waiting => panic!("script-only Future unexpectedly waited"),
            }
        }
        panic!("expected bounded completion");
    };
    let factory = runtime
        .start(&selected, "run", &[], Default::default())
        .unwrap();
    let future = complete(&mut runtime, factory);
    let execution = runtime.start_future(&future, Default::default()).unwrap();
    drop(future);
    let result = complete(&mut runtime, execution);
    assert_eq!(result.as_i32(), Some(42));
    drop(result);
    runtime.collect_garbage().unwrap();
    assert_eq!(runtime.gc_stats().root_registrations, baseline);
}

#[cfg(any(feature = "stdlib", not(feature = "source")))]
#[test]
fn source_free_structured_pair_contract() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/fixtures/async_pairs.kbc");
    #[cfg(feature = "stdlib")]
    {
        let mut builder = KagariEngine::builder().unwrap();
        builder
            .install_standard_library(None, &Default::default())
            .unwrap();
        let engine = builder.build().unwrap();
        let source = include_str!("../fixtures/async_pairs.kgr");
        let artifact = engine
            .compile_to_artifact(
                SourceFile::new("memory://async-pairs.kgr", source),
                Default::default(),
            )
            .unwrap();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            &path,
            artifact.records().to_bytes(artifact.definitions()).unwrap(),
        )
        .unwrap();
    }
    let bytes = fs::read(path).expect("emit async_pairs with the stdlib feature first");
    let artifact = BytecodeArtifact::from_bytes(&bytes).unwrap();
    let program =
        Program::from_artifact(artifact, &Default::default(), &Default::default()).unwrap();
    assert!(program.bytecode().source_package().is_none());
    let mut runtime = portable::installation(None, &Default::default())
        .unwrap()
        .runtime(Default::default());
    runtime.set_default_context(Default::default());
    let module = runtime.load_program(&program, Default::default()).unwrap();
    let run = runtime
        .bind_async_function::<(), i32>(&module.root(), "run")
        .unwrap();
    let (send, ready) = mpsc::sync_channel(1);
    let wake = Waker::from(Arc::new(Notify(send)));
    let mut cx = Context::from_waker(&wake);
    assert!(runtime.poll(&mut cx).is_pending());
    let mut ticket = runtime.submit_async(&run, ()).unwrap();
    for _ in 0..100 {
        ready
            .recv_timeout(Duration::from_secs(2))
            .expect("submitted composition must notify its runtime driver");
        assert!(runtime.poll(&mut cx).is_pending());
        runtime.collect_garbage().unwrap();
        if ticket.is_finished() {
            break;
        }
    }
    assert!(matches!(
        Pin::new(&mut ticket).poll(&mut cx),
        Poll::Ready(Ok(34))
    ));

    // The direct path borrows Runtime and must drive the same decoded composition
    // without an external runtime poll. Only real wakes permit another Future poll.
    while ready.try_recv().is_ok() {}
    let mut call = runtime.call_async(&run, ()).unwrap();
    let mut result = None;
    for _ in 0..100 {
        match Pin::new(&mut call).poll(&mut cx) {
            Poll::Ready(value) => {
                result = Some(value.unwrap());
                break;
            }
            Poll::Pending => ready
                .recv_timeout(Duration::from_secs(2))
                .expect("direct composition must wake its awaiting task"),
        }
    }
    assert_eq!(result, Some(34));
    drop(call);
    assert!(runtime.take_task_event().is_none());
    runtime.close().unwrap();
}

#[cfg(feature = "stdlib")]
fn async_tasks_bytes() -> Vec<u8> {
    let (engine, checked) = task_source::compile(&FakeIo::default()).unwrap();
    task_source::artifact_bytes(&engine, &checked).unwrap()
}

#[cfg(not(feature = "stdlib"))]
fn async_tasks_bytes() -> Vec<u8> {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .unwrap();
    let path = workspace.join("target/fixtures/async_tasks.kbc");
    #[cfg(feature = "source")]
    {
        // A normal source build need not enable the SDK's optional stdlib feature.
        // Run the same emitter with that feature rather than expecting a cached artifact.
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
    let cancel = Default::default();
    let mut runtime = portable::installation(None, &cancel)
        .unwrap()
        .runtime(Default::default());
    runtime.set_default_context(Default::default());
    let core = portable::core_catalog(&cancel).unwrap();
    let io = FakeIo::default();
    let services = [
        io.module("demo::rpc", &core).unwrap(),
        io.module("demo::database", &core).unwrap(),
    ];
    NativeModule::install_all(&services, &mut runtime).unwrap();

    let artifact = BytecodeArtifact::from_bytes(&async_tasks_bytes()).unwrap();
    let program = Program::from_artifact(artifact, &Default::default(), &cancel).unwrap();
    assert!(program.bytecode().source_package().is_none());
    host::run_with_runtime(runtime, program, io).unwrap();
}
