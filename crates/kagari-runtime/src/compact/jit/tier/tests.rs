mod facts;
mod publication;

use super::*;
use crate::code::{patch::Dependency, tests::patch};
use crate::{
    code::{
        Bindings, BodyIndex, Published, Revision,
        compiled::CompiledCode,
        tests::{
            calling_product, i32_constant, projection::ProjectionOnly, source_free_product, verify,
            wire_draft,
        },
    },
    compact::jit::JitPreparationConfig,
    vm::{RuntimeLimits, Value, Vm, publication::SharedProgram},
};
use kagari_bytecode::patch::Function;
use kagari_exec::{
    abi::{
        native::NativeCodeOwner,
        native_call::JIT_STATUS_OK,
        representation::{SlotType, ValueType},
    },
    ids::FunctionRef,
    jit::{
        Assumption, CallArgs, CallSite, CallTarget, DirectCall,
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
        _target_end: usize,
        cancel: &CancellationToken,
    ) -> Result<JitImage, JitPreparationError> {
        if self.0.fetch_add(1, Ordering::Relaxed) == 0 {
            cancel.cancel();
        }
        let entries = bodies
            .iter()
            .map(|body| {
                let body = body.as_ref()?;
                let mut expected = empty();
                expected.ssa.origin = body.ssa.origin;
                assert_eq!(body, &expected);
                // SAFETY: same checked Unit return. A linked input records
                // its own binding to exercise dependency table accounting.
                Some(unsafe {
                    let entry = JitEntry::new(unit, 16384, 4);
                    if body.ssa.origin.is_some() {
                        entry.with_assumptions(Box::new([Assumption::Binding(0)]))
                    } else {
                        entry
                    }
                })
            })
            .collect();
        let owner = Arc::new(Code);
        self.1.lock().unwrap().push(Arc::downgrade(&owner));
        // SAFETY: exact table order and static function lifetime.
        Ok(unsafe { JitImage::new(entries, owner) })
    }
}

pub(super) fn bindings(n: usize) -> Vec<Option<FunctionRef>> {
    (0..n).map(|i| Some(FunctionRef::new(i))).collect()
}

fn replaced(image: u64, addresses: impl IntoIterator<Item = u32>) -> ChangedFacts {
    let mut change = ChangedFacts::default();
    for local in addresses {
        change.retire(BodyId { image, local }, local);
        change
            .facts
            .insert(Dependency::Binding(FunctionRef::new(local as usize)));
    }
    change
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

fn captures(image: &Revision) -> usize {
    let CompiledCode::Jit(tier) = &image.compiled else {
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
    let first = Published::link_initial(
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
    let tier = JitCache::new(queue, vec![Some(empty()), Some(empty()), Some(empty())]);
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
    let cancelled_retry = receiver.try_recv().unwrap();
    request(1);
    run();
    let mut actor = None;
    tier.refresh(&mut actor);
    let first = actor.as_ref().unwrap();
    let epoch = first.cutoff();
    let old = Arc::downgrade(&first.snapshot);
    let exports = Arc::downgrade(first.snapshot.exports.as_ref().unwrap());
    assert!(tier.image(1, epoch).is_some());
    tier.refresh(&mut actor);
    assert_eq!(tier.capture_count(), 1);
    let sampled = tier.epoch();
    request(2);
    run();
    assert!(tier.image(2, epoch).is_none());
    assert_eq!(old.strong_count(), 1);
    assert_eq!(exports.strong_count(), 2, "unchanged exports are shared");
    // A second actor sampled before publication but the worker acquired
    // the directory lock first. It must retry on the following entry.
    let mut racing = Some(tier.capture(sampled));
    let capture = racing.as_ref().unwrap();
    assert_eq!(capture.observed, sampled);
    assert!(tier.image(2, capture.cutoff()).is_some());
    tier.refresh(&mut racing);
    assert_eq!(racing.as_ref().unwrap().observed, tier.epoch());
    tier.refresh(&mut actor);
    assert!(old.upgrade().is_none());
    let now = actor.as_ref().unwrap().cutoff();
    assert!(tier.image(2, now).is_some());
    assert!(tier.image(1, now).unwrap().image.entry(2).is_none());
    assert!(Arc::ptr_eq(
        actor.as_ref().unwrap().snapshot.exports.as_ref().unwrap(),
        racing.as_ref().unwrap().snapshot.exports.as_ref().unwrap()
    ));
    assert_eq!(tier.stats().entries, 2);
    assert_eq!(backend.0.load(Ordering::Relaxed), 3);
    cancelled_retry.run(&backend, &published);
    assert!(tier.image(0, tier.epoch()).is_some());
    assert!(tier.image(0, now).is_none());
    tier.refresh(&mut actor);
    let owners = backend.1.lock().unwrap();
    assert!(owners[0].upgrade().is_none());
    assert!(owners[1..].iter().all(|weak| weak.upgrade().is_some()));
    drop(tier);
    assert!(owners[1..].iter().all(|weak| weak.upgrade().is_some()));
    drop((actor, racing));
    assert!(owners.iter().all(|weak| weak.upgrade().is_none()));
}

#[derive(Debug, Default)]
struct Inputs(Mutex<Vec<Option<JitBody>>>, AtomicUsize);

// SAFETY: record compiler inputs without supplying executable addresses.
unsafe impl JitPreparation for Inputs {
    fn prepare(
        &self,
        bodies: &[Option<JitBody>],
        _target_end: usize,
        cancel: &CancellationToken,
    ) -> Result<JitImage, JitPreparationError> {
        self.1.store(_target_end, Ordering::Relaxed);
        *self.0.lock().unwrap() = bodies.to_vec();
        ProjectionOnly::default().prepare(bodies, _target_end, cancel)
    }
}

#[test]
fn stripped_reference_imports_unmodified_body_in_eager_and_worker_graphs() {
    let cancel = CancellationToken::default();
    for tiered in [false, true] {
        let backend = Arc::new(Inputs::default());
        let mut config = JitPreparationConfig::eager(backend.clone(), false);
        if tiered {
            config.enable_tiering().unwrap();
        }
        let program = calling_product(i32_constant(42), false);
        let helper = program.functions[1].identity.clone();
        let base = Published::link_initial(
            source_free_product(program, &cancel),
            Bindings::default(),
            &config,
            &cancel,
        )
        .unwrap();
        let slot = base.function_ref(&helper).unwrap();
        let mut edit = patch::bodies(&base, calling_product(i32_constant(42), false));
        edit.functions[1] = Function::Reference(helper);
        backend.0.lock().unwrap().clear();
        let draft = patch::prepare(&base, &edit, &cancel).unwrap();
        let shared = SharedProgram::new(base.clone());
        shared.publish(draft).unwrap();
        let revision = shared.snapshot();
        let cache = revision.compiled.backend().unwrap();
        let snapshot = cache.state.read();
        let helper_address = revision.code.inline_target(slot).unwrap().index();
        assert_eq!(
            snapshot.body(helper_address).unwrap().id,
            base.revision.code.ordinary(slot).unwrap().id()
        );
        if tiered {
            let root = revision
                .code
                .inline_target(revision.entry().unwrap())
                .unwrap()
                .index();
            let selection = selection::Selection::new(
                &snapshot,
                snapshot.body(root).unwrap(),
                Some(&revision.code),
            )
            .unwrap()
            .unwrap();
            assert_eq!(selection.bodies[1..].iter().flatten().count(), 1);
            CompileInput {
                bodies: &selection.bodies,
                target_end: 1,
                slots: selection.slots,
                required: None,
            }
            .compile(&*backend, &cancel)
            .unwrap();
        }
        assert_eq!(backend.1.load(Ordering::Relaxed), 1);
        let graph = backend.0.lock().unwrap();
        let [Some(caller), Some(child)] = graph.as_slice() else {
            panic!("expected the supplied root and private input")
        };
        let JitInstruction::Direct(edge) = &caller.blocks[0].instructions[0] else {
            panic!("expected an ordinary linked call")
        };
        assert_eq!((edge.slot, edge.target), (Some(slot), 1));
        assert_eq!(child.ssa.origin, Some(helper_address));
        assert_eq!(child, &snapshot.body(helper_address).unwrap().input);
    }
}

fn caller_loop() -> JitBody {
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
    caller
}

#[test]
fn private_projection_is_independent_of_a_warm_callee() {
    let (queue, receiver) = Queue::channel(1);
    let clock = queue.published.clone();
    let tier = JitCache::new(queue, vec![Some(caller_loop()), Some(empty())]);
    let select = || {
        let snapshot = tier.state.read();
        selection::Selection::new(&snapshot, snapshot.body(0).unwrap(), None)
            .unwrap()
            .unwrap()
    };
    let cold = select();
    assert_eq!(
        tier.state
            .read()
            .body(1)
            .unwrap()
            .sample
            .count
            .load(Ordering::Relaxed),
        COLD
    );
    for _ in 0..COLD {
        tier.sample(1);
    }
    let compiler = UnitCompiler(AtomicUsize::new(1), Mutex::default());
    receiver.try_recv().unwrap().run(&compiler, &clock);
    let warm = select();
    assert_eq!(warm.bodies[1..].iter().flatten().count(), 1);
    assert_eq!(warm.origins, cold.origins);
    assert_eq!(warm.bodies, cold.bodies);
}

#[test]
fn private_inputs_survive_public_limits_and_fall_back_at_the_graph_limit() {
    for size in [WORK_LIMIT + 1, RECOVERY_WORK] {
        let mut child = empty();
        child.slots.resize(size, ValueType::I32);
        let (queue, _) = Queue::channel(1);
        let tier = JitCache::new(queue, vec![Some(caller_loop()), Some(child)]);
        let snapshot = tier.state.read();
        assert!(selection::Selection::new(&snapshot, snapshot.body(1).unwrap(), None).is_err());
        let request = selection::Selection::new(&snapshot, snapshot.body(0).unwrap(), None)
            .unwrap()
            .unwrap();
        assert_eq!(
            request.bodies[1..].iter().flatten().count(),
            usize::from(size < RECOVERY_WORK)
        );
        let JitInstruction::Direct(call) =
            &request.bodies[0].as_ref().unwrap().blocks[0].instructions[0]
        else {
            unreachable!()
        };
        assert_eq!(request.bodies[call.target].is_some(), size < RECOVERY_WORK);
    }
}

#[test]
fn a_declined_batch_does_not_disqualify_an_independent_callee() {
    let (queue, receiver) = Queue::channel(1);
    let clock = queue.published.clone();
    let caller = caller_loop();
    let prior = JitCache::new(queue, vec![]);
    let cancel = CancellationToken::default();
    let changes = Changes::prepare(
        2,
        ChangedFacts::default(),
        vec![Some(caller), Some(empty())],
        (1, &[], &bindings(2)),
        None,
        &cancel,
    )
    .unwrap();
    let tier = prior.successor(prior.queue.clone());
    drop(tier.stage(&prior, &changes, &cancel).unwrap().unwrap());
    let mut commit = tier.stage(&prior, &changes, &cancel).unwrap().unwrap();
    commit.switch();
    commit.finish();
    assert!(tier.state.read().body(0).unwrap().hot.is_some());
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
    // Only the caller gets a smaller retry. The callee retains its own samples.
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
    let cold = JitCache::new(queue.clone(), vec![Some(empty())]);
    let tier = JitCache::new(queue, vec![Some(empty()), Some(empty())]);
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
    assert!(tier.image(0, actor.as_ref().unwrap().cutoff()).is_none());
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
    assert_eq!(warm.cutoff(), 0);
    assert!(Arc::ptr_eq(&prior, &warm.snapshot));
    let idle = idle.unwrap();
    assert_eq!(idle.observed, u64::MAX);
    assert_eq!(idle.cutoff(), 0);
    assert!(idle.snapshot.exports.is_none());
    tier.refresh(&mut actor);
    let cutoff = actor.as_ref().unwrap().cutoff();
    let exports = Arc::downgrade(actor.as_ref().unwrap().snapshot.exports.as_ref().unwrap());
    assert_eq!(cutoff, u64::MAX);
    assert!(tier.image(0, cutoff).is_some());

    publish(1);
    tier.refresh(&mut actor);
    let retained = actor.unwrap();
    let after = retained.cutoff();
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

impl JitCache {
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
    let mut tier = JitCache::new(queue, bodies);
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
    assert_eq!(snapshot.body(BATCHES as u32).unwrap().input, empty());
    drop(snapshot);
    let stats = tier.stats();
    assert_eq!((stats.batches, stats.entries), (BATCHES, BATCHES));
    assert_eq!(stats.code_bytes, 4 * BATCHES);
    // One entry per publication, not a full wire table per publication.
    assert!(stats.table_bytes < BATCHES * BATCHES * size_of::<Option<JitEntry>>());
    assert!(stats.first_error.unwrap().contains("budget"));
    let cutoff = tier.capture(tier.epoch()).cutoff();
    assert!(tier.image(0, cutoff).is_some());
    assert!(tier.image(BATCHES - 1, cutoff).is_some());
    assert!(tier.image(BATCHES, cutoff).is_none());

    let cancel = CancellationToken::default();
    let changes = Changes::prepare(
        BATCHES + 2,
        replaced(0, [0]),
        vec![],
        (0, &[], &[]),
        None,
        &cancel,
    )
    .unwrap();
    let mut next = tier.successor(tier.queue.clone());
    let mut commit = next.stage(&tier, &changes, &cancel).unwrap().unwrap();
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
    let escaped = tier.state.read().current(0).unwrap().clone();
    drop(tier);
    assert!(!attempt());
    assert_eq!(backend.0.load(Ordering::Relaxed), before + 1);
    assert!(escaped.batch.generation <= cutoff);
    drop(escaped);
    assert!(attempt());
}

#[test]
fn one_exact_survivor_keeps_its_batch_but_not_other_definitions() {
    const COUNT: usize = 1024;
    let compiler = UnitCompiler(AtomicUsize::new(1), Mutex::default());
    let cancel = CancellationToken::default();
    let prepare = |retire: Option<u64>| {
        let linked =
            Published::link(verify(calling_product(i32_constant(1), false)), &cancel).unwrap();
        let saved = linked.revision.code.resolved(BodyIndex::new(0)).capture();
        let bodies = vec![Some(empty()); COUNT];
        let image = compiler.prepare(&bodies, bodies.len(), &cancel).unwrap();
        let retired = retire.map_or_else(ChangedFacts::default, |id| replaced(id, 0..COUNT as u32));
        let mut changes = Changes::prepare(
            COUNT,
            retired,
            bodies,
            (linked.revision.image_id(), &[], &bindings(COUNT)),
            Some((image, COUNT)),
            &cancel,
        )
        .unwrap();
        // Attach the real owner to the one escaping synthetic entry.
        Arc::get_mut(&mut changes.added[0]).unwrap().owner = Arc::downgrade(&saved.body.unit);
        (changes, saved)
    };
    let (changes, mut retained) = prepare(None);
    let mut tier = JitCache::initial(None, changes, &cancel).unwrap();
    let mut saved = Vec::new();
    for round in 1..=3 {
        let before = tier.state.read();
        let sibling = Arc::downgrade(before.body(1).unwrap());
        drop(before);
        let (changes, current) = prepare(Some(retained.body.id().image));
        let next = tier.successor(None);
        // A successful private stage can still be discarded before switch.
        drop(next.stage(&tier, &changes, &cancel).unwrap().unwrap());
        let mut commit = next.stage(&tier, &changes, &cancel).unwrap().unwrap();
        commit.switch();
        commit.finish();
        tier = next;
        assert!(sibling.upgrade().is_none());
        assert_eq!(
            (tier.stats().entries, tier.stats().batches),
            (COUNT, round + 1)
        );
        assert_eq!(tier.stats().detached_entries, round);
        saved.push(retained);
        retained = current;
    }
    let owners = compiler.1.lock().unwrap();
    for (i, selection) in saved.into_iter().enumerate() {
        let id = selection.body.id();
        {
            let view = tier.capture(tier.epoch());
            let (exact, current, _) = view.machine(id).unwrap();
            assert!(!current);
            assert_eq!(exact.batch.generation, 0);
            assert!(owners[i].upgrade().is_some());
        }
        drop(selection);
        let mut snapshot = tier.state.latest.lock().unwrap();
        Arc::make_mut(&mut snapshot)
            .invalidate(&ChangedFacts::default(), &cancel)
            .unwrap();
        assert!(snapshot.index.get(id).is_none());
        assert!(owners[i].upgrade().is_none());
    }
    assert_eq!(tier.stats().batches, 1);
    assert!(owners.last().unwrap().upgrade().is_some());
    drop(tier);
    assert!(owners.last().unwrap().upgrade().is_none());
}

#[test]
fn public_and_private_consumers_use_only_their_own_final_proofs() {
    let cancel = CancellationToken::default();
    // A directly calls private B. B folded C. D uses conservative slot
    // dispatch. E absorbed B without consuming the separate B → C proof.
    for publish_b in [false, true] {
        let row = |proofs: Vec<Assumption>| {
            // SAFETY: static Unit return for identical synthetic bodies.
            Some(unsafe {
                JitEntry::new(unit, 16384, 4)
                    .with_current(unit, 16384, 4, false)
                    .with_assumptions(proofs.into())
            })
        };
        let entries = vec![
            row(if publish_b {
                vec![Assumption::Private(1)]
            } else {
                vec![Assumption::Binding(1), Assumption::Binding(2)]
            }),
            publish_b
                .then(|| row(vec![Assumption::Binding(2)]))
                .flatten(),
            row(vec![]),
            row(vec![]),
            row(vec![Assumption::Binding(1)]),
        ];
        // SAFETY: an omitted public row has no address. The private caller
        // reports the consumed evidence directly in that case.
        let image = unsafe { JitImage::new(entries, Arc::new(Code)) };
        let change = Changes::prepare(
            5,
            ChangedFacts::default(),
            vec![Some(empty()); 5],
            (4, &[], &bindings(5)),
            Some((image, 5)),
            &cancel,
        )
        .unwrap();
        let (mut snapshot, _) = change.apply(JitSnapshot::default(), &cancel).unwrap();
        let a = snapshot.body(0).unwrap().clone();
        let d = snapshot.current(3).unwrap().batch.clone();
        let full = snapshot.index.dependency_bytes();
        assert!(full > 0 && full < snapshot.table_bytes());
        let mut branch = snapshot.clone();
        branch.invalidate(&replaced(4, [1]), &cancel).unwrap();
        assert!(branch.current(0).is_none());
        assert!(branch.current(4).is_none());
        assert!(branch.current(2).is_some());
        assert!(branch.current(3).is_some());
        let reset = snapshot.invalidate(&replaced(4, [2]), &cancel).unwrap();
        assert!(snapshot.current(0).is_none() && snapshot.current(1).is_none());
        assert!(snapshot.general(&a).is_some());
        assert!(reset.active.iter().any(|body| Arc::ptr_eq(body, &a)));
        assert!(Arc::ptr_eq(&snapshot.current(3).unwrap().batch, &d));
        assert!(snapshot.current(4).is_some());
        assert_eq!(snapshot.index.count, 2);
        let remaining = snapshot.index.dependency_bytes();
        assert!(remaining > 0 && remaining < full);
        branch.invalidate(&replaced(4, [2]), &cancel).unwrap();
        assert_eq!(branch.index.dependency_bytes(), 0);
        assert!(
            selection::Selection::new(&snapshot, &a, None)
                .unwrap()
                .is_some()
        );
    }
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
                .with_assumptions(
                    dependencies
                        .iter()
                        .copied()
                        .map(Assumption::Private)
                        .collect(),
                )
        })
    };
    // Removing 3 invalidates only 0. The original had absorbed 2 directly.
    // In the new batch only the private copy of 1 still depends on 2.
    let rows = vec![entry(&[2, 1, 3]), entry(&[]), entry(&[]), entry(&[])];
    // SAFETY: one static function per empty projection, in wire order.
    let original = unsafe { JitImage::new(rows, Arc::new(Code)) };
    let changes = Changes::prepare(
        4,
        ChangedFacts::default(),
        vec![Some(empty()); 4],
        (1, &[], &bindings(4)),
        Some((original, 4)),
        &cancel,
    )
    .unwrap();
    let (mut snapshot, _) = changes.apply(JitSnapshot::default(), &cancel).unwrap();
    snapshot.invalidate(&replaced(1, [3]), &cancel).unwrap();
    let mut graph = snapshot.clone();
    let root = graph.body(0).unwrap();
    let mut caller = empty();
    for target in [1, 2] {
        caller.blocks[0]
            .instructions
            .push(JitInstruction::Call(CallSite {
                pc: 0,
                self_tail: false,
                target: CallTarget::Current(target),
                args: CallArgs::default(),
                result: JitSlot::Empty,
            }));
    }
    graph.inputs.set_mut(
        0,
        Some(Body::new(0, root.id, Weak::new(), root.slot, caller, LOOP)),
    );
    let selection = super::selection::Selection::new(&graph, graph.body(0).unwrap(), None)
        .unwrap()
        .unwrap();
    assert_eq!(&*selection.origins, &[0, 1, 2]);
    let mut raced = graph.clone();
    raced.invalidate(&replaced(1, [2]), &cancel).unwrap();
    // The old projection still models C. A new selection cannot import
    // it from a later revision, even though both share this caller.
    assert!(raced.body(2).is_none());
    let fresh = super::selection::Selection::new(&raced, raced.body(0).unwrap(), None)
        .unwrap()
        .unwrap();
    assert!(!fresh.origins.contains(&2));
    assert!(selection.bodies[2].is_some());

    // An over-budget child retains a checked call. Recovery must still
    // see the other input and cannot modify the published directory.
    let mut oversized = empty();
    oversized.slots = vec![ValueType::I32; RECOVERY_WORK];
    graph.inputs.set_mut(
        2,
        Some(Body::new(
            2,
            graph.body(2).unwrap().id,
            Weak::new(),
            Some(FunctionRef::new(2)),
            oversized,
            SKIP,
        )),
    );
    let bounded = selection::Selection::new(&graph, graph.body(0).unwrap(), None)
        .unwrap()
        .unwrap();
    assert_eq!(&*bounded.origins, &[0, 1, u32::MAX]);
    assert!(bounded.bodies[1].is_some() && bounded.bodies[2].is_none());
    assert!(matches!(
        bounded.bodies[0].as_ref().unwrap().blocks[0].instructions[1],
        JitInstruction::Call(CallSite {
            target: CallTarget::Current(2),
            ..
        })
    ));

    assert_eq!(
        graph.body(0).unwrap().sample.count.load(Ordering::Relaxed),
        SKIP
    );
    assert!(graph.current(0).is_none());
    assert_eq!(graph.index.count, 2);

    let root = snapshot.body(0).unwrap();
    // A rejected group with just one public root already has a safe
    // general entry. Do not discard its inputs or hot-loop every call.
    let (queue, receiver) = Queue::channel(1);
    let tier = JitCache::new(queue.clone(), vec![]);
    *tier.state.latest.lock().unwrap() = Arc::new(snapshot.clone());
    let sample = || {
        let view = tier.capture(tier.epoch());
        for _ in 0..LOOP {
            tier.sample_body(root, Some(&view), false);
        }
        receiver.try_recv().ok()
    };
    root.sample.count.store(LOOP, Ordering::Relaxed);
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
    let mut batch = CompileResult::new(image, selection.origins, 1);
    batch.published = 1;
    snapshot.install(&Arc::new(batch), &[], &cancel).unwrap();
    assert_eq!(snapshot.current(1).unwrap().batch.generation, 0);
    let mut branch = snapshot.clone();
    branch.invalidate(&replaced(1, [0]), &cancel).unwrap();
    assert!(branch.current(1).is_some());
    snapshot.invalidate(&replaced(1, [2]), &cancel).unwrap();
    assert!(snapshot.current(0).is_none());
    assert!(snapshot.current(1).is_some());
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
            .with_assumptions(Box::new([Assumption::Binding(1)]));
        JitImage::new(vec![Some(caller), Some(unit_entry)], Arc::new(Code))
    };
    let mut changes = Changes::prepare(
        2,
        ChangedFacts::default(),
        vec![Some(empty()); 2],
        (0, &[], &bindings(2)),
        Some((image, 2)),
        &cancel,
    )
    .unwrap();
    Arc::get_mut(&mut changes.added[0]).unwrap().hot = Some(Box::new(Sampling::new(LOOP)));
    let tier = JitCache::initial(Some(queue), changes, &cancel).unwrap();
    let mut view = tier.capture(tier.epoch());
    let saved = view.snapshot.body(0).unwrap().clone();
    // A newer version can restart this same counter for recovery.
    // Neither type of frozen hit may consume its samples.
    saved.sample.count.store(LOOP, Ordering::Relaxed);
    tier.sample_body(&saved, Some(&view), false);
    assert_eq!(saved.sample.count.load(Ordering::Relaxed), LOOP);
    for _ in 0..2 * LOOP {
        tier.sample_body(&saved, Some(&view), true);
        assert_eq!(
            saved.hot.as_ref().unwrap().count.load(Ordering::Relaxed),
            LOOP
        );
    }
    assert!(matches!(receiver.try_recv(), Err(TryRecvError::Empty)));

    Arc::make_mut(&mut view.snapshot)
        .invalidate(&replaced(0, [1]), &cancel)
        .unwrap();
    for _ in 0..LOOP {
        tier.sample_body(&saved, Some(&view), true);
    }
    let job = receiver.try_recv().unwrap();
    assert_eq!(job.demand, Demand::RebindLoop);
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
    // Cancellation preserves the loop request. The second compilation
    // returns a general entry without retained-current authority.
    for _ in 0..LOOP {
        tier.sample_body(&saved, Some(&frozen), true);
    }
    let job = receiver.try_recv().unwrap();
    assert_eq!(job.demand, Demand::RebindLoop);
    job.run(&compiler, &tier.queue.as_ref().unwrap().published);
    assert_eq!(compiler.0.load(Ordering::Relaxed), 2);
    // Pruning can change the allocation without publishing new code.
    let mut view = tier.capture(tier.epoch());
    view.snapshot = Arc::new((*view.snapshot).clone());
    for active in [&frozen, &view] {
        for _ in 0..2 * LOOP {
            tier.sample_body(&saved, Some(active), true);
        }
        assert!(matches!(receiver.try_recv(), Err(TryRecvError::Empty)));
    }

    // The same definition can run as an ordinary call under a fresh
    // environment. A failed zero-credit request must not block this path.
    saved.sample.count.store(LOOP, Ordering::Relaxed);
    for _ in 0..LOOP {
        tier.sample_body(&saved, Some(&view), false);
    }
    assert_ne!(receiver.try_recv().unwrap().demand, Demand::RebindLoop);

    // A newly installed target in the same tier can enable the expansion.
    Arc::make_mut(&mut view.snapshot).cutoff += 1;
    for _ in 0..LOOP {
        tier.sample_body(&saved, Some(&view), true);
    }
    let job = receiver.try_recv().unwrap();
    assert_eq!(job.demand, Demand::RebindLoop);
    let mut evicted = (*view.snapshot).clone();
    evicted.index = Entries::default();
    *tier.state.latest.lock().unwrap() = Arc::new(evicted);
    job.run(&compiler, &tier.queue.as_ref().unwrap().published);
    assert_eq!(compiler.0.load(Ordering::Relaxed), 2);
    assert_eq!(
        saved.hot.as_ref().unwrap().count.load(Ordering::Relaxed),
        LOOP
    );
}

#[test]
fn pressure_reclaims_dead_units_without_a_second_patch() {
    for free in [0, 2] {
        reclaim_with_headroom(free);
    }
}

fn reclaim_with_headroom(free: usize) {
    let cancel = CancellationToken::default();
    let linked = Published::link(verify(calling_product(i32_constant(1), false)), &cancel).unwrap();
    let owner = linked.revision.code.select(BodyIndex::new(0)).clone();
    let survivor = linked.revision.code.select(BodyIndex::new(1)).clone();
    let id = linked.revision.image_id();
    drop(linked);
    let (queue, receiver) = Queue::channel(1);
    let clock = queue.published.clone();
    let backend = UnitCompiler(AtomicUsize::new(1), Mutex::default());
    let changes = Changes::prepare(
        2,
        ChangedFacts::default(),
        vec![Some(empty()); 2],
        (id, &[owner.clone(), survivor.clone()], &bindings(2)),
        None,
        &cancel,
    )
    .unwrap();
    let tier = JitCache::initial(Some(queue), changes, &cancel).unwrap();
    let run = |tier: &JitCache, index| {
        for _ in 0..COLD {
            tier.sample(index);
        }
        receiver.try_recv().unwrap().run(&backend, &clock);
    };
    run(&tier, 0);
    let changes = Changes::prepare(
        2,
        replaced(id, [0]),
        vec![],
        (id + 1, &[], &[]),
        None,
        &cancel,
    )
    .unwrap();
    let mut next = tier.successor(tier.queue.clone());
    let mut commit = next.stage(&tier, &changes, &cancel).unwrap().unwrap();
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
    assert_eq!(held.cutoff(), next.epoch());
    drop(owner);
    run(&next, 1);
    assert!(next.epoch() > held.cutoff());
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
    let linked = Published::link(verify(calling_product(i32_constant(1), false)), &cancel).unwrap();
    let owner_unit = linked.revision.code.select(BodyIndex::new(0)).clone();
    let changes = Changes::prepare(
        1,
        ChangedFacts::default(),
        vec![Some(empty())],
        (
            linked.revision.image_id(),
            std::slice::from_ref(&owner_unit),
            &bindings(1),
        ),
        None,
        &cancel,
    )
    .unwrap();
    drop(linked);
    let tier = JitCache::initial(Some(queue), changes, &cancel).unwrap();
    let escaped = tier.state.read().body(0).unwrap().clone();
    let changes = Changes::prepare(
        1,
        replaced(escaped.id.image, [0]),
        vec![Some(empty())],
        (1, &[], &bindings(1)),
        None,
        &cancel,
    )
    .unwrap();
    let next = tier.successor(tier.queue.clone());
    let mut commit = next.stage(&tier, &changes, &cancel).unwrap().unwrap();
    commit.switch();
    commit.finish();
    drop(tier);
    let cold = next.capture(next.epoch());
    let compiler = UnitCompiler(AtomicUsize::new(1), Mutex::default());
    for _ in 0..COLD {
        next.sample_body(&escaped, Some(&cold), true);
    }
    receiver.try_recv().unwrap().run(&compiler, &clock);
    assert!(cold.machine(escaped.id).is_none());
    let current = next.capture(next.epoch());
    assert!(current.machine(escaped.id).is_some());
    assert_eq!(
        (next.stats().entries, next.stats().detached_entries),
        (0, 1)
    );
    assert!(next.image(0, current.cutoff()).is_none());
    let owner = compiler.1.lock().unwrap()[0].clone();
    assert!(owner.upgrade().is_some());
    drop(escaped);
    drop(owner_unit);
    next.cursor.reclaim(
        &next.state,
        &current.snapshot,
        current.snapshot.body(0).unwrap(),
        &clock,
    );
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
fn proof_storage_can_exceed_the_budget_without_disqualifying_a_smaller_job() {
    let (queue, receiver) = Queue::channel(1);
    let mut bodies = vec![Some(empty()); 129];
    let mut proof = empty();
    proof.ssa.origin = Some(128);
    bodies[128] = Some(proof);
    let mut tier = JitCache::new(queue, bodies);
    let backend = UnitCompiler(AtomicUsize::new(1), Mutex::default());
    let run = |tier: &JitCache, index| {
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
    // Room for one identical unit without an extra proof or reverse edge.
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
    let tier = JitCache::new(queue, (0..=QUEUE).map(|_| Some(empty())).collect());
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
