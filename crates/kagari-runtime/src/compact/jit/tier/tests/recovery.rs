//! Projection-only graphs: no synthetic body or machine entry is executed.
use super::*;
use kagari_exec::jit::{
    Allocation, AllocationLayout, ClosureDispatch, ClosureInputs, Constructor, ConstructorKind,
};

fn direct(target: usize) -> DirectCall {
    DirectCall {
        slot: Some(FunctionRef::new(target)),
        scalar_receiver: false,
        captures: None,
        pc: 0,
        target,
        result: JitSlot::Empty,
        args: CallArgs::default(),
    }
}

pub(super) fn ordinary(target: usize) -> JitInstruction {
    JitInstruction::Direct(Box::new(direct(target)))
}

pub(super) fn dispatch(target: usize) -> JitInstruction {
    JitInstruction::Dispatch(Box::new(ClosureDispatch {
        call: CallSite {
            pc: 0,
            self_tail: false,
            target: CallTarget::Closure(0),
            args: CallArgs::default(),
            result: JitSlot::Empty,
        },
        signature: None,
        arms: Box::new([DirectCall {
            slot: None,
            captures: Some(ClosureInputs {
                receiver: 0,
                refs: 0,
                scalars: 0,
                dispatch_tag: 1,
            }),
            ..direct(target)
        }]),
    }))
}

fn construct(target: usize, allocated: bool) -> JitInstruction {
    let site = Constructor {
        pc: 0,
        dst: 0,
        kind: ConstructorKind::Closure(FunctionRef::new(target)),
        requires_host_check: false,
        args: Default::default(),
    };
    if allocated {
        JitInstruction::Allocate(Box::new(Allocation {
            site,
            layout: AllocationLayout {
                request: 0x300,
                header: 9,
                bitmap: None,
            },
        }))
    } else {
        JitInstruction::Construct(site)
    }
}

fn body(ops: impl IntoIterator<Item = JitInstruction>) -> JitBody {
    let mut body = empty();
    body.blocks[0].instructions.extend(ops);
    body
}

pub(super) fn hot_loop(target: usize) -> JitBody {
    let mut body = caller_loop();
    body.blocks[0].instructions[0] = ordinary(target);
    body
}

fn large(slots: usize) -> JitBody {
    let mut body = empty();
    body.slots.resize(slots, ValueType::I32);
    body
}

fn recovery(bodies: Vec<JitBody>) -> JitSnapshot {
    let cancel = CancellationToken::default();
    let n = bodies.len();
    let mut entries: Vec<_> = (0..n).map(|_| None).collect();
    // SAFETY: metadata-only general entry; never executed by these selection tests.
    let image = unsafe {
        entries[0] = Some(JitEntry::general_only(unit, 16384, 4));
        JitImage::new(entries, Arc::new(Code))
    };
    let changes = Changes::prepare(
        n,
        ChangedFacts::default(),
        bodies.into_iter().map(Some).collect(),
        (1, &[], &bindings(n)),
        Some((image, n)),
        &cancel,
    )
    .unwrap();
    let (snapshot, _) = changes.apply(JitSnapshot::default(), &cancel).unwrap();
    assert!(snapshot.general(snapshot.body(0).unwrap()).is_some());
    assert!(snapshot.current(0).is_none());
    snapshot
}

fn select(snapshot: &JitSnapshot) -> selection::Selection {
    let counts = || {
        snapshot
            .inputs
            .iter()
            .skip(1)
            .flatten()
            .map(|body| {
                (
                    body.sample.count.load(Ordering::Relaxed),
                    body.hot
                        .as_ref()
                        .map(|hot| hot.count.load(Ordering::Relaxed)),
                )
            })
            .collect::<Vec<_>>()
    };
    let before = counts();
    let job = selection::Selection::new(snapshot, snapshot.body(0).unwrap(), None)
        .unwrap()
        .unwrap();
    assert_eq!(counts(), before);
    job
}

fn target(job: &selection::Selection, local: usize, op: usize) -> Option<u32> {
    let closure = |site: &Constructor| {
        let ConstructorKind::Closure(target) = site.kind else {
            unreachable!()
        };
        target.index()
    };
    let index = match &job.bodies[local].as_ref().unwrap().blocks[0].instructions[op] {
        JitInstruction::Direct(site) => site.target,
        JitInstruction::Dispatch(group) => group.arms[0].target,
        JitInstruction::Construct(site) => closure(site),
        JitInstruction::Allocate(plan) => closure(&plan.site),
        _ => panic!("unexpected edge"),
    };
    if job.bodies[index].is_none() {
        assert_eq!(job.origins[index], u32::MAX);
        return None;
    }
    Some(job.origins[index])
}

fn check_callback(edge: JitInstruction) {
    // Deliberately use different wire and dense orders.
    let snapshot = recovery(vec![
        body([edge]),
        empty(),
        hot_loop(1),
        body([ordinary(2)]),
    ]);
    assert!(snapshot.body(2).unwrap().hot.is_some());
    let job = select(&snapshot);
    assert_eq!(&*job.origins, &[0, 3, 2, 1]);
    assert!(job.omitted.is_empty());
    for (i, expected) in [3, 2, 1].into_iter().enumerate() {
        assert_eq!(target(&job, i, 0), Some(expected));
    }
}

#[test]
fn recovery_keeps_ordinary_loops_below_predicted_closures() {
    check_callback(dispatch(3));
}

#[test]
fn construction_only_context_keeps_transitive_ordinary_loops() {
    for allocated in [false, true] {
        check_callback(construct(3, allocated));
    }
}

#[test]
fn demanded_calls_precede_constructor_only_context() {
    let size = RECOVERY_WORK / 2;
    let snapshot = recovery(vec![
        body([construct(1, false), ordinary(2)]),
        large(size),
        body([ordinary(3)]),
        large(size),
    ]);
    let job = select(&snapshot);
    assert_eq!(&*job.origins, &[0, 2, 3, u32::MAX]);
    assert_eq!(target(&job, 0, 0), None);
    assert_eq!(target(&job, 0, 1), Some(2));
    assert_eq!(target(&job, 1, 0), Some(3));
    assert!(job.omitted.is_empty());
}

#[test]
fn construction_cannot_hide_a_later_demanded_target() {
    for reversed in [false, true] {
        for fits in [false, true] {
            let mut ops = [construct(1, false), ordinary(2)];
            if reversed {
                ops.reverse();
            }
            let closure = if fits { empty() } else { large(RECOVERY_WORK) };
            let snapshot = recovery(vec![body(ops), closure, body([dispatch(1), dispatch(1)])]);
            let job = select(&snapshot);
            assert_eq!(target(&job, 0, usize::from(reversed)), fits.then_some(1));
            assert_eq!(target(&job, 1, 0), fits.then_some(1));
            assert_eq!(target(&job, 1, 1), fits.then_some(1));
            if fits {
                assert_eq!(&*job.origins, &[0, 2, 1]);
                assert!(job.omitted.is_empty());
            } else {
                assert_eq!(
                    job.omitted,
                    [Dependency::Definition(snapshot.body(1).unwrap().id)]
                );
            }
        }
    }
}

#[test]
fn recovery_keeps_predicted_retained_loops_independent() {
    for edge in [dispatch(1), construct(1, false)] {
        let bodies = vec![body([edge]), hot_loop(2), empty()];
        let (queue, _) = Queue::channel(1);
        let tier = JitCache::new(queue, bodies.iter().cloned().map(Some).collect());
        let cold = tier.state.read();
        let root = cold.body(0).unwrap();
        assert!(!root.sample.compiled.load(Ordering::Relaxed));
        assert_eq!(&*select(&cold).origins, &[0, 1, 2]);
        // Model a reclaimed Tiered row: the projection remembers compilation
        // even though neither machine implementation remains in the snapshot.
        root.sample.compiled.store(true, Ordering::Relaxed);
        assert!(cold.general(root).is_none());
        let eager = recovery(bodies);
        for snapshot in [&*cold, &eager] {
            assert!(snapshot.body(1).unwrap().hot.is_some());
            let job = select(snapshot);
            assert_eq!(&*job.origins, &[0, u32::MAX]);
            assert_eq!(target(&job, 0, 0), None);
            assert!(job.omitted.is_empty());
        }
    }
    // The dispatch arm is visited before the ordinary edge from body 2.
    let snapshot = recovery(vec![
        body([dispatch(1), ordinary(2)]),
        hot_loop(3),
        body([ordinary(1)]),
        empty(),
    ]);
    let job = select(&snapshot);
    assert_eq!(&*job.origins, &[0, 2, 1, 3]);
    assert_eq!(target(&job, 1, 0), Some(1));
    assert_eq!(target(&job, 2, 0), Some(3));
    assert!(job.omitted.is_empty());
}

#[test]
fn weak_descendants_do_not_create_retry_dependencies() {
    for demanded in [false, true] {
        let mut root = body([construct(1, true)]);
        if demanded {
            root.blocks[0].instructions.push(ordinary(3));
        }
        let snapshot = recovery(vec![
            root,
            body([ordinary(2)]),
            large(RECOVERY_WORK),
            body([ordinary(2)]),
        ]);
        let job = select(&snapshot);
        let callback = job.origins.iter().position(|&i| i == 1).unwrap();
        assert_eq!(target(&job, callback, 0), None);
        if demanded {
            assert_eq!(
                job.omitted,
                [Dependency::Definition(snapshot.body(2).unwrap().id)]
            );
        } else {
            assert!(job.omitted.is_empty());
        }
    }
}
