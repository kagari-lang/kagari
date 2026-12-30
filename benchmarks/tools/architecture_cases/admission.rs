//! Public API boundary tests. No timing or instrumentation of the Runtime.
use crate::{load, stripped};
use kagari::{
    DriveStatus, RuntimeErrorKind,
    advanced::{CancellationToken, FutureRoot, TaskScopeRoot},
};
use kagari_base::cancellation::Cancelled;
use kagari_bytecode::{
    artifact::CompactArtifact,
    word::{Opcode, Operands},
};
use std::{
    sync::{
        Arc, Barrier,
        atomic::{AtomicUsize, Ordering},
    },
    task::{Context, Poll, Wake, Waker},
    thread,
};

fn singles(count: usize) {
    let p = stripped(include_str!("capacity.kgr"));
    let mut a = p.actor();
    let ready = p.bind_async::<(i32,), i32>("ready").unwrap();
    let token = CancellationToken::default();
    let old = a.task_scope();
    let mut t = Vec::new();
    for i in 0..count.min(256) {
        let v = a.create_future(ready, (i as i32,), &token).unwrap();
        t.push(old.spawn(&mut a, &v).unwrap());
    }
    assert!(t.iter().all(|h| h.outcome().is_none()));
    let retry = a.create_future(ready, (999,), &token).unwrap();
    let refused = count > 256;
    if refused {
        let Err(err) = old.spawn(&mut a, &retry) else {
            panic!("unexpected slot")
        };
        assert_eq!(err.kind(), RuntimeErrorKind::AllocationFailure);
    }
    let m = a.task_scope();
    old.close(&mut a).unwrap();
    old.close(&mut a).unwrap();
    for task in &t {
        assert_eq!(
            task.outcome().unwrap().result().unwrap_err().kind(),
            RuntimeErrorKind::Cancelled
        );
    }
    let Err(err) = old.spawn(&mut a, &retry) else {
        panic!("unexpected reopen")
    };
    assert_eq!(err.kind(), RuntimeErrorKind::Cancelled);
    let second = m.spawn(&mut a, &retry).unwrap();
    let mut filled = Vec::new();
    for i in 1..256 {
        filled.push(a.submit(ready, (i,)).unwrap());
    }
    assert_eq!(a.drive_ready().unwrap(), DriveStatus::Idle);
    assert_eq!(second.outcome().unwrap().result().unwrap(), 999);
    for (i, h) in filled.iter().enumerate() {
        assert_eq!(h.outcome().unwrap().result().unwrap(), i as i32 + 1);
    }
    assert_eq!(a.jit_entries() > 0, cfg!(jit));
    println!("SINGLE,{count},{refused},{},256,999", t.len());
}

fn pair(occupied: usize) {
    let p = stripped(include_str!("capacity.kgr"));
    let mut a = p.actor();
    let token = CancellationToken::default();
    let filler = a.task_scope();
    let group = a.task_scope();
    let handle = group.handle(&mut a).unwrap();
    let ready = p.bind_async::<(i32,), i32>("ready").unwrap();
    let count = p.bind_async::<(FutureRoot<i32>,), i32>("counted").unwrap();
    let accept = p
        .bind::<(TaskScopeRoot, FutureRoot<i32>, FutureRoot<i32>), i32>("accept")
        .unwrap();
    let effects = p.bind::<(), i32>("effects").unwrap();
    let (left, x) = a.pending::<i32>().unwrap();
    let (right, y) = a.pending::<i32>().unwrap();
    let l = a.create_future(count, (&left,), &token).unwrap();
    let r = a.create_future(count, (&right,), &token).unwrap();
    let mut blockers = Vec::new();
    for i in 0..occupied {
        let init = a.create_future(ready, (i as i32,), &token).unwrap();
        blockers.push(filler.spawn(&mut a, &init).unwrap());
    }
    let result = a.call(accept, (&handle, &l, &r)).unwrap();
    let expected = if occupied <= 253 { 0 } else { 2 };
    assert_eq!(result, expected);
    assert_eq!(a.call(effects, ()).unwrap(), 0);
    let mut reservations = Vec::new();
    for _ in 0..256 - occupied - if result == 0 { 3 } else { 0 } {
        reservations.push(a.submit(ready, (77,)).unwrap());
    }
    let Err(err) = a.submit(ready, (88,)) else {
        panic!("capacity leak")
    };
    assert_eq!(err.kind(), RuntimeErrorKind::AllocationFailure);
    filler.close(&mut a).unwrap();
    for task in &blockers {
        assert_eq!(
            task.outcome().unwrap().result().unwrap_err().kind(),
            RuntimeErrorKind::Cancelled
        );
    }
    if result != 0 {
        assert_eq!(a.call(accept, (&handle, &l, &r)).unwrap(), 0);
    }
    assert_eq!(a.drive_ready().unwrap(), DriveStatus::Waiting);
    for task in &reservations {
        assert_eq!(task.outcome().unwrap().result().unwrap(), 77);
    }
    assert!(y.complete(3).unwrap());
    assert_eq!(a.drive_ready().unwrap(), DriveStatus::Waiting);
    assert_eq!(a.call(effects, ()).unwrap(), 3);
    assert!(x.complete(20).unwrap());
    assert_eq!(a.drive_ready().unwrap(), DriveStatus::Idle);
    assert_eq!(a.call(effects, ()).unwrap(), 23);
    assert!(!x.complete(2).unwrap() && !y.complete(22).unwrap());
    assert!(a.take_task_event().is_none());
    group.close(&mut a).unwrap();
    assert_eq!(a.jit_entries() > 0, cfg!(jit));
    println!("PAIR,{occupied},{result},{},3,23", reservations.len());
}

fn nesting(d: i32, cancel: bool) {
    let (p, bytes) = load(include_str!("capacity.kgr"));
    let mut a = p.actor();
    let f = p.bind_async::<(i32, FutureRoot<i32>), i32>("nest").unwrap();
    let eff = p.bind::<(), i32>("effects").unwrap();
    let ready = p.bind_async::<(i32,), i32>("ready").unwrap();
    let (g, s) = a.pending::<i32>().unwrap();
    let t = a.submit(f, (d, &g)).unwrap();
    let state = a.drive_ready().unwrap();
    assert_eq!(a.call(eff, ()).unwrap(), 0);
    let late;
    if d > 32 {
        assert_eq!(state, DriveStatus::Idle);
        let o = t.outcome().unwrap();
        let error = o.result().unwrap_err();
        assert_eq!(error.kind(), RuntimeErrorKind::StackOverflow);
        let at = error.location().unwrap();
        // Resolve the factory's unique resume edge from the original product.
        let cancel = CancellationToken::default();
        let (app, attachment) = CompactArtifact::from_bytes(&bytes, &cancel)
            .unwrap()
            .into_parts();
        assert!(attachment.is_none());
        let (checked, ()) = app
            .prepare_for_link::<_, Cancelled>(
                true,
                &Default::default(),
                true,
                &Default::default(),
                &cancel,
                |_| Ok(()),
            )
            .unwrap();
        let funcs = &checked.program.functions;
        let [factory]: [usize; 1] = funcs
            .iter()
            .enumerate()
            .filter_map(|(i, f)| (f.identity.declaration.name() == Some("nest")).then_some(i))
            .collect::<Vec<_>>()
            .try_into()
            .unwrap();
        let [resume]: [usize; 1] = checked.decoded[factory]
            .iter()
            .filter_map(|op| match op.operands {
                Operands::MakeFuture { target, .. } => Some(target as usize),
                _ => None,
            })
            .collect::<Vec<_>>()
            .try_into()
            .unwrap();
        let ops = &checked.decoded[resume];
        let [base, pair]: [usize; 2] = ops
            .iter()
            .filter_map(|op| (op.opcode == Opcode::Await).then_some(op.start_pc))
            .collect::<Vec<_>>()
            .try_into()
            .unwrap();
        println!(
            "MAP,{factory},{resume},{base},{pair},{},{}",
            at.body_index(),
            at.word_pc()
        );
        for op in ops.iter() {
            println!("WORD {} {:?} {:?}", op.start_pc, op.opcode, op.operands);
        }
        assert_ne!(factory, resume);
        assert_eq!(at.function(), &funcs[resume].identity);
        assert_eq!(at.body_index() as usize, resume);
        assert_eq!(at.word_pc(), pair);
        let span = at.source().unwrap().span();
        let text = &include_str!("capacity.kgr")[span.start as usize..span.end as usize];
        println!("ANCHOR,{span:?},{text}");
        assert_eq!(text, "join(nest(depth - 1, input), ready(1)).await");
        println!(
            "FAULT,{d},{},{}",
            at.function().declaration.name().unwrap(),
            at.word_pc()
        );
        // The endpoint is not yet awaited. It remains available to the Host.
        late = s.complete(13).unwrap();
        assert!(late);
        assert!(!s.complete(14).unwrap());
    } else {
        assert_eq!(state, DriveStatus::Waiting);
        assert!(t.outcome().is_none());
        if cancel {
            t.cancel();
            t.cancel();
            assert_eq!(a.drive_ready().unwrap(), DriveStatus::Idle);
            assert_eq!(
                t.outcome().unwrap().result().unwrap_err().kind(),
                RuntimeErrorKind::Cancelled
            );
            late = s.complete(13).unwrap();
            assert!(!late);
        } else {
            late = s.complete(13).unwrap();
            assert!(late);
            assert_eq!(a.drive_ready().unwrap(), DriveStatus::Idle);
            assert_eq!(t.outcome().unwrap().result().unwrap(), 13 + d);
        }
    }
    assert_eq!(a.drive_ready().unwrap(), DriveStatus::Idle);
    let value = a.call(eff, ()).unwrap();
    assert_eq!(value, if !cancel && d <= 32 { 13 } else { 0 });
    let mut new = Vec::new();
    for _ in 0..256 {
        new.push(a.submit(ready, (11,)).unwrap());
    }
    assert_eq!(a.drive_ready().unwrap(), DriveStatus::Idle);
    for task in new {
        assert_eq!(task.outcome().unwrap().result().unwrap(), 11);
    }
    assert_eq!(a.jit_entries() > 0, cfg!(jit));
    println!("DEPTH,{d},{cancel},{state:?},{late},{value},256");
}

struct Hint(AtomicUsize);

impl Wake for Hint {
    fn wake(self: Arc<Self>) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

fn race(which: &str) {
    let p = stripped(include_str!("capacity.kgr"));
    let mut a = p.actor();
    let f = p.bind_async::<(FutureRoot<i32>,), i32>("counted").unwrap();
    let eff = p.bind::<(), i32>("effects").unwrap();
    let mut committed = 0;
    let rounds = if which == "race" { 256 } else { 8 };
    for _ in 0..rounds {
        let token = CancellationToken::default();
        let (input, send) = a.pending::<i32>().unwrap();
        let count = Arc::new(Hint(AtomicUsize::new(0)));
        let w = Waker::from(count.clone());
        let mut cx = Context::from_waker(&w);
        let mut call = Box::pin(a.call_async_with_cancel(f, (&input,), &token));
        assert!(call.as_mut().poll(&mut cx).is_pending());
        assert_eq!(count.0.load(Ordering::SeqCst), 0);
        match which {
            "race" => {
                let sync = Arc::new(Barrier::new(2));
                let peer = sync.clone();
                let t = token.clone();
                let sender = thread::spawn(move || {
                    peer.wait();
                    assert!(send.complete(7).unwrap());
                    assert!(!send.complete(70).unwrap());
                });
                sync.wait();
                t.cancel();
                sender.join().unwrap();
            }
            "reply" => {
                assert!(send.complete(7).unwrap());
                token.cancel();
            }
            "cancel" => {
                token.cancel();
                assert!(send.complete(7).unwrap());
            }
            "after" => {
                assert!(send.complete(7).unwrap());
            }
            _ => panic!(),
        }
        assert_eq!(count.0.load(Ordering::SeqCst), 1);
        let Poll::Ready(o) = call.as_mut().poll(&mut cx) else {
            panic!("parked despite ready queue")
        };
        token.cancel();
        match which {
            "after" => {
                assert_eq!(o.unwrap(), 7);
                committed += 7;
            }
            _ => assert_eq!(o.unwrap_err().kind(), RuntimeErrorKind::Cancelled),
        }
        drop(call);
        assert_eq!(count.0.load(Ordering::SeqCst), 1);
        assert_eq!(a.drive_ready().unwrap(), DriveStatus::Idle);
        assert_eq!(a.call(eff, ()).unwrap(), committed);
    }
    assert_eq!(a.jit_entries() > 0, cfg!(jit));
    println!("RACE,{which},{rounds},{committed},Idle");
}

#[test]
fn fifo() {
    let p = stripped(include_str!("capacity.kgr"));
    let mut a = p.actor();
    let f = p.bind_async::<(i32,), i32>("ordered").unwrap();
    let eff = p.bind::<(), i32>("effects").unwrap();
    let owned = a.task_scope();
    let token = CancellationToken::default();
    let mut keep = vec![];
    let mut removed = vec![];
    for i in 0..256 {
        if [0, 117, 255].contains(&i) {
            keep.push(a.submit(f, (keep.len() as i32 + 1,)).unwrap());
        } else {
            let cold = a.create_future(f, (9,), &token).unwrap();
            removed.push(owned.spawn(&mut a, &cold).unwrap());
        }
    }
    owned.close(&mut a).unwrap();
    for t in removed {
        assert_eq!(
            t.outcome().unwrap().result().unwrap_err().kind(),
            RuntimeErrorKind::Cancelled
        );
    }
    assert_eq!(a.call(eff, ()).unwrap(), 0);
    assert_eq!(a.drive_ready().unwrap(), DriveStatus::Idle);
    for (j, t) in keep.iter().enumerate() {
        assert_eq!(t.outcome().unwrap().result().unwrap(), j as i32 + 1);
    }
    assert_eq!(a.call(eff, ()).unwrap(), 123);
    assert_eq!(a.jit_entries() > 0, cfg!(jit));
    println!("FIFO,253,3,123");
}

#[test]
fn registration_race() {
    let mut one = 0;
    let mut two = 0;
    for _ in 0..1024 {
        let t = CancellationToken::default();
        let other = t.clone();
        let gate = Arc::new(Barrier::new(2));
        let sent = gate.clone();
        let j = thread::spawn(move || {
            sent.wait();
            other.cancel();
            other.cancel()
        });
        let h = Arc::new(Hint(AtomicUsize::new(0)));
        gate.wait();
        let hold = t.subscribe(Waker::from(h.clone()));
        j.join().unwrap();
        assert!(t.check().is_err());
        match h.0.load(Ordering::SeqCst) {
            1 => one += 1,
            2 => two += 1,
            _ => panic!("unexpected cancellation count"),
        }
        drop(hold);
    }
    println!("REGISTER,1024,{one},{two}");
}

#[test]
fn single_255() {
    singles(255);
}

#[test]
fn single_256() {
    singles(256);
}

#[test]
fn single_257() {
    singles(257);
}

#[test]
fn pair_253() {
    pair(253);
}

#[test]
fn pair_254() {
    pair(254);
}

#[test]
fn pair_255() {
    pair(255);
}

#[test]
fn pair_256() {
    pair(256);
}

#[test]
fn depth_0() {
    nesting(0, false);
}

#[test]
fn depth_1() {
    nesting(1, false);
}

#[test]
fn depth_31() {
    nesting(31, false);
}

#[test]
fn depth_32() {
    nesting(32, false);
}

#[test]
fn depth_32_cancel() {
    nesting(32, true);
}

#[test]
fn depth_33() {
    nesting(33, false);
}

#[test]
fn ordered_race() {
    race("race");
}

#[test]
fn ordered_reply() {
    race("reply");
}

#[test]
fn ordered_cancel() {
    race("cancel");
}

#[test]
fn ordered_after() {
    race("after");
}
