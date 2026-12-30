//! Which cancellation owns the remaining parked tasks after a Host unwind?
use std::{
    panic::{AssertUnwindSafe, catch_unwind, panic_any},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    task::{Context, Poll, Wake, Waker},
    thread,
};

use crate::stripped;
use kagari::{
    DriveStatus, RuntimeErrorKind,
    advanced::{CancellationToken, FutureRoot, StringRoot},
};

struct Bomb;

struct Opaque;

impl Drop for Bomb {
    fn drop(&mut self) {
        panic_any(Opaque);
    }
}

struct Hint(u8, Arc<AtomicUsize>);

impl Wake for Hint {
    fn wake(self: Arc<Self>) {
        self.1.fetch_add(1, Ordering::SeqCst);
        match self.0 {
            1 => panic!("single unwind"),
            2 => panic_any(Bomb),
            _ => {}
        }
    }
}

impl Drop for Hint {
    fn drop(&mut self) {
        if self.0 == 3 {
            panic!("last hint destructor");
        }
    }
}

fn hint(mode: u8, c: &Arc<AtomicUsize>) -> Waker {
    Waker::from(Arc::new(Hint(mode, c.clone())))
}

fn scoped(n: usize, mode: u8, route: &str) {
    let program = stripped(include_str!("wake.kgr"));
    let mut actor = program.actor();
    let f = program
        .bind_async::<(FutureRoot<i32>,), i32>("wait_number")
        .unwrap();
    let effects = program.bind::<(), i32>("effects").unwrap();
    let scope = actor.task_scope();
    let token = CancellationToken::default();
    let mut tasks = vec![];
    let mut producers = vec![];
    for _ in 0..n {
        let (input, send) = actor.pending::<i32>().unwrap();
        let cold = actor.create_future(f, (&input,), &token).unwrap();
        tasks.push(scope.spawn(&mut actor, &cold).unwrap());
        producers.push(send);
    }
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);
    assert!(tasks.iter().all(|t| t.outcome().is_none()));
    let count = Arc::new(AtomicUsize::new(0));
    actor.set_task_waker(hint(mode, &count));
    let remote = route == "drop";
    let (trigger, immediate) = if remote {
        let j = thread::spawn(move || catch_unwind(AssertUnwindSafe(|| drop(scope))));
        (j.join().unwrap(), 0)
    } else {
        let result = catch_unwind(AssertUnwindSafe(|| scope.close(&mut actor).unwrap()));
        let done = tasks.iter().filter(|t| t.outcome().is_some()).count();
        if route == "retry" {
            scope.close(&mut actor).unwrap();
        }
        drop(scope);
        (result, done)
    };
    if let Err(payload) = &trigger {
        assert!(payload.is::<Opaque>());
    }
    let fired = count.load(Ordering::SeqCst);
    assert_eq!(fired, 1);
    if remote {
        assert!(tasks.iter().all(|t| t.outcome().is_none()));
    }
    let a = actor.drive_ready().unwrap();
    let b = actor.drive_ready().unwrap();
    let mut before = 0;
    for task in &tasks {
        if let Some(o) = task.outcome() {
            before += 1;
            assert_eq!(o.result().unwrap_err().kind(), RuntimeErrorKind::Cancelled);
        }
    }
    assert_eq!(actor.call(effects, ()).unwrap(), 0);
    let mut replies = 0;
    for s in &producers {
        replies += usize::from(s.complete(1).unwrap());
        assert!(!s.complete(9).unwrap());
    }
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    let mut cancelled = 0;
    let mut success = 0;
    for task in &tasks {
        task.cancel();
        let outcome = task.outcome().unwrap();
        match outcome.result() {
            Ok(value) => {
                assert_eq!(value, 1);
                success += 1;
            }
            Err(err) => {
                assert_eq!(err.kind(), RuntimeErrorKind::Cancelled);
                cancelled += 1;
            }
        }
    }
    let sum = actor.call(effects, ()).unwrap();
    assert_eq!(sum as usize, success);
    let (new, signal) = actor.pending::<i32>().unwrap();
    let again = actor.submit(f, (&new,)).unwrap();
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);
    assert!(signal.complete(1000).unwrap());
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    assert_eq!(again.outcome().unwrap().result().unwrap(), 1000);
    assert_eq!(actor.call(effects, ()).unwrap(), sum + 1000);
    assert_eq!(actor.jit_entries() > 0, cfg!(jit));
    println!(
        "SCOPE,{route},{n},{mode},{},{immediate},{a:?},{b:?},{before},{replies},{cancelled},{success},{sum},1000",
        usize::from(trigger.is_err())
    );
    if route == "retry" {
        assert_eq!(
            (a, b, before, replies, cancelled, success),
            (DriveStatus::Idle, DriveStatus::Idle, n, 0, n, 0)
        );
    } else {
        assert_eq!(
            (a, b, before, replies, cancelled, success),
            (DriveStatus::Idle, DriveStatus::Idle, n, 0, n, 0)
        );
        assert!(trigger.is_ok());
        if !remote {
            assert_eq!(immediate, n);
        }
    }
}

fn fanout(mode: u8, drop_producer: bool) {
    let p = stripped(include_str!("wake.kgr"));
    let mut actor = p.actor();
    let f = p
        .bind_async::<(FutureRoot<StringRoot>, i32), i32>("wait_text")
        .unwrap();
    let effects = p.bind::<(), i32>("effects").unwrap();
    let (first, send) = actor.pending::<String>().unwrap();
    let mut tasks = vec![actor.submit(f, (&first, 1)).unwrap()];
    for _ in 1..64 {
        let next = actor.pending_string_waiter(&send).unwrap();
        tasks.push(actor.submit(f, (&next, 1)).unwrap());
    }
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);
    let count = Arc::new(AtomicUsize::new(0));
    actor.set_task_waker(hint(mode, &count));
    let event = if drop_producer {
        catch_unwind(AssertUnwindSafe(|| drop(send)))
    } else {
        let r = catch_unwind(AssertUnwindSafe(|| {
            assert!(send.complete("first".to_owned()).unwrap())
        }));
        assert!(!send.complete("late".to_owned()).unwrap());
        r
    };
    if let Err(payload) = &event {
        assert!(payload.is::<Opaque>());
    }
    assert_eq!(count.load(Ordering::SeqCst), 1);
    assert!(tasks.iter().all(|t| t.outcome().is_none()));
    let a = actor.drive_ready().unwrap();
    let b = actor.drive_ready().unwrap();
    let done = tasks.iter().filter(|t| t.outcome().is_some()).count();
    let sum = actor.call(effects, ()).unwrap();
    assert_eq!(sum as usize, if drop_producer { 0 } else { done });
    for task in &tasks {
        if let Some(o) = task.outcome() {
            if drop_producer {
                assert_eq!(o.result().unwrap_err().kind(), RuntimeErrorKind::Cancelled);
            } else {
                assert_eq!(o.result().unwrap(), 1);
            }
        } else {
            task.cancel();
        }
    }
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    assert_eq!(actor.call(effects, ()).unwrap(), sum);
    let cancelled = tasks
        .iter()
        .filter(|t| t.outcome().unwrap().result().is_err())
        .count();
    assert_eq!(cancelled, if drop_producer { 64 } else { 64 - done });
    assert_eq!(actor.jit_entries() > 0, cfg!(jit));
    println!(
        "FAN,{mode},{drop_producer},{},{a:?},{b:?},{done},{sum},{cancelled}",
        usize::from(event.is_err())
    );
    assert_eq!((a, b, done), (DriveStatus::Idle, DriveStatus::Idle, 64));
    assert!(event.is_ok());
}

fn external(order: &str) {
    let p = stripped(include_str!("wake.kgr"));
    let mut actor = p.actor();
    let f = p
        .bind_async::<(FutureRoot<i32>,), i32>("wait_number")
        .unwrap();
    let effects = p.bind::<(), i32>("effects").unwrap();
    let (input, send) = actor.pending::<i32>().unwrap();
    let token = CancellationToken::default();
    let extra = Arc::new(AtomicUsize::new(0));
    let host = Arc::new(AtomicUsize::new(0));
    let mut hold = Vec::new();
    if order == "first" {
        hold.push(token.subscribe(hint(1, &extra)));
    }
    if order == "dead" {
        drop(token.subscribe(hint(1, &extra)));
    }
    if order == "normal" {
        hold.push(token.subscribe(hint(0, &extra)));
    }
    let mut call = Box::pin(actor.call_async_with_cancel(f, (&input,), &token));
    let w = hint(0, &host);
    let mut cx = Context::from_waker(&w);
    assert!(call.as_mut().poll(&mut cx).is_pending());
    if order == "last" {
        hold.push(token.subscribe(hint(1, &extra)));
    }
    let x = catch_unwind(AssertUnwindSafe(|| token.cancel()));
    assert!(token.check().is_err());
    token.cancel();
    let calls = host.load(Ordering::SeqCst);
    let delivered = extra.load(Ordering::SeqCst);
    assert_eq!(delivered, usize::from(order != "dead"));
    let a = call.as_mut().poll(&mut cx);
    let pending = a.is_pending();
    let accepted = send.complete(37).unwrap();
    assert!(!send.complete(38).unwrap());
    let b = if pending {
        call.as_mut().poll(&mut cx)
    } else {
        a
    };
    let terminal = match b {
        Poll::Ready(Err(e)) => {
            assert_eq!(e.kind(), RuntimeErrorKind::Cancelled);
            "cancelled"
        }
        Poll::Ready(Ok(v)) => {
            assert_eq!(v, 37);
            "success"
        }
        Poll::Pending => "pending",
    };
    drop(call);
    drop(hold);
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    let sum = actor.call(effects, ()).unwrap();
    assert_eq!(actor.jit_entries() > 0, cfg!(jit));
    println!(
        "FORWARD,{order},{},{calls},{delivered},{pending},{accepted},{terminal},{sum}",
        usize::from(x.is_err())
    );
    assert_eq!(
        (calls, pending, accepted, terminal, sum),
        (1, false, false, "cancelled", 0)
    );
}

fn destructor(mode: u8) {
    let p = stripped(include_str!("wake.kgr"));
    let mut actor = p.actor();
    let f = p
        .bind_async::<(FutureRoot<i32>,), i32>("wait_number")
        .unwrap();
    let mut tasks = vec![];
    let mut signals = vec![];
    for _ in 0..8 {
        let (input, send) = actor.pending::<i32>().unwrap();
        tasks.push(actor.submit(f, (&input,)).unwrap());
        signals.push(send);
    }
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);
    let counter = Arc::new(AtomicUsize::new(0));
    actor.set_task_waker(hint(mode, &counter));
    let ended = catch_unwind(AssertUnwindSafe(|| drop(actor)));
    assert_eq!(counter.load(Ordering::SeqCst), 0);
    let done = tasks.iter().filter(|t| t.outcome().is_some()).count();
    let mut late = 0;
    for s in signals {
        late += usize::from(s.complete(13).unwrap());
    }
    let cancelled = tasks
        .iter()
        .filter(|t| {
            t.outcome().is_some_and(|o| {
                o.result()
                    .is_err_and(|e| e.kind() == RuntimeErrorKind::Cancelled)
            })
        })
        .count();
    println!(
        "CLOSE,{mode},{},{done},{cancelled},{late}",
        usize::from(ended.is_err())
    );
    assert_eq!((done, cancelled, late), (8, 8, 0));
}

#[test]
fn scope_drop_2_0() {
    scoped(2, 0, "drop");
}

#[test]
fn scope_drop_2_2() {
    scoped(2, 2, "drop");
}

#[test]
fn scope_drop_8_0() {
    scoped(8, 0, "drop");
}

#[test]
fn scope_drop_8_1() {
    scoped(8, 1, "drop");
}

#[test]
fn scope_drop_8_2() {
    scoped(8, 2, "drop");
}

#[test]
fn scope_drop_256_0() {
    scoped(256, 0, "drop");
}

#[test]
fn scope_drop_256_2() {
    scoped(256, 2, "drop");
}

#[test]
fn scope_close_2_0() {
    scoped(2, 0, "close");
}

#[test]
fn scope_close_2_2() {
    scoped(2, 2, "close");
}

#[test]
fn scope_close_8_0() {
    scoped(8, 0, "close");
}

#[test]
fn scope_close_8_1() {
    scoped(8, 1, "close");
}

#[test]
fn scope_close_8_2() {
    scoped(8, 2, "close");
}

#[test]
fn scope_close_256_0() {
    scoped(256, 0, "close");
}

#[test]
fn scope_close_256_2() {
    scoped(256, 2, "close");
}

#[test]
fn scope_retry_8_0() {
    scoped(8, 0, "retry");
}

#[test]
fn scope_retry_8_2() {
    scoped(8, 2, "retry");
}

#[test]
fn fan_complete_0() {
    fanout(0, false);
}

#[test]
fn fan_complete_1() {
    fanout(1, false);
}

#[test]
fn fan_complete_2() {
    fanout(2, false);
}

#[test]
fn fan_drop_0() {
    fanout(0, true);
}

#[test]
fn fan_drop_1() {
    fanout(1, true);
}

#[test]
fn fan_drop_2() {
    fanout(2, true);
}

#[test]
fn forward_first() {
    external("first");
}

#[test]
fn forward_last() {
    external("last");
}

#[test]
fn forward_dead() {
    external("dead");
}

#[test]
fn forward_normal() {
    external("normal");
}

#[test]
fn destructor_0() {
    destructor(0);
}

#[test]
fn destructor_3() {
    destructor(3);
}
