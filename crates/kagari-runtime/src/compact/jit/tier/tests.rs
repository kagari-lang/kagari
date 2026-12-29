use super::*;
use crate::code::tests::patch;
use crate::{
    code::{
        Bindings, BodyIndex, ProgramImage, StagedProgram,
        compiled::CompiledCode,
        tests::{calling_product, i32_constant, projection::ProjectionOnly, verify, wire_draft},
    },
    compact::jit::JitPreparationConfig,
    vm::{RuntimeLimits, Value, Vm, publication::SharedProgram},
};
use kagari_exec::{
    abi::{
        native::NativeCodeOwner,
        native_call::JIT_STATUS_OK,
        representation::{SlotType, ValueType},
    },
    ids::FunctionRef,
    jit::{
        CallArgs, CallSite, CallTarget, DirectCall,
        Home::{Root, Scalar},
        JitBlock, JitEntry, JitSlot, JitVmCtx, JumpKind, NativeSsa, ScalarSnapshot, Selection,
    },
};
use kagari_types::{scalar::BuiltinType, ty::Ty};
use std::sync::{atomic::AtomicUsize, mpsc::TryRecvError};

#[derive(Debug, Default)]
struct UnitCompiler(AtomicUsize, Mutex<Vec<Weak<Code>>>);

#[derive(Debug)]
struct Code;

impl NativeCodeOwner for Code {}

unsafe extern "C" fn unit(ctx: *mut JitVmCtx, _: *const u64, _: *mut u64) -> i32 {
    // SAFETY: the actual empty Unit body returns at word zero.
    unsafe { (*ctx).return_pc = 0 };
    JIT_STATUS_OK
}

// SAFETY: accept only the exact no-argument Unit return below. All
// entries live in this test binary and carry a conservative stack bound.
unsafe impl JitPreparation for UnitCompiler {
    fn prepare(
        &self,
        bodies: &[Option<JitBody>],
        cancel: &CancellationToken,
    ) -> Result<JitImage, JitPreparationError> {
        if self.0.fetch_add(1, Ordering::Relaxed) == 0 {
            cancel.cancel();
        }
        let entries = bodies
            .iter()
            .map(|body| {
                assert_eq!(body.as_ref()?, &empty());
                // SAFETY: shape, ABI and terminal are checked above.
                Some(unsafe { JitEntry::new(unit, 16384, 4) })
            })
            .collect();
        let owner = Arc::new(Code);
        self.1.lock().unwrap().push(Arc::downgrade(&owner));
        // SAFETY: exact table order and static function lifetime.
        Ok(unsafe { JitImage::new(entries, owner) })
    }
}

fn empty() -> JitBody {
    JitBody {
        scalar_receiver: false,
        group_result: None,
        export_leaf: None,
        ssa: NativeSsa::default(),
        overflow: Default::default(),
        slots: vec![],
        param_count: 0,
        ref_count: 0,
        refs: Box::new([]),
        outgoing_refs: 0,
        outgoing_scalars: 0,
        blocks: vec![JitBlock {
            parameters: Default::default(),
            staged_entry: 0,
            instructions: vec![],
            terminator: ScalarTerminator::Return {
                pc: 0,
                value: JitSlot::Empty,
            },
        }],
    }
}

fn captures(image: &ProgramImage) -> usize {
    let CompiledCode::Tiered(tier) = image.code.compiled() else {
        panic!("expected a tiered image");
    };
    assert_eq!(tier.epoch(), 0);
    tier.capture_count()
}

#[test]
fn actor_captures_once_per_root_even_without_a_worker_publication() {
    let cancel = CancellationToken::default();
    let mut config = JitPreparationConfig::eager(Arc::new(ProjectionOnly::default()), false);
    config.enable_tiering().unwrap();
    let first = StagedProgram::link_initial(
        verify(calling_product(i32_constant(-7), false)),
        Bindings::default(),
        &config,
        &cancel,
    )
    .unwrap();
    let shared = Arc::new(SharedProgram::new(first));
    let mut vm = Vm::actor(Arc::clone(&shared), RuntimeLimits::default());
    let mut exercise = || {
        let image = shared.snapshot();
        assert_eq!(captures(&image), 0);
        for _ in 0..2 {
            assert!(matches!(vm.run_entry(&cancel).unwrap().1, Value::Unit));
            assert_eq!(captures(&image), 1);
        }
    };
    exercise();
    let base = shared.committed();
    let change = patch::bodies(&base, wire_draft(calling_product(i32_constant(-19), true)));
    let next = patch::prepare(&base, &change, &cancel).unwrap();
    shared.publish(next).unwrap();
    exercise();
}

#[test]
fn queue_pressure_cancellation_and_snapshot_visibility_are_independent() {
    // Manual consumer allows a deterministic full queue and precise
    // installation between two lookups from one activation.
    let (queue, receiver) = Queue::channel(1);
    let published = queue.published.clone();
    let tier = Tiered::new(queue, vec![Some(empty()), Some(empty()), Some(empty())]);
    let backend = UnitCompiler::default();
    let request = |index| {
        for _ in 0..COLD {
            tier.sample(index);
        }
    };
    let run = || receiver.try_recv().unwrap().run(&backend, &published);
    request(0);
    request(1);
    run();
    assert!(tier.stats().first_error.unwrap().contains("cancelled"));
    request(0);
    assert!(receiver.try_recv().is_err());
    request(1);
    run();
    let mut actor = None;
    tier.refresh(&mut actor);
    let first = actor.as_ref().unwrap();
    let epoch = first.cutoff;
    let old = Arc::downgrade(first.snapshot.exports.as_ref().unwrap());
    assert!(tier.image(1, epoch).is_some());
    tier.refresh(&mut actor);
    assert_eq!(tier.capture_count(), 1);
    let sampled = tier.epoch();
    request(2);
    run();
    assert!(tier.image(2, epoch).is_none());
    assert_eq!(old.strong_count(), 1);
    // A second actor sampled before publication but the worker acquired
    // the directory lock first. It must retry on the following entry.
    let mut racing = Some(tier.capture(sampled));
    let capture = racing.as_ref().unwrap();
    assert_eq!(capture.observed, sampled);
    assert!(tier.image(2, capture.cutoff).is_some());
    tier.refresh(&mut racing);
    assert_eq!(racing.as_ref().unwrap().observed, tier.epoch());
    tier.refresh(&mut actor);
    assert!(old.upgrade().is_none());
    let now = actor.as_ref().unwrap().cutoff;
    assert!(tier.image(2, now).is_some());
    assert!(tier.image(1, now).unwrap().image.entry(2).is_none());
    assert!(Arc::ptr_eq(
        actor.as_ref().unwrap().snapshot.exports.as_ref().unwrap(),
        racing.as_ref().unwrap().snapshot.exports.as_ref().unwrap()
    ));
    assert_eq!(tier.stats().entries, 2);
    assert_eq!(backend.0.load(Ordering::Relaxed), 3);
    let owners = backend.1.lock().unwrap();
    assert!(owners[0].upgrade().is_none());
    assert!(owners[1..].iter().all(|weak| weak.upgrade().is_some()));
    drop(tier);
    assert!(owners[1..].iter().all(|weak| weak.upgrade().is_some()));
    drop((actor, racing));
    assert!(owners.iter().all(|weak| weak.upgrade().is_none()));
}

#[test]
fn a_declined_batch_does_not_disqualify_an_independent_callee() {
    let (queue, receiver) = Queue::channel(1);
    let clock = queue.published.clone();
    let mut caller = empty();
    caller.blocks[0].terminator = ScalarTerminator::Jump {
        target: 0,
        kind: JumpKind::BackEdge(1),
    };
    caller.blocks[0]
        .instructions
        .push(JitInstruction::Direct(Box::new(DirectCall {
            slot: Some(FunctionRef::new(1)),
            scalar_receiver: false,
            captures: None,
            pc: 0,
            target: 1,
            result: JitSlot::Empty,
            args: CallArgs::default(),
        })));
    let prior = Tiered::new(queue, vec![]);
    let cancel = CancellationToken::default();
    let changes = Changes::prepare(
        2,
        vec![],
        vec![Some(caller), Some(empty())],
        (1, &[]),
        None,
        &cancel,
    )
    .unwrap();
    let tier = Tiered::build(prior.queue.clone(), Some(&prior), changes, &cancel).unwrap();
    drop(tier.stage(&prior, &cancel).unwrap().unwrap());
    let mut commit = tier.stage(&prior, &cancel).unwrap().unwrap();
    commit.switch();
    commit.finish();
    assert!(tier.state.read().retained.needs(Some(LeafExport::Slot(1))));
    let sample = |index| {
        for _ in 0..COLD {
            tier.sample(index);
        }
        receiver.try_recv().ok()
    };
    let decline = ProjectionOnly::default();
    sample(0).unwrap().run(&decline, &clock);
    assert_eq!(tier.epoch(), 0);
    assert_eq!(
        tier.stats().first_error.as_deref(),
        Some("no native entry for selected body")
    );
    // The failed group gets one chance per independently hot root.
    sample(0)
        .expect("caller should be retried alone")
        .run(&decline, &clock);
    assert!(sample(0).is_none());
    let compiler = UnitCompiler(AtomicUsize::new(1), Mutex::default());
    sample(1)
        .expect("callee should remain eligible")
        .run(&compiler, &clock);
    assert!(tier.image(0, tier.epoch()).is_none());
    assert!(tier.image(1, tier.epoch()).is_some());
    assert_eq!((tier.epoch(), tier.stats().entries), (1, 1));
    assert!(sample(1).is_none());
}

#[test]
fn last_worker_generation_preserves_visibility_across_destinations() {
    let (queue, receiver) = Queue::channel(1);
    let clock = queue.published.clone();
    clock.store(u64::MAX - 1, Ordering::Relaxed);
    let cold = Tiered::new(queue.clone(), vec![Some(empty())]);
    let tier = Tiered::new(queue, vec![Some(empty()), Some(empty())]);
    let backend = UnitCompiler(AtomicUsize::new(1), Mutex::default());
    let publish = |index| {
        for _ in 0..COLD {
            tier.sample(index);
        }
        receiver.try_recv().unwrap().run(&backend, &clock);
    };
    let mut actor = None;
    tier.refresh(&mut actor);
    let mut warm = None;
    cold.refresh(&mut warm);
    assert_eq!(cold.capture_count(), 1);
    let prior = warm.as_ref().unwrap().snapshot.clone();
    publish(0);
    assert!(tier.image(0, actor.as_ref().unwrap().cutoff).is_none());
    assert_eq!(cold.epoch(), u64::MAX);
    let mut idle = None;
    cold.refresh(&mut idle);
    cold.refresh(&mut idle);
    assert_eq!(cold.capture_count(), 2);
    // A publication in another installation triggers one extra capture,
    // without advancing the local cutoff or replacing its directory.
    cold.refresh(&mut warm);
    cold.refresh(&mut warm);
    assert_eq!(cold.capture_count(), 3);
    let warm = warm.unwrap();
    assert_eq!(warm.cutoff, 0);
    assert!(Arc::ptr_eq(&prior, &warm.snapshot));
    let idle = idle.unwrap();
    assert_eq!(idle.observed, u64::MAX);
    assert_eq!(idle.cutoff, 0);
    assert!(idle.snapshot.exports.is_none());
    tier.refresh(&mut actor);
    let cutoff = actor.as_ref().unwrap().cutoff;
    let exports = Arc::downgrade(actor.as_ref().unwrap().snapshot.exports.as_ref().unwrap());
    assert_eq!(cutoff, u64::MAX);
    assert!(tier.image(0, cutoff).is_some());

    publish(1);
    tier.refresh(&mut actor);
    let retained = actor.unwrap();
    let after = retained.cutoff;
    assert_eq!(after, cutoff);
    assert!(Arc::ptr_eq(
        &exports.upgrade().unwrap(),
        retained.snapshot.exports.as_ref().unwrap()
    ));
    assert_eq!(tier.capture_count(), 2);
    assert!(tier.image(0, after).is_some());
    assert!(tier.image(1, after).is_none());
    assert_eq!(
        tier.stats().first_error.as_deref(),
        Some("tiered publication counter exhausted")
    );
    assert!(backend.1.lock().unwrap()[1].upgrade().is_none());
}

#[test]
fn variable_sized_switches_and_native_ssa_share_the_compilation_budget() {
    let mut body = empty();
    body.slots.push(ValueType::I32);
    body.param_count = 1;
    body.ssa.homes = Box::new([Scalar(0)]);
    body.blocks.insert(
        0,
        JitBlock {
            parameters: Default::default(),
            staged_entry: 0,
            instructions: vec![],
            terminator: ScalarTerminator::Switch {
                slot: 0,
                cases: vec![(0, 1), (2, 1)],
                default: 1,
            },
        },
    );
    assert_eq!(charge(&body, 6), Some(0));
    assert_eq!(charge(&body, 5), None);

    // A hit writes the same home twice. Both definitions and every row count.
    body.ssa.homes = Box::new([Scalar(0); 3]);
    body.blocks.insert(
        1,
        JitBlock {
            parameters: Default::default(),
            staged_entry: 0,
            instructions: vec![],
            terminator: ScalarTerminator::Jump {
                target: 2,
                kind: JumpKind::Forward,
            },
        },
    );
    body.blocks[0].terminator = ScalarTerminator::Select(Box::new(Selection {
        slot: 0,
        low: -1,
        dst: [1, 2],
        target: 1,
        default: 2,
        site: (0, 0),
        values: vec![i32::MAX; WORK_LIMIT].into_boxed_slice(),
    }));
    assert_eq!(charge(&body, WORK_LIMIT), None);
    assert_eq!(charge(&body, WORK_LIMIT + 7), Some(0));

    // Two edges supply one argument. The returned root needs a declaration
    // and a definition in addition to the call and its scalar operand.
    body.refs = Box::new([SlotType::Value(Ty::builtin(BuiltinType::String))]);
    body.ssa.homes = Box::new([Scalar(0), Scalar(0), Scalar(0), Scalar(0), Root(0)]);
    let mut joins = Vec::new();
    body.blocks[2]
        .parameters
        .push(&mut joins, &[0, 1], 3, [0, 2]);
    body.ssa.joins = joins.into_boxed_slice();
    body.ssa.operands = Box::new([3]);
    body.outgoing_scalars = 1;
    body.blocks[2]
        .instructions
        .push(JitInstruction::Call(CallSite {
            pc: 3,
            self_tail: false,
            target: CallTarget::Native(0),
            args: CallArgs {
                deferred: false,
                ref_base: 1,
                scalars: ScalarSnapshot {
                    first: 0,
                    base: 1,
                    count: 1,
                },
                ..CallArgs::default()
            },
            result: JitSlot::Root(4),
        }));
    body.blocks[2].terminator = ScalarTerminator::Return {
        pc: 4,
        value: JitSlot::Root(4),
    };
    assert_eq!(charge(&body, WORK_LIMIT + 13), None);
    assert_eq!(charge(&body, WORK_LIMIT + 14), Some(0));
}

impl Tiered {
    fn limit(&mut self, change: impl FnOnce(&mut State)) {
        let mut head = self.cursor.current.lock().unwrap();
        *head = Weak::new();
        change(Arc::get_mut(&mut self.state).unwrap());
        *head = Arc::downgrade(&self.state);
    }
}

#[test]
fn text_exhaustion_blocks_work_until_retirement_frees_the_allocation() {
    const BATCHES: usize = 257;
    let (queue, receiver) = Queue::channel(2);
    let published = queue.published.clone();
    let bodies = (0..BATCHES + 2).map(|_| Some(empty())).collect();
    let mut tier = Tiered::new(queue, bodies);
    tier.limit(|state| state.text_limit = 4 * BATCHES);
    let backend = UnitCompiler(AtomicUsize::new(1), Mutex::default());
    let request = |index| {
        for _ in 0..COLD {
            tier.sample(index);
        }
    };
    for index in 0..BATCHES {
        request(index);
        if index + 1 == BATCHES {
            request(BATCHES);
        }
        receiver.try_recv().unwrap().run(&backend, &published);
    }
    receiver.try_recv().unwrap().run(&backend, &published);
    request(BATCHES + 1);
    receiver.try_recv().unwrap().run(&backend, &published);
    assert_eq!(backend.0.load(Ordering::Relaxed), BATCHES + 1);
    // A full directory stops work without touching every cold input.
    let snapshot = tier.state.read();
    assert!(
        snapshot
            .body(BATCHES as u32)
            .unwrap()
            .input
            .lock()
            .unwrap()
            .is_some()
    );
    drop(snapshot);
    let stats = tier.stats();
    assert_eq!((stats.batches, stats.entries), (BATCHES, BATCHES));
    assert_eq!(stats.code_bytes, 4 * BATCHES);
    // One entry per publication, not a full wire table per publication.
    assert!(stats.table_bytes < BATCHES * BATCHES * size_of::<Option<JitEntry>>());
    assert!(stats.first_error.unwrap().contains("budget"));
    let cutoff = tier.capture(tier.epoch()).cutoff;
    assert!(tier.image(0, cutoff).is_some());
    assert!(tier.image(BATCHES - 1, cutoff).is_some());
    assert!(tier.image(BATCHES, cutoff).is_none());

    let cancel = CancellationToken::default();
    let changes = Changes::prepare(BATCHES + 2, vec![0], vec![], (0, &[]), None, &cancel).unwrap();
    let mut next = Tiered::build(tier.queue.clone(), Some(&tier), changes, &cancel).unwrap();
    let mut commit = next.stage(&tier, &cancel).unwrap().unwrap();
    commit.switch();
    commit.finish();
    next.limit(|state| state.text_limit = 4 * BATCHES + 2);
    let attempt = || {
        for _ in 0..COLD {
            next.sample(BATCHES);
        }
        receiver.try_recv().unwrap().run(&backend, &published);
        next.image(BATCHES, next.epoch()).is_some()
    };
    assert!(next.image(0, next.epoch()).is_none());
    assert!(tier.image(0, cutoff).is_some());
    // The directory now has two bytes free, but this entry needs four.
    let before = backend.0.load(Ordering::Relaxed);
    assert!(!attempt());
    assert_eq!(backend.0.load(Ordering::Relaxed), before + 1);
    let escaped = tier.state.read().body(0).unwrap().clone();
    drop(tier);
    assert!(!attempt());
    assert_eq!(backend.0.load(Ordering::Relaxed), before + 1);
    assert!(escaped.general(cutoff).is_some());
    drop(escaped);
    assert!(attempt());
}

#[test]
fn one_exact_survivor_keeps_its_batch_but_not_other_definitions() {
    const COUNT: usize = 1024;
    let compiler = UnitCompiler(AtomicUsize::new(1), Mutex::default());
    let cancel = CancellationToken::default();
    let prepare = |group, retire: bool| {
        let bodies = vec![Some(empty()); COUNT];
        let image = compiler.prepare(&bodies, &cancel).unwrap();
        let retired = if retire {
            (0..COUNT as u32).collect()
        } else {
            Vec::new()
        };
        Changes::prepare(COUNT, retired, bodies, (group, &[]), Some(image), &cancel).unwrap()
    };
    let mut tier = Tiered::build(None, None, prepare(0, false), &cancel).unwrap();
    let mut saved = Vec::new();
    for group in 1..=3 {
        let before = tier.state.read();
        let exact = before.body(0).unwrap().clone();
        let sibling = Arc::downgrade(before.body(1).unwrap());
        drop(before);
        let next = Tiered::build(None, Some(&tier), prepare(group, true), &cancel).unwrap();
        // A successful private stage can still be discarded before switch.
        drop(next.stage(&tier, &cancel).unwrap().unwrap());
        let mut commit = next.stage(&tier, &cancel).unwrap().unwrap();
        commit.switch();
        commit.finish();
        tier = next;
        assert!(sibling.upgrade().is_none());
        assert_eq!((tier.stats().entries, tier.stats().batches), (COUNT, 1));
        saved.push(exact);
    }
    let owners = compiler.1.lock().unwrap();
    for (i, exact) in saved.into_iter().enumerate() {
        assert!(owners[i].upgrade().is_some());
        assert!(exact.general(0).is_some());
        drop(exact);
        assert!(owners[i].upgrade().is_none());
    }
    assert!(owners.last().unwrap().upgrade().is_some());
    drop(tier);
    assert!(owners.last().unwrap().upgrade().is_none());
}

#[test]
fn private_copies_invalidate_through_their_own_calls_without_replacing_live_entries() {
    let cancel = CancellationToken::default();
    let entry = |dependencies: &[u32]| {
        // SAFETY: all four bodies return Unit. Conservative assumptions
        // model different optimizer choices for the static test function.
        Some(unsafe {
            JitEntry::new(unit, 16384, 4)
                .with_current(unit, 16384, 4, false)
                .with_assumptions(dependencies.into())
        })
    };
    // Removing 3 invalidates only 0. The original had absorbed 2 directly.
    // In the new batch only the private copy of 1 still depends on 2.
    let rows = vec![entry(&[2, 1, 3]), entry(&[]), entry(&[]), entry(&[])];
    // SAFETY: one static function per empty projection, in wire order.
    let original = unsafe { JitImage::new(rows, Arc::new(Code)) };
    let changes = Changes::prepare(
        4,
        vec![],
        vec![Some(empty()); 4],
        (1, &[]),
        Some(original),
        &cancel,
    )
    .unwrap();
    let (mut snapshot, _) = changes.apply(Snapshot::default(), &cancel).unwrap();
    snapshot.invalidate(&[3], &cancel).unwrap();
    let selection = super::selection::Selection::new(&snapshot, snapshot.body(0).unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(&*selection.origins, &[0, 1, 2]);
    let mut raced = snapshot.clone();
    raced.invalidate(&[2], &cancel).unwrap();
    assert!(selection.stale(&raced));
    assert!(!selection.stale(&snapshot));

    // A borrowed projection that cannot fit must not produce a truncated
    // graph. The original directory and both borrowed entries survive.
    let root = snapshot.body(0).unwrap();
    let sibling = snapshot.body(2).unwrap();
    sibling.input.lock().unwrap().as_mut().unwrap().body.slots =
        vec![ValueType::I32; RECOVERY_WORK];
    assert!(super::selection::Selection::new(&snapshot, root).is_err());
    assert!(snapshot.index.get(0).is_none());
    assert_eq!(snapshot.index.count, 2);
    sibling
        .input
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .body
        .slots
        .clear();

    // A rejected group with just one public root already has a safe
    // general entry. Do not discard its inputs or hot-loop every call.
    let (queue, receiver) = Queue::channel(1);
    let tier = Tiered::new(queue.clone(), vec![]);
    *tier.state.latest.lock().unwrap() = Arc::new(snapshot.clone());
    let sample = || {
        let view = tier.capture(tier.epoch());
        for _ in 0..LOOP {
            tier.sample_body(root, Some(&view), false);
        }
        receiver.try_recv().ok()
    };
    selection.retry();
    sample()
        .unwrap()
        .run(&ProjectionOnly::default(), &queue.published);
    assert!(sample().is_none());
    assert!(tier.image(0, tier.epoch()).is_none());
    let mut successor = snapshot.clone();
    successor.cutoff += 1;
    *tier.state.latest.lock().unwrap() = Arc::new(successor);
    let compiler = UnitCompiler(AtomicUsize::new(1), Mutex::default());
    sample().unwrap().run(&compiler, &queue.published);
    assert!(tier.image(0, tier.epoch()).is_some());

    // Private 1 and 2 form a cycle. Live 1 still owns its original
    // entry. Replacing 0 must not revoke that independent implementation.
    // SAFETY: same static Unit bodies, with conservative dependency sets.
    let image = unsafe {
        JitImage::new(
            vec![entry(&[1]), entry(&[0, 2]), entry(&[1])],
            Arc::new(Code),
        )
    };
    let mut batch = Batch::new(image, selection.origins, 1);
    batch.published = selection.selected.len();
    snapshot.install(&Arc::new(batch), &cancel).unwrap();
    assert_eq!(snapshot.index.get(1).unwrap().batch.generation, 0);
    let mut branch = snapshot.clone();
    branch.invalidate(&[0], &cancel).unwrap();
    assert!(branch.index.get(1).is_some());
    snapshot.invalidate(&[2], &cancel).unwrap();
    assert!(snapshot.index.get(0).is_none());
    assert!(snapshot.index.get(1).is_some());
    assert_eq!(snapshot.index.count, 1);
}

#[test]
fn retained_sampling_waits_for_actual_dependency_invalidation() {
    let cancel = CancellationToken::default();
    let (queue, receiver) = Queue::channel(1);
    // SAFETY: both Unit bodies return at word zero. The optimized entry
    // can execute alone and conservatively depends on its sibling.
    let image = unsafe {
        let unit_entry = JitEntry::new(unit, 16384, 4);
        let caller = JitEntry::new(unit, 16384, 4)
            .with_current(unit, 16384, 4, true)
            .with_assumptions(Box::new([1]));
        JitImage::new(vec![Some(caller), Some(unit_entry)], Arc::new(Code))
    };
    let changes = Changes::prepare(
        2,
        vec![],
        vec![Some(empty()); 2],
        (0, &[]),
        Some(image),
        &cancel,
    )
    .unwrap();
    let tier = Tiered::build(Some(queue), None, changes, &cancel).unwrap();
    let mut view = tier.capture(tier.epoch());
    let saved = view.snapshot.body(0).unwrap().clone();
    // A previous retained installation leaves the sample counter on the
    // body even after its own version has gone away.
    Retained::default().install(&saved, &saved.initial.get().unwrap().batch);
    for _ in 0..2 * LOOP {
        tier.sample_body(&saved, Some(&view), true);
    }
    assert!(matches!(receiver.try_recv(), Err(TryRecvError::Empty)));

    Arc::make_mut(&mut view.snapshot)
        .invalidate(&[1], &cancel)
        .unwrap();
    for _ in 0..LOOP {
        tier.sample_body(&saved, Some(&view), true);
    }
    let job = receiver.try_recv().unwrap();
    assert!(job.retained);
    // UnitCompiler cancels its first request. Complete the job before
    // sampling again so a slow worker cannot mask redundant requests.
    let frozen = view;
    let mut latest = (*frozen.snapshot).clone();
    latest.cutoff += 1;
    *tier.state.latest.lock().unwrap() = Arc::new(latest);
    let compiler = UnitCompiler::default();
    job.run(&compiler, &tier.queue.as_ref().unwrap().published);
    assert_eq!(compiler.0.load(Ordering::Relaxed), 1);
    assert_eq!(
        tier.stats().first_error.as_deref(),
        Some("tiered compilation cancelled")
    );
    // Pruning can change the allocation without publishing new code.
    let mut view = tier.capture(tier.epoch());
    view.snapshot = Arc::new((*view.snapshot).clone());
    for active in [&frozen, &view] {
        for _ in 0..2 * LOOP {
            tier.sample_body(&saved, Some(active), true);
        }
        assert!(matches!(receiver.try_recv(), Err(TryRecvError::Empty)));
    }

    // A newly installed target in the same tier can enable the expansion.
    view.cutoff += 1;
    Arc::make_mut(&mut view.snapshot).cutoff = view.cutoff;
    for _ in 0..LOOP {
        tier.sample_body(&saved, Some(&view), true);
    }
    assert!(receiver.try_recv().unwrap().retained);
}

#[test]
fn pressure_reclaims_dead_units_without_a_second_patch() {
    for free in [0, 2] {
        reclaim_with_headroom(free);
    }
}

fn reclaim_with_headroom(free: usize) {
    let cancel = CancellationToken::default();
    let linked =
        StagedProgram::link(verify(calling_product(i32_constant(1), false)), &cancel).unwrap();
    let owner = linked.image.code.select(BodyIndex::new(0)).clone();
    let survivor = linked.image.code.select(BodyIndex::new(1)).clone();
    let id = linked.image.image_id();
    drop(linked);
    let (queue, receiver) = Queue::channel(1);
    let clock = queue.published.clone();
    let backend = UnitCompiler(AtomicUsize::new(1), Mutex::default());
    let changes = Changes::prepare(
        2,
        vec![],
        vec![Some(empty()); 2],
        (id, &[owner.clone(), survivor.clone()]),
        None,
        &cancel,
    )
    .unwrap();
    let tier = Tiered::build(Some(queue), None, changes, &cancel).unwrap();
    let run = |tier: &Tiered, index| {
        for _ in 0..COLD {
            tier.sample(index);
        }
        receiver.try_recv().unwrap().run(&backend, &clock);
    };
    run(&tier, 0);
    let changes = Changes::prepare(2, vec![0], vec![], (id + 1, &[]), None, &cancel).unwrap();
    let mut next = Tiered::build(tier.queue.clone(), Some(&tier), changes, &cancel).unwrap();
    let mut commit = next.stage(&tier, &cancel).unwrap().unwrap();
    commit.switch();
    commit.finish();
    next.limit(|state| state.text_limit = 4 + free);
    drop(tier);
    let held = next.capture(next.epoch());
    let attempts = if free == 0 { 2 } else { 3 };
    for _ in 0..4 {
        run(&next, 1);
        assert_eq!(backend.0.load(Ordering::Relaxed), attempts);
    }
    assert_eq!(
        (next.stats().entries, next.stats().detached_entries),
        (0, 1)
    );
    assert_eq!(next.stats().code_bytes, 4);
    assert_eq!(next.stats().batches, 1);
    assert_eq!(held.cutoff, next.epoch());
    drop(owner);
    run(&next, 1);
    assert!(next.epoch() > held.cutoff);
    assert_eq!(next.stats().code_bytes, 0);
    assert_eq!(next.cursor.live.text.load(Ordering::Relaxed), 4);
    assert_eq!(backend.0.load(Ordering::Relaxed), attempts);
    drop(held);
    assert_eq!(next.cursor.live.text.load(Ordering::Relaxed), 0);
    run(&next, 1);
    assert!(next.image(1, next.epoch()).is_some());
    assert_eq!(backend.0.load(Ordering::Relaxed), attempts + 1);
}

#[test]
fn first_request_after_replacement_compiles_only_the_escaped_definition() {
    let (queue, receiver) = Queue::channel(1);
    let clock = queue.published.clone();
    let cancel = CancellationToken::default();
    let linked =
        StagedProgram::link(verify(calling_product(i32_constant(1), false)), &cancel).unwrap();
    let owner_unit = linked.image.code.select(BodyIndex::new(0)).clone();
    let changes = Changes::prepare(
        1,
        vec![],
        vec![Some(empty())],
        (linked.image.image_id(), std::slice::from_ref(&owner_unit)),
        None,
        &cancel,
    )
    .unwrap();
    drop(linked);
    let tier = Tiered::build(Some(queue), None, changes, &cancel).unwrap();
    let escaped = tier.state.read().body(0).unwrap().clone();
    let changes =
        Changes::prepare(1, vec![0], vec![Some(empty())], (1, &[]), None, &cancel).unwrap();
    let next = Tiered::build(tier.queue.clone(), Some(&tier), changes, &cancel).unwrap();
    let mut commit = next.stage(&tier, &cancel).unwrap().unwrap();
    commit.switch();
    commit.finish();
    drop(tier);
    let cold = next.capture(next.epoch());
    let compiler = UnitCompiler(AtomicUsize::new(1), Mutex::default());
    for _ in 0..COLD {
        next.sample_body(&escaped, Some(&cold), true);
    }
    receiver.try_recv().unwrap().run(&compiler, &clock);
    assert!(escaped.general(cold.cutoff).is_none());
    let current = next.capture(next.epoch());
    assert!(escaped.general(current.cutoff).is_some());
    assert_eq!(
        (next.stats().entries, next.stats().detached_entries),
        (0, 1)
    );
    assert!(next.image(0, current.cutoff).is_none());
    let owner = compiler.1.lock().unwrap()[0].clone();
    assert!(owner.upgrade().is_some());
    drop(escaped);
    drop(owner_unit);
    next.cursor.reclaim(&next.state, &current.snapshot, &clock);
    assert!(owner.upgrade().is_some());
    drop(current);
    drop(cold);
    assert!(owner.upgrade().is_none());
    assert_eq!(next.cursor.live.text.load(Ordering::Relaxed), 0);
    for _ in 0..COLD {
        next.sample(0);
    }
    receiver.try_recv().unwrap().run(&compiler, &clock);
    assert!(next.image(0, next.epoch()).is_some());
    assert_eq!(next.stats().entries, 1);
    assert_eq!(next.stats().code_bytes, 4);
}

#[test]
fn missing_page_can_exceed_the_budget_without_disqualifying_a_smaller_job() {
    let (queue, receiver) = Queue::channel(1);
    let mut tier = Tiered::new(queue, (0..129).map(|_| Some(empty())).collect());
    let backend = UnitCompiler(AtomicUsize::new(1), Mutex::default());
    let run = |tier: &Tiered, index| {
        for _ in 0..COLD {
            tier.sample(index);
        }
        receiver
            .try_recv()
            .unwrap()
            .run(&backend, &tier.queue.as_ref().unwrap().published);
        tier.stats()
    };
    let first = run(&tier, 0);
    let second = run(&tier, 1);
    // Room for one more identical unit in the first page only.
    let limit = second.table_bytes + (second.table_bytes - first.table_bytes);
    tier.limit(|state| state.table_limit = limit);
    let failed = run(&tier, 128);
    assert!(failed.first_error.unwrap().contains("table budget"));
    assert_eq!(failed.table_bytes, second.table_bytes);
    assert_eq!(tier.epoch(), 2);
    assert!(tier.image(128, tier.epoch()).is_none());
    assert!(backend.1.lock().unwrap()[2].upgrade().is_none());
    let last = run(&tier, 2);
    assert_eq!(last.table_bytes, limit);
    assert_eq!(last.entries, 3);
    assert!(tier.image(2, tier.epoch()).is_some());
}

#[test]
fn queued_activity_breaks_ties_without_starving_earlier_arrivals() {
    let (queue, receiver) = Queue::channel(QUEUE);
    let tier = Tiered::new(queue, (0..=QUEUE).map(|_| Some(empty())).collect());
    let sample = |index, count| {
        for _ in 0..count {
            tier.sample(index);
        }
    };
    for index in 0..QUEUE {
        sample(index, COLD);
    }
    sample(QUEUE - 1, 96);
    let mut ready = Vec::new();
    rank_ready(receiver.try_recv().unwrap(), &receiver, &mut ready);
    // Even drained jobs occupy the queue until they start.
    sample(QUEUE, COLD);
    assert!(receiver.try_recv().is_err());
    let backend = UnitCompiler(AtomicUsize::new(1), Mutex::default());
    let clock = &tier.queue.as_ref().unwrap().published;
    let mut jobs = ready.into_iter().map(|(_, job)| job);
    jobs.next().unwrap().run(&backend, clock);
    assert!(tier.image(QUEUE - 1, 1).is_some());
    sample(QUEUE, u8::MAX);
    for (index, job) in jobs.enumerate() {
        job.run(&backend, clock);
        assert!(tier.image(index, tier.epoch()).is_some());
    }
    receiver.try_recv().unwrap().run(&backend, clock);
    assert_eq!(tier.stats().entries, QUEUE + 1);
}
