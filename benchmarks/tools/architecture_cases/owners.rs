use std::{
    panic::{AssertUnwindSafe, catch_unwind, panic_any},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    task::{Context, Wake, Waker},
};

use crate::stripped;
use kagari::{
    DriveStatus, Runtime, RuntimeErrorKind,
    advanced::{CancellationToken, FutureRoot, StringRoot, TaskScopeRoot},
};
use kagari_runtime::compact::{TaskCancellation, TaskEvent};

fn events(actor: &mut Runtime) -> usize {
    let mut n = 0;
    while let Some(event) = actor.take_task_event() {
        let TaskEvent::Failed(f) = event else {
            panic!("unexpected suppression")
        };
        println!(
            "event task={} scope={} error={:?} reason={:?}",
            f.task,
            f.scope,
            f.error().kind(),
            f.source_cancellation()
        );
        assert_eq!(f.error().kind(), RuntimeErrorKind::Cancelled);
        assert_eq!(f.source_cancellation(), Some(TaskCancellation::Explicit));
        assert_eq!(f.source_task(), f.task);
        n += 1;
    }
    n
}

fn cancellation(mode: i32) {
    let p = stripped(include_str!("self_cancel.kgr"));
    let mut actor = p.actor();
    let scope = actor.task_scope();
    let h = scope.handle(&mut actor).unwrap();
    let (gate, producer) = actor.pending::<i32>().unwrap();
    let launch = p
        .bind::<(TaskScopeRoot, FutureRoot<i32>, i32), i32>("launch")
        .unwrap();
    let effects = p.bind::<(), i32>("effects").unwrap();
    let ready = p.bind_async::<(), i32>("ready").unwrap();
    assert_eq!(actor.call(launch, (&h, &gate, mode)).unwrap(), 2);
    drop((h, gate));
    for _ in 0..3 {
        assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);
    }
    let before = events(&mut actor);
    let start = actor.call(effects, ()).unwrap();
    let mut fillers = Vec::new();
    for _ in 0..=256 {
        match actor.submit(ready, ()) {
            Ok(t) => fillers.push(t),
            Err(e) => {
                println!("capacity rejection={:?}", e.kind());
                assert_eq!(e.kind(), RuntimeErrorKind::AllocationFailure);
                break;
            }
        }
    }
    println!(
        "mode={mode} before_reply events={before} effects={start} admission_slots={}",
        fillers.len()
    );
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);
    for t in &fillers {
        assert_eq!(t.outcome().unwrap().result().unwrap(), 4);
    }
    assert_eq!(events(&mut actor), 0);
    assert!(producer.complete(31).unwrap());
    assert!(!producer.complete(999).unwrap());
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    let after = events(&mut actor);
    let end = actor.call(effects, ()).unwrap();
    println!("mode={mode} after_reply events={after} effects={end} status=Idle");
    scope.close(&mut actor).unwrap();
    assert_eq!(events(&mut actor), 0);
    let mut again = Vec::new();
    for _ in 0..256 {
        again.push(actor.submit(ready, ()).unwrap());
    }
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    assert!(
        again
            .into_iter()
            .all(|t| t.outcome().unwrap().result().unwrap() == 4)
    );
    assert_eq!(actor.jit_entries() > 0, cfg!(jit));
    println!("cancellation control jit={}", actor.jit_entries());
    assert_eq!(before + after, usize::from(mode != 0));
    if mode == 0 {
        assert_eq!((start, end), (11, 42));
    }
    if mode == 2 {
        assert_eq!((start, end), (0, 0));
    }
    if mode == 1 {
        assert_eq!(start, end);
        assert!(start == 1 || start == 11);
    }
    assert_eq!(
        (before, fillers.len()),
        if mode == 0 { (0, 254) } else { (1, 255) },
        "waiting cancellation cannot need the producer's reply"
    );
}

#[test]
fn normal_wait() {
    cancellation(0);
}

#[test]
fn self_cancel() {
    cancellation(1);
}

#[test]
fn queued_cancel() {
    cancellation(2);
}

struct ExplodingPayload;

impl Drop for ExplodingPayload {
    fn drop(&mut self) {
        panic!("secondary drop failure");
    }
}

struct Hint(usize, Arc<AtomicUsize>);

impl Wake for Hint {
    fn wake(self: Arc<Self>) {
        self.1.fetch_add(1, Ordering::SeqCst);
        match self.0 {
            1 => panic!("ordinary hint failure"),
            2 => panic_any(ExplodingPayload),
            _ => {}
        }
    }
}

impl Drop for Hint {
    fn drop(&mut self) {
        if self.0 == 3 {
            panic!("hint drop failure");
        }
    }
}

fn notify(mode: usize) {
    let p = stripped(include_str!("wake.kgr"));
    let mut actor = p.actor();
    let wait = p
        .bind_async::<(FutureRoot<StringRoot>, i32), i32>("wait_text")
        .unwrap();
    let effects = p.bind::<(), i32>("effects").unwrap();
    let (first, publi) = actor.pending::<String>().unwrap();
    let second = actor.pending_string_waiter(&publi).unwrap();
    let a = actor.submit(wait, (&first, 1)).unwrap();
    let b = actor.submit(wait, (&second, 10)).unwrap();
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);
    let hits = Arc::new(AtomicUsize::new(0));
    actor.set_task_waker(Waker::from(Arc::new(Hint(mode, hits.clone()))));
    let sent = catch_unwind(AssertUnwindSafe(|| publi.complete("done".into()).unwrap()));
    assert!(!publi.complete("duplicate".into()).unwrap());
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    assert!(a.outcome().is_none() && b.outcome().is_none());
    let state = actor.drive_ready().unwrap();
    let state2 = actor.drive_ready().unwrap();
    let sum = actor.call(effects, ()).unwrap();
    let ready = [a.outcome().is_some(), b.outcome().is_some()];
    println!(
        "wake mode={mode} escaped={} hint_hits=1 states={state:?}/{state2:?} finished={ready:?} effects={sum}",
        sent.is_err()
    );
    for (t, expected) in [(&a, 1), (&b, 10)] {
        if let Some(o) = t.outcome() {
            assert_eq!(o.result().unwrap(), expected);
        } else {
            t.cancel();
        }
    }
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    let late = actor.pending_string_waiter(&publi).unwrap();
    let c = actor.submit(wait, (&late, 100)).unwrap();
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    assert_eq!(c.outcome().unwrap().result().unwrap(), 100);
    assert_eq!(actor.call(effects, ()).unwrap(), sum + 100);
    assert_eq!(actor.jit_entries() > 0, cfg!(jit));
    println!("late=100 cleanup=Idle jit={}", actor.jit_entries());
    assert_eq!(
        (sent.ok(), state2, ready, sum),
        (Some(true), DriveStatus::Idle, [true, true], 11)
    );
}

#[test]
fn wake_normal() {
    notify(0);
}

#[test]
fn wake_panicking() {
    notify(1);
}

#[test]
fn wake_panicking_payload_drop() {
    notify(2);
}

fn abandon(mode: usize) {
    let p = stripped(include_str!("wake.kgr"));
    let mut actor = p.actor();
    let wait = p
        .bind_async::<(FutureRoot<i32>,), i32>("wait_number")
        .unwrap();
    let effects = p.bind::<(), i32>("effects").unwrap();
    let (pending, producer) = actor.pending::<i32>().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let waker = Waker::from(Arc::new(Hint(mode, hits.clone())));
    let mut call = Box::pin(actor.call_async(wait, (&pending,)));
    assert!(
        call.as_mut()
            .poll(&mut Context::from_waker(&waker))
            .is_pending()
    );
    drop(waker);
    let dropped = catch_unwind(AssertUnwindSafe(|| drop(call)));
    let state = actor.drive_ready().unwrap();
    assert_eq!(actor.call(effects, ()).unwrap(), 0);
    assert_eq!(actor.jit_entries() > 0, cfg!(jit));
    let late = producer.complete(37).unwrap();
    let state2 = actor.drive_ready().unwrap();
    let sum = actor.call(effects, ()).unwrap();
    println!(
        "abandon mode={mode} escaped={} wake_hits={} before_reply={state:?} accepted={late} final={state2:?} effects={sum}",
        dropped.is_err(),
        hits.load(Ordering::SeqCst)
    );
    assert_eq!(
        (state, late, state2, sum),
        (DriveStatus::Idle, false, DriveStatus::Idle, 0)
    );
}

#[test]
fn abandoned_owned_call() {
    abandon(0);
}

#[test]
fn abandoned_call_panicking_hint_drop() {
    abandon(3);
}

// Probe distinct owners of the same one-shot host hint. Use the existing
// Future inputs and avoid exposing a Rust VM borrow across drives.
fn terminal_drop(mode: usize) {
    let p = stripped(include_str!("wake.kgr"));
    let mut a = p.actor();
    let f = p
        .bind_async::<(FutureRoot<StringRoot>, i32), i32>("wait_text")
        .unwrap();
    let effects = p.bind::<(), i32>("effects").unwrap();
    let (left, endpoint) = a.pending::<String>().unwrap();
    let right = a.pending_string_waiter(&endpoint).unwrap();
    let x = a.submit(f, (&left, 1)).unwrap();
    let y = a.submit(f, (&right, 10)).unwrap();
    assert_eq!(a.drive_ready().unwrap(), DriveStatus::Waiting);
    let hits = Arc::new(AtomicUsize::new(0));
    a.set_task_waker(Waker::from(Arc::new(Hint(mode, hits.clone()))));
    let closed = catch_unwind(AssertUnwindSafe(|| drop(endpoint)));
    assert!(x.outcome().is_none() && y.outcome().is_none());
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    let state = a.drive_ready().unwrap();
    let again = a.drive_ready().unwrap();
    let before = [x.outcome().is_some(), y.outcome().is_some()];
    let mut n = 0;
    for task in [&x, &y] {
        if let Some(result) = task.outcome() {
            assert_eq!(
                result.result().unwrap_err().kind(),
                RuntimeErrorKind::Cancelled
            );
            n += 1;
        } else {
            task.cancel();
        }
    }
    assert_eq!(a.drive_ready().unwrap(), DriveStatus::Idle);
    for task in [&x, &y] {
        assert_eq!(
            task.outcome().unwrap().result().unwrap_err().kind(),
            RuntimeErrorKind::Cancelled
        );
    }
    assert_eq!(a.call(effects, ()).unwrap(), 0);
    assert_eq!(a.jit_entries() > 0, cfg!(jit));
    println!(
        "producer-drop mode={mode} escaped={} before={before:?} n={n} states={state:?}/{again:?} final=Idle effect=0 jit={}",
        closed.is_err(),
        a.jit_entries()
    );
    assert_eq!(
        (closed.is_ok(), state, again, n),
        (true, DriveStatus::Idle, DriveStatus::Idle, 2)
    );
}

#[test]
fn extra_close_ok() {
    terminal_drop(0);
}

#[test]
fn extra_close_simple_panic() {
    terminal_drop(1);
}

#[test]
fn extra_close_secondary_panic() {
    terminal_drop(2);
}

fn borrowed(mode: usize) {
    let p = stripped(include_str!("wake.kgr"));
    let mut a = p.actor();
    let f = p
        .bind_async::<(FutureRoot<i32>,), i32>("wait_number")
        .unwrap();
    let effects = p.bind::<(), i32>("effects").unwrap();
    let (input, producer) = a.pending::<i32>().unwrap();
    let t = a.submit(f, (&input,)).unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let w = Waker::from(Arc::new(Hint(mode, hits.clone())));
    let mut drive = Box::pin(a.drive_async());
    assert!(
        drive
            .as_mut()
            .poll(&mut Context::from_waker(&w))
            .is_pending()
    );
    drop(w);
    let dropped = catch_unwind(AssertUnwindSafe(|| drop(drive)));
    assert_eq!(dropped.is_err(), mode == 3);
    assert_eq!(a.drive_ready().unwrap(), DriveStatus::Waiting);
    assert!(t.outcome().is_none());
    assert_eq!(a.call(effects, ()).unwrap(), 0);
    assert!(producer.complete(37).unwrap());
    assert!(!producer.complete(99).unwrap());
    assert_eq!(a.drive_ready().unwrap(), DriveStatus::Idle);
    assert_eq!(t.outcome().unwrap().result().unwrap(), 37);
    assert_eq!(a.call(effects, ()).unwrap(), 37);
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    assert_eq!(a.jit_entries() > 0, cfg!(jit));
    println!(
        "borrowed mode={mode} escaped={} wake_hits=0 after_drop=Waiting commit=37 jit={}",
        dropped.is_err(),
        a.jit_entries()
    );
}

#[test]
fn extra_borrowed_ok() {
    borrowed(0);
}

#[test]
fn extra_borrowed_disarm_panics() {
    borrowed(3);
}

fn forwarding(mode: usize, external: bool) {
    let p = stripped(include_str!("wake.kgr"));
    let mut a = p.actor();
    let f = p
        .bind_async::<(FutureRoot<i32>,), i32>("wait_number")
        .unwrap();
    let effects = p.bind::<(), i32>("effects").unwrap();
    let (input, producer) = a.pending::<i32>().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let w = Waker::from(Arc::new(Hint(mode, hits.clone())));
    let token = CancellationToken::default();
    let mut call = Box::pin(a.call_async_with_cancel(f, (&input,), &token));
    assert!(
        call.as_mut()
            .poll(&mut Context::from_waker(&w))
            .is_pending()
    );
    if external {
        token.cancel();
    }
    drop(w);
    let dropped = catch_unwind(AssertUnwindSafe(|| drop(call)));
    let state = a.drive_ready().unwrap();
    assert_eq!(a.call(effects, ()).unwrap(), 0);
    let late = producer.complete(37).unwrap();
    assert!(!producer.complete(38).unwrap());
    let state2 = a.drive_ready().unwrap();
    let sum = a.call(effects, ()).unwrap();
    assert_eq!(a.jit_entries() > 0, cfg!(jit));
    println!(
        "forward mode={mode} external={external} escaped={} wake_hits={} after_drop={state:?} accepted={late} final={state2:?} sum={sum} jit={}",
        dropped.is_err(),
        hits.load(Ordering::SeqCst),
        a.jit_entries()
    );
    assert_eq!(
        (state, late, state2, sum),
        (DriveStatus::Idle, false, DriveStatus::Idle, 0)
    );
}

#[test]
fn extra_forward_normal() {
    forwarding(0, false);
}

#[test]
fn extra_forward_disarm_panics() {
    forwarding(3, false);
}

#[test]
fn extra_forward_cancel_before_drop() {
    forwarding(0, true);
}

fn replace_hint(mode: usize) {
    let p = stripped(include_str!("wake.kgr"));
    let mut a = p.actor();
    let f = p
        .bind_async::<(FutureRoot<i32>,), i32>("wait_number")
        .unwrap();
    let effects = p.bind::<(), i32>("effects").unwrap();
    let (peer_input, peer_producer) = a.pending::<i32>().unwrap();
    let peer = a.submit(f, (&peer_input,)).unwrap();
    assert_eq!(a.drive_ready().unwrap(), DriveStatus::Waiting);
    assert!(peer.outcome().is_none());
    let (input, producer) = a.pending::<i32>().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    a.set_task_waker(Waker::from(Arc::new(Hint(mode, hits.clone()))));
    println!("replacing mode={mode} old_hint_armed_after_waiting=true");
    let w = Waker::from(Arc::new(Hint(0, hits.clone())));
    let poll = catch_unwind(AssertUnwindSafe(|| {
        let mut call = Box::pin(a.call_async(f, (&input,)));
        assert!(
            call.as_mut()
                .poll(&mut Context::from_waker(&w))
                .is_pending()
        );
        drop(call);
    }));
    let state = a.drive_ready().unwrap();
    let late = producer.complete(37).unwrap();
    let state2 = a.drive_ready().unwrap();
    let sum = a.call(effects, ()).unwrap();
    assert!(peer.outcome().is_none());
    assert!(peer_producer.complete(9).unwrap());
    let state3 = a.drive_ready().unwrap();
    assert_eq!(peer.outcome().unwrap().result().unwrap(), 9);
    let finalsum = a.call(effects, ()).unwrap();
    assert_eq!(a.jit_entries() > 0, cfg!(jit));
    println!(
        "replacement mode={mode} escaped={} wake_hits={} after_drop={state:?} accepted={late} next={state2:?} sum={sum} peer=9 final={state3:?} effects={finalsum} jit={}",
        poll.is_err(),
        hits.load(Ordering::SeqCst),
        a.jit_entries()
    );
    assert_eq!(poll.is_err(), mode == 3);
    assert_eq!(
        (state, late, state2, sum),
        (DriveStatus::Waiting, false, DriveStatus::Waiting, 0)
    );
    assert_eq!((state3, finalsum), (DriveStatus::Idle, 9));
    assert_eq!(hits.load(Ordering::SeqCst), 0);
}

#[test]
fn extra_poll_displaces_old_hint() {
    replace_hint(3);
}

#[test]
fn extra_poll_displaces_normal_hint() {
    replace_hint(0);
}
