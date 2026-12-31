//! The same stripped Native completion program runs with or without source support.
#[path = "support/async_fixture.rs"]
mod fixture;

use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc::{self, Sender},
    },
    task::{Wake, Waker},
    thread,
};

use kagari::{Completion, engine::core_engine};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::artifact::CompactArtifact;
use kagari_runtime::{
    compact::{
        CompactProviders, DriveStatus, FutureRoot, HostError, HostPackage, LinkError, NativeCtx,
        NativeFault, NativeFn, NativeLinkFault, PendingNative, SharedProgram, StringRoot,
        TaskScopeRoot, typed,
    },
    error::RuntimeErrorKind,
};

type Requests = Sender<(i32, Completion<String>, CancellationToken)>;

struct Request;

impl NativeFn for Request {
    type Args = (i32,);
    type Output = PendingNative<StringRoot>;

    fn call(cx: &mut NativeCtx<'_, '_>, (value,): (i32,)) -> Result<Self::Output, NativeFault> {
        let sender = cx.actor_data::<Requests>()?.clone();
        cx.pending::<String>(move |completion, producer| {
            assert!(sender.send((value, completion, producer)).is_ok());
        })
    }
}

fn provider_program(cancel: &CancellationToken) -> SharedProgram {
    let (contract, request) = fixture::provider();
    #[cfg(feature = "source")]
    let bytes = fixture::emit(
        include_str!("fixtures/embedding/async/compact-string-consumer.kgr"),
        cancel,
    );
    #[cfg(not(feature = "source"))]
    let bytes = read_artifact();
    let (product, source) = CompactArtifact::from_bytes(&bytes, cancel)
        .unwrap()
        .into_parts();
    assert!(source.is_none());
    assert!(matches!(
        core_engine(cancel).unwrap().link(product, cancel),
        Err(LinkError::NativeImport { declaration, source: NativeLinkFault::Missing })
            if declaration == request
    ));
    let providers = CompactProviders::core(cancel).unwrap();
    let (engine, ()) =
        HostPackage::install_with_providers(providers, &[contract], cancel, |host| {
            host.bind_native(&request, typed::<Request>())
        })
        .unwrap();
    let product = CompactArtifact::from_bytes(&bytes, cancel)
        .unwrap()
        .into_parts()
        .0;
    engine.link(product, cancel).unwrap().into_shared()
}

#[cfg(not(feature = "source"))]
fn read_artifact() -> Vec<u8> {
    let path = std::env::var_os("KAGARI_NATIVE_ASYNC_ARTIFACT").map_or_else(
        || {
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../target/fixtures/native_async.kbc")
        },
        std::path::PathBuf::from,
    );
    std::fs::read(path).expect("emit native_async.kbc with scripts/check_features.py --async-only")
}

#[derive(Default)]
struct Wakes(AtomicUsize);

impl Wake for Wakes {
    fn wake(self: Arc<Self>) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

#[test]
fn native_string_completes_source_free_and_shared_waiters_cancel_independently() {
    let cancel = CancellationToken::default();
    let program = provider_program(&cancel);
    let cold = program
        .bind::<(i32,), FutureRoot<StringRoot>>("cold")
        .unwrap();
    let receive = program
        .bind_async::<(FutureRoot<StringRoot>,), StringRoot>("receive")
        .unwrap();
    let scoped = program
        .bind_async::<(TaskScopeRoot, FutureRoot<StringRoot>), StringRoot>("scoped")
        .unwrap();
    let resumes = program.bind::<(), i32>("resumes").unwrap();
    let (send, requests): (Requests, _) = mpsc::channel();
    let mut actor = program.runtime_with_data(Default::default(), send);

    drop(actor.call_with_cancel(cold, (17,), &cancel).unwrap());
    assert!(
        requests.try_recv().is_err(),
        "dropping a cold Future starts no Native producer"
    );
    let input = actor.call_with_cancel(cold, (21,), &cancel).unwrap();
    assert!(
        requests.try_recv().is_err(),
        "creating a Future starts no Native producer"
    );
    let first = actor
        .submit_with_cancel(receive, (&input,), &cancel)
        .unwrap();
    drop(input);
    assert!(requests.try_recv().is_err(), "admission performs no drive");
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);
    let (value, complete, producer) = requests.try_recv().unwrap();
    assert_eq!(value, 21);
    assert!(
        requests.try_recv().is_err(),
        "the Native producer started once"
    );

    let scope = actor.task_scope();
    let handle = scope.handle(&mut actor).unwrap();
    let shared = actor.pending_string_waiter(&complete).unwrap();
    let peer = actor
        .submit_with_cancel(scoped, (&handle, &shared), &cancel)
        .unwrap();
    drop(shared);
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);
    first.cancel();
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);
    assert_eq!(
        first.outcome().unwrap().result().err().unwrap().kind(),
        RuntimeErrorKind::Cancelled
    );
    producer.check().expect("the peer still owns a wait");
    assert!(peer.outcome().is_none());
    assert_eq!(actor.call_with_cancel(resumes, (), &cancel).unwrap(), 0);

    // The suspended peer must pick up the new destination when it calls request again.
    let (send, follow_ups) = mpsc::channel();
    *actor.actor_data_mut::<Requests>().unwrap() = send;
    let wake = Arc::new(Wakes::default());
    actor.set_task_waker(Waker::from(wake.clone()));
    thread::spawn(move || {
        assert!(complete.complete("one reply 🦀".into()).unwrap());
        assert!(!complete.complete("second reply".into()).unwrap());
    })
    .join()
    .unwrap();
    assert_eq!(wake.0.load(Ordering::SeqCst), 1);
    assert!(
        peer.outcome().is_none(),
        "host notification does not enter the actor"
    );
    assert!(follow_ups.try_recv().is_err());
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);
    let (value, complete, _) = follow_ups.try_recv().unwrap();
    assert_eq!(value, 22);
    // The first reply now lives in the parked continuation.
    actor.collect_idle().unwrap();
    assert!(complete.complete("ack".into()).unwrap());
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    let text = peer.outcome().unwrap().result().unwrap();
    assert_eq!(actor.string(&text).unwrap(), "one reply 🦀");
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    assert_eq!(actor.call_with_cancel(resumes, (), &cancel).unwrap(), 1);
    assert_eq!(wake.0.load(Ordering::SeqCst), 1);
    assert!(requests.try_recv().is_err());
    assert!(follow_ups.try_recv().is_err());
}

#[test]
fn native_string_failure_crosses_await_and_the_actor_remains_usable() {
    let cancel = CancellationToken::default();
    let program = provider_program(&cancel);
    let cold = program
        .bind::<(i32,), FutureRoot<StringRoot>>("cold")
        .unwrap();
    let receive = program
        .bind_async::<(FutureRoot<StringRoot>,), StringRoot>("receive")
        .unwrap();
    let resumes = program.bind::<(), i32>("resumes").unwrap();
    let (send, requests): (Requests, _) = mpsc::channel();
    let mut actor = program.runtime_with_data(Default::default(), send);
    let input = actor.call_with_cancel(cold, (4,), &cancel).unwrap();
    let running = actor
        .submit_with_cancel(receive, (&input,), &cancel)
        .unwrap();
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);
    let (_, complete, _) = requests.try_recv().unwrap();
    assert!(complete.fail(HostError::new("request failed")));
    assert!(!complete.fail(HostError::new("late failure")));
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    let outcome = running.outcome().unwrap();
    let error = outcome.result().err().unwrap();
    assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure);
    assert!(error.to_string().contains("request failed"));
    let site = error.location().unwrap().source().unwrap();
    assert!(site.uri().ends_with("client.kgr"));
    let span = site.span();
    let source = include_str!("fixtures/embedding/async/compact-string-consumer.kgr");
    assert_eq!(
        &source[span.start as usize..span.end as usize],
        "input.await"
    );
    assert_eq!(actor.call_with_cancel(resumes, (), &cancel).unwrap(), 0);
}
