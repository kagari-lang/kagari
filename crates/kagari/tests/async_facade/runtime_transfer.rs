use std::thread;

use kagari::engine::{
    core_engine,
    source::{SourceSession, prepare},
};
use kagari_base::cancellation::CancellationToken;
use kagari_runtime::compact::RuntimeLimits;
use kagari_source::source::SourceFile;
use tokio::{runtime::Builder, sync::mpsc, task};

#[test]
fn task_owns_a_live_runtime_across_message_receive_awaits() {
    let cancel = CancellationToken::default();
    let source = SourceSession::core(None, &cancel).unwrap();
    let checked = source
        .compile_source(SourceFile::new(
            "transfer.kgr",
            include_str!("../fixtures/embedding/runtime-transfer.kgr"),
        ))
        .unwrap();
    let program = core_engine(&cancel)
        .unwrap()
        .link(prepare(&checked, &Default::default()).unwrap(), &cancel)
        .unwrap();
    let mut actor = program.runtime(RuntimeLimits::default());
    let make = program
        .bind_struct_as::<()>("make", "Payload", &[])
        .unwrap();
    let healthy = program.bind::<(), i32>("healthy").unwrap();
    let payload = actor.call_struct_with_cancel(&make, (), &cancel).unwrap();
    let array = actor
        .reflect_indexed_field(&payload, "items", &cancel)
        .unwrap();
    drop(payload);
    drop(program);
    let origin = thread::current().id();
    let executor = Builder::new_multi_thread()
        .worker_threads(2)
        .build()
        .unwrap();
    let (mut actor, array, cancel) = executor.block_on(async move {
        let (commands, mut receive) = mpsc::channel::<()>(1);
        let (responses, mut results) = mpsc::channel(1);
        // spawn requires the future and its returned owned state to be Send.
        let worker = task::spawn(async move {
            let mut array = array;
            while receive.recv().await.is_some() {
                assert_ne!(thread::current().id(), origin);
                let previous = actor.reflect_get_index::<i32>(&array, 0, &cancel).unwrap();
                array = actor
                    .reflect_set_index::<i32>(&array, 0, previous + 1, &cancel)
                    .unwrap();
                assert_eq!(actor.call_with_cancel(healthy, (), &cancel).unwrap(), 42);
                responses.send(previous + 1).await.unwrap();
            }
            (actor, array, cancel)
        });
        for expected in [41, 42] {
            commands.send(()).await.unwrap();
            assert_eq!(results.recv().await, Some(expected));
        }
        drop(commands);
        worker.await.unwrap()
    });
    assert_eq!(
        actor.reflect_get_index::<i32>(&array, 0, &cancel).unwrap(),
        42
    );
    assert_eq!(actor.call_with_cancel(healthy, (), &cancel).unwrap(), 42);
}
