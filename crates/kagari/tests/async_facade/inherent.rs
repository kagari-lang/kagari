use std::{
    pin::pin,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    task::{Context, Poll, Wake, Waker},
};

use kagari::{
    DriveStatus, Engine, Error, Program, Runtime, RuntimeErrorKind, Value,
    advanced::{BindError, CancellationToken, FutureRoot, InherentBindError, StructRoot, Ty},
};
use kagari_types::scalar::BuiltinType;

fn counter() -> kagari::Result<(Program, Runtime, StructRoot)> {
    let program = Engine::builder().build()?.compile(include_str!(
        "../fixtures/embedding/async/inherent-counter.kgr"
    ))?;
    let mut actor = program.actor();
    let Value::Struct(root) = actor.call_dynamic(&program.function("counter")?, &[])? else {
        panic!("expected a Counter receiver");
    };
    Ok((program, actor, root))
}

#[test]
fn async_members_check_receiver_kind_and_exact_future_output() -> kagari::Result<()> {
    let (program, mut actor, receiver) = counter()?;
    let add = program.bind_async_method::<(FutureRoot<i32>,), i32>("Counter", "add")?;
    let twice = program.bind_async_associated::<(i32,), i32>("Counter", "twice")?;
    assert!(matches!(
        program.bind_async_method::<(i32,), i32>("Counter", "twice"),
        Err(Error::Member(InherentBindError::ReceiverKind))
    ));
    assert!(matches!(
        program.bind_async_associated::<(FutureRoot<i32>,), i32>("Counter", "add"),
        Err(Error::Member(InherentBindError::ReceiverKind))
    ));
    assert!(matches!(
        program.bind_async_method::<(), i32>("Counter", "current"),
        Err(Error::Member(InherentBindError::Function(
            BindError::Signature
        )))
    ));
    assert!(matches!(
        program.bind_async_associated::<(i32,), bool>("Counter", "twice"),
        Err(Error::Member(InherentBindError::Function(
            BindError::Signature
        )))
    ));

    let delta = actor.create_future(twice, (1,), &CancellationToken::default())?;
    let mut cx = Context::from_waker(Waker::noop());
    let mut call = pin!(actor.call_async_method(&receiver, &add, (&delta,)));
    assert!(matches!(call.as_mut().poll(&mut cx), Poll::Ready(Ok(42))));
    Ok(())
}

#[test]
fn async_members_distinguish_owner_and_member_type_arguments() -> kagari::Result<()> {
    let engine = Engine::builder().build()?;
    let bytes = engine.export_bytes(include_str!(
        "../fixtures/embedding/async/inherent-generic.kgr"
    ))?;
    let program = engine.load_bytes(&bytes)?;
    let owner = [Ty::builtin(BuiltinType::I32)];
    let member = [Ty::builtin(BuiltinType::Bool)];
    let put = program.bind_async_method_with_types::<(FutureRoot<i32>, bool), bool>(
        "Slot",
        &owner,
        "put_after",
        &member,
    )?;
    let after = program.bind_async_associated_with_types::<(FutureRoot<bool>, i32), i32>(
        "Slot", &owner, "after", &member,
    )?;
    assert!(matches!(
        program.bind_async_method_with_types::<(FutureRoot<i32>, i32), i32>(
            "Slot",
            &owner,
            "put_after",
            &owner,
        ),
        Err(Error::Member(InherentBindError::Function(
            BindError::Missing
        )))
    ));

    let mut actor = program.actor();
    let Value::Struct(slot) = actor.call_dynamic(&program.function("slot")?, &[])? else {
        panic!("expected a Slot<i32> receiver");
    };
    let value = slot.bind_field::<i32>("value").unwrap();
    let (gate, done) = actor.pending::<bool>()?;
    let input = actor.create_future(after, (&gate, 42), &CancellationToken::default())?;
    let task = actor.submit_async_method(&slot, &put, (&input, true))?;
    drop(input);
    drop(gate);
    assert_eq!(actor.drive_ready()?, DriveStatus::Waiting);
    assert!(task.outcome().is_none());
    assert_eq!(actor.get(&slot, &value)?, 0);
    assert!(done.complete(false)?);
    assert_eq!(actor.drive_ready()?, DriveStatus::Idle);
    assert!(task.outcome().unwrap().result().unwrap());
    assert_eq!(actor.get(&slot, &value)?, 42);
    Ok(())
}

#[test]
fn method_submission_uses_the_external_token_only_for_admission() -> kagari::Result<()> {
    let (program, mut actor, receiver) = counter()?;
    let add = program.bind_async_method::<(FutureRoot<i32>,), i32>("Counter", "add")?;
    let (input, done) = actor.pending::<i32>()?;
    let cancelled = CancellationToken::default();
    cancelled.cancel();
    assert!(
        actor
            .submit_async_method_with_cancel(&receiver, &add, (&input,), &cancelled)
            .is_err_and(|error| error.kind() == RuntimeErrorKind::Cancelled)
    );
    assert_eq!(actor.drive_ready()?, DriveStatus::Idle);

    let admission = CancellationToken::default();
    let task = actor.submit_async_method_with_cancel(&receiver, &add, (&input,), &admission)?;
    assert_eq!(actor.drive_ready()?, DriveStatus::Waiting);
    admission.cancel();
    assert_eq!(actor.drive_ready()?, DriveStatus::Waiting);
    assert!(task.outcome().is_none());
    assert!(done.complete(2)?);
    assert_eq!(actor.drive_ready()?, DriveStatus::Idle);
    assert_eq!(task.outcome().unwrap().result().unwrap(), 42);
    Ok(())
}

#[derive(Default)]
struct Wakes(AtomicUsize);

impl Wake for Wakes {
    fn wake(self: Arc<Self>) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

#[test]
fn cancelling_or_dropping_a_parked_method_preserves_its_peer() -> kagari::Result<()> {
    let (program, mut actor, receiver) = counter()?;
    let add = program.bind_async_method::<(FutureRoot<i32>,), i32>("Counter", "add")?;
    let (other, finish) = actor.pending::<i32>()?;
    let peer = actor.submit_async_method(&receiver, &add, (&other,))?;
    let wakes = Arc::new(Wakes::default());
    let waker = Waker::from(wakes.clone());
    let mut cx = Context::from_waker(&waker);
    let (input, late) = actor.pending::<i32>()?;
    let cancel = CancellationToken::default();
    {
        let mut call =
            pin!(actor.call_async_method_with_cancel(&receiver, &add, (&input,), &cancel));
        assert!(call.as_mut().poll(&mut cx).is_pending());
        assert_eq!(wakes.0.load(Ordering::Relaxed), 0);
        cancel.cancel();
        assert_eq!(wakes.0.load(Ordering::Relaxed), 1);
        let Poll::Ready(Err(error)) = call.as_mut().poll(&mut cx) else {
            panic!("cancelled method must retire without waiting for its peer");
        };
        assert_eq!(error.kind(), RuntimeErrorKind::Cancelled);
        assert!(error.location().is_some());
    }
    assert!(!late.complete(10)?);

    let (input, abandoned) = actor.pending::<i32>()?;
    {
        let mut call = pin!(actor.call_async_method(&receiver, &add, (&input,)));
        assert!(call.as_mut().poll(&mut cx).is_pending());
    }
    assert_eq!(wakes.0.load(Ordering::Relaxed), 1);
    assert_eq!(actor.drive_ready()?, DriveStatus::Waiting);
    assert!(!abandoned.complete(20)?);
    assert!(peer.outcome().is_none());
    assert!(finish.complete(2)?);
    assert_eq!(actor.drive_ready()?, DriveStatus::Idle);
    assert_eq!(peer.outcome().unwrap().result().unwrap(), 42);
    Ok(())
}
