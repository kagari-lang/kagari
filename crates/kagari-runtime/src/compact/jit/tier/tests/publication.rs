use super::*;
use crate::compact::jit::validate;
use kagari_exec::jit::origins::{
    Function as MachineFunction, Part, ReturnSite, StackMap, Transition,
};

impl JitCache {
    /// Simulate an empty optional cache without changing the program.
    pub(crate) fn clear_optional_entries(&self) {
        let clock = &self.queue.as_ref().unwrap().published;
        let current = self.cursor.current.lock().unwrap();
        assert_eq!(current.as_ptr(), Arc::as_ptr(&self.state));
        let prior = self.state.read();
        let mut snapshot = (*prior).clone();
        snapshot.index = Entries::default();
        snapshot.exports = None;
        for body in snapshot
            .inputs
            .iter()
            .flatten()
            .chain(snapshot.detached.values())
        {
            body.sample.retry(Retry::Ready);
        }
        let generation = clock.load(Ordering::Relaxed).checked_add(1).unwrap();
        snapshot.cutoff = generation;
        *self.state.latest.lock().unwrap() = Arc::new(snapshot);
        clock.store(generation, Ordering::Release);
        drop(current);
    }
}

#[test]
fn busy_and_retired_cursors_do_not_consume_queue_capacity() {
    let (queue, receiver) = Queue::channel(1);
    let clock = queue.published.clone();
    let waiting = queue.waiting.clone();
    let tier = JitCache::new(queue, vec![Some(empty())]);
    let cancel = CancellationToken::default();
    let changes = Changes::prepare(
        1,
        ChangedFacts::default(),
        vec![],
        (1, &[], &[]),
        None,
        &cancel,
    )
    .unwrap();
    let next = tier.successor(tier.queue.clone());
    let mut commit = next.stage(&tier, &changes, &cancel).unwrap().unwrap();
    let probe = |cache: &JitCache| {
        for _ in 0..2 * COLD {
            cache.sample(0);
        }
    };
    probe(&tier);
    assert_eq!(waiting.load(Ordering::Relaxed), 0);
    commit.switch();
    commit.finish();
    probe(&tier);
    assert_eq!(waiting.load(Ordering::Relaxed), 0);
    // A retired actor must not win every final sample.
    let shared = next.state.read().body(0).unwrap().clone();
    shared.sample.count.store(LOOP, Ordering::Relaxed);
    for _ in 0..3 {
        next.sample(0);
        for _ in 1..LOOP {
            tier.sample(0);
        }
    }
    assert_eq!(waiting.load(Ordering::Relaxed), 1);
    let backend = UnitCompiler(AtomicUsize::new(1), Mutex::default());
    receiver.try_recv().unwrap().run(&backend, &clock);
    assert!(tier.image(0, tier.epoch()).is_none());
    assert!(next.image(0, next.epoch()).is_some());
    let left = next.capture(next.epoch());
    let right = next.capture(next.epoch());
    let id = left.snapshot.body(0).unwrap().id;
    let batch = &left.machine(id).unwrap().0.batch;
    let owners = Arc::strong_count(batch);
    for view in [&left, &right] {
        assert!(Arc::ptr_eq(batch, &view.machine(id).unwrap().0.batch));
        assert_eq!(Arc::strong_count(batch), owners);
    }
}

#[test]
fn bounded_pressure_pass_crosses_live_prefix_and_refunds_after_the_last_reader() {
    for overflow in [false, true] {
        let cancel = CancellationToken::default();
        let linked =
            Published::link(verify(calling_product(i32_constant(1), false)), &cancel).unwrap();
        let prefix = linked.revision.code.select(BodyIndex::new(0)).clone();
        let last = linked.revision.code.select(BodyIndex::new(1)).clone();
        let id = linked.revision.image_id();
        drop(linked);
        let (queue, receiver) = Queue::channel(1);
        let clock = queue.published.clone();
        let backend = UnitCompiler(AtomicUsize::new(1), Mutex::default());
        let mut owners = vec![prefix.clone(); 66];
        owners[64] = last.clone();
        let changes = Changes::prepare(
            66,
            ChangedFacts::default(),
            vec![Some(empty()); 66],
            (id, &owners, &bindings(66)),
            None,
            &cancel,
        )
        .unwrap();
        drop(owners);
        let tier = JitCache::initial(Some(queue), changes, &cancel).unwrap();
        let run = |tier: &JitCache, index| {
            for _ in 0..COLD {
                tier.sample(index);
            }
            receiver.try_recv().unwrap().run(&backend, &clock);
        };
        run(&tier, 64);
        let edit = Changes::prepare(
            66,
            replaced(id, 0..65),
            vec![],
            (id + 1, &[], &[]),
            None,
            &cancel,
        )
        .unwrap();
        let mut next = tier.successor(tier.queue.clone());
        let mut commit = next.stage(&tier, &edit, &cancel).unwrap().unwrap();
        commit.switch();
        commit.finish();
        next.limit(|state| state.text_limit = 4);
        drop(tier);
        let held = next.capture(next.epoch());
        assert_eq!(held.snapshot.detached.size(), 65);
        let live = &next.cursor.live;
        let tables = live.tables.load(Ordering::Relaxed);
        assert!(tables > 0);
        drop(last);
        if overflow {
            clock.store(u64::MAX, Ordering::Release);
        }
        run(&next, 65);
        assert_eq!(next.stats().detached_entries, 1);
        run(&next, 65);
        assert_eq!(backend.0.load(Ordering::Relaxed), 2);
        assert_eq!(live.tables.load(Ordering::Relaxed), tables);
        assert_eq!(live.text.load(Ordering::Relaxed), 4);
        if overflow {
            assert_eq!(next.epoch(), u64::MAX);
            assert_eq!(next.stats().detached_entries, 1);
            assert_eq!(next.state.read().cutoff, held.cutoff());
            continue;
        }
        assert_eq!(next.stats().detached_entries, 0);
        assert_eq!(next.epoch(), held.cutoff() + 1);
        drop(held);
        assert_eq!(live.tables.load(Ordering::Relaxed), 0);
        assert_eq!(live.text.load(Ordering::Relaxed), 0);
        run(&next, 65);
        assert!(next.image(65, next.epoch()).is_some());
        assert_eq!(backend.0.load(Ordering::Relaxed), 3);
    }
}

fn machine_function(start: usize, body: u32, transition: Transition) -> MachineFunction {
    MachineFunction {
        start,
        bytes: 4,
        body,
        runtime_body: body,
        part: Part::Core,
        returns: Box::new([ReturnSite {
            offset: 4,
            transition,
            map: if matches!(transition, Transition::Private(_)) {
                StackMap::encode(&[0, 8], &mut Vec::new()).unwrap()
            } else {
                StackMap::EMPTY
            },
        }]),
        frame_span: 32,
        tail_slot: Some(16),
        wide_roots: Box::default(),
        faults: Box::default(),
        positions: Box::default(),
    }
}

#[test]
fn installation_requires_exact_maps_even_for_zero_roots() {
    let check = |function: MachineFunction| {
        let mut input = empty();
        input.ssa.origin = Some(7);
        // SAFETY: only exercise metadata validation; these synthetic machine
        // addresses and intentionally malformed maps are never executed.
        let image = unsafe {
            JitImage::new(vec![Some(JitEntry::new(unit, 16384, 4))], Arc::new(Code))
                .with_functions(vec![function])
        };
        validate(&image, &[Some(input)], 1, 1, &CancellationToken::default())
    };
    let site = |transition| {
        let mut f = machine_function(100, 0, transition);
        f.runtime_body = 7;
        f
    };
    for transition in [
        Transition::Adapter,
        Transition::Private(1),
        Transition::Call(2),
        Transition::Effect(3),
    ] {
        if !matches!(transition, Transition::Private(_)) {
            let mut duplicate = site(transition);
            duplicate.returns[0].map = StackMap::encode(&[0], &mut vec![]).unwrap();
            assert_eq!(check(duplicate), Err(JitPreparationError::InvalidImage));
        }
        let mut missing = site(transition);
        missing.returns[0].map = StackMap::NONE;
        assert_eq!(check(missing), Err(JitPreparationError::InvalidImage));
        let mut empty = site(transition);
        empty.returns[0].map = StackMap::EMPTY;
        empty.tail_slot = None;
        empty.frame_span = 0;
        assert_eq!(check(empty), Ok(()));
    }
    for transition in [Transition::Poll(4), Transition::ForLoopBackEdge(5)] {
        assert_eq!(
            check(site(transition)),
            Err(JitPreparationError::InvalidImage)
        );
        let mut poll = site(transition);
        poll.returns[0].map = StackMap::NONE;
        assert_eq!(check(poll), Ok(()));
    }
    let private = || site(Transition::Private(0));
    let wide = || {
        let mut mixed = private();
        mixed.bytes = 12;
        mixed.frame_span = 600 * 1024;
        let mut pool = vec![];
        let big = StackMap::encode(&[0, 8, 550 * 1024], &mut pool).unwrap();
        mixed.returns = Box::new([
            mixed.returns[0],
            ReturnSite {
                offset: 8,
                transition: Transition::Poll(1),
                map: StackMap::NONE,
            },
            ReturnSite {
                offset: 12,
                transition: Transition::Private(2),
                map: big,
            },
        ]);
        mixed.wide_roots = pool.into_boxed_slice();
        mixed
    };
    let mixed = wide();
    assert_eq!(mixed.wide_roots.as_ref(), [3, 0, 8, 550 * 1024]);
    assert!(
        mixed.returns[2]
            .map
            .offsets(&mixed.wide_roots)
            .unwrap()
            .eq([0, 8, 550 * 1024])
    );
    assert_eq!(check(mixed), Ok(()));
    let invalid = |edit: fn(&mut MachineFunction)| {
        let mut function = wide();
        edit(&mut function);
        assert_eq!(check(function), Err(JitPreparationError::InvalidImage));
    };
    invalid(|f| f.runtime_body = f.body);
    invalid(|f| f.start = usize::MAX - 2);
    invalid(|f| f.returns[0].offset = 0);
    invalid(|f| f.returns[2].offset = 13);
    invalid(|f| f.wide_roots[0] = u32::MAX);
    invalid(|f| f.wide_roots[1] = 8);
    invalid(|f| f.wide_roots[1] = 24);
    invalid(|f| f.frame_span = 31);
    invalid(|f| f.wide_roots[1] = 1);
    invalid(|f| f.wide_roots[3] = f.frame_span);
    invalid(|f| f.tail_slot = Some(8));
    invalid(|f| f.tail_slot = Some(31));
    invalid(|f| f.tail_slot = Some(f.frame_span));
    invalid(|f| f.returns[1].offset = f.returns[0].offset);
    invalid(|f| f.returns = Box::default());
    invalid(|f| f.wide_roots = Box::default());
    invalid(|f| f.returns[0].map = f.returns[2].map);
    assert_eq!(size_of::<StackMap>(), 4);
    let mut pool = vec![];
    let small = StackMap::encode(&[0, 30 * 8], &mut pool).unwrap();
    assert!(pool.is_empty());
    assert!(small.offsets(&pool).unwrap().eq([0, 240]));
    assert!(StackMap::encode(&[31 * 8], &mut pool).is_some());
    assert_eq!(pool, [1, 248]);
    for bad in [&[8, 8], &[8, 0], &[0, 1]] {
        assert!(StackMap::encode(bad, &mut pool).is_none());
    }
}

#[test]
fn frozen_return_sites_distinguish_rebound_and_recycled_body_addresses() {
    let cancel = CancellationToken::default();
    let linked = Published::link(verify(calling_product(i32_constant(1), false)), &cancel).unwrap();
    let owner = linked.revision.code.select(BodyIndex::new(0)).clone();
    let image = |starts: [usize; 2]| {
        let mut general = machine_function(starts[0], 0, Transition::Adapter);
        general.part = Part::Adapter;
        let current = machine_function(starts[1], 0, Transition::Private(7));
        // SAFETY: synthetic disjoint extents used only for PC lookup, never
        // as executable addresses. Both static entry points return Unit.
        unsafe {
            let entry = JitEntry::new(unit, 16384, 4).with_current(unit, 16384, 4, true);
            JitImage::new(vec![Some(entry)], Arc::new(Code)).with_functions(vec![current, general])
        }
    };
    let changes = |group, retired, starts| {
        Changes::prepare(
            1,
            retired,
            vec![Some(empty())],
            (group, std::slice::from_ref(&owner), &bindings(1)),
            Some((image(starts), 1)),
            &cancel,
        )
        .unwrap()
    };
    let initial = changes(1, ChangedFacts::default(), [100, 500]);
    let tier = JitCache::initial(None, initial, &cancel).unwrap();
    let old = tier.capture(0);
    let root = old.snapshot.body(0).unwrap();
    let next = tier.successor(None);
    let edit = changes(2, replaced(1, [0]), [104, 300]);
    let mut commit = next.stage(&tier, &edit, &cancel).unwrap().unwrap();
    commit.switch();
    commit.finish();
    let mut snapshot = (*next.state.read()).clone();
    let rebound = Arc::new(CompileResult::new(image([200, 400]), Box::new([0]), 1));
    snapshot.install_rebound(root, &rebound, &cancel).unwrap();
    snapshot.cutoff = 1;
    let view = NativeView {
        observed: 1,
        snapshot: Arc::new(snapshot),
    };
    let (general, active, rebound) = view.machine(root.id).unwrap();
    assert!(!active);
    let current = view.snapshot.current(0).unwrap();
    for (code, starts) in [
        (general, [100, 500]),
        (current, [104, 300]),
        (rebound.unwrap(), [200, 400]),
    ] {
        for start in starts {
            let pc = start + 4;
            let image = &code.batch.image;
            let (function, transition) = image.return_site(pc).unwrap();
            assert_eq!(function.start, start);
            assert_eq!(
                transition.transition,
                if start == starts[0] {
                    Transition::Adapter
                } else {
                    Transition::Private(7)
                }
            );
            assert_eq!(function.tail_slot, Some(16));
            assert!(image.return_site(pc - 1).is_none());
            assert!(image.return_site(0).is_none());
            for other in [104, 108, 204, 304, 404, 504] {
                assert_eq!(
                    image.return_site(other).is_some(),
                    starts.contains(&(other - 4))
                );
            }
        }
    }
    let retained = &old.snapshot.current(0).unwrap().batch.image;
    assert!(retained.return_site(104).is_some());
    assert!(retained.return_site(108).is_none());
    // Even an identical numerical PC in two synthetic images is local to
    // its selected owner. Nested selection cannot change the outer lookup.
    let nested = image([500, 700]);
    assert_eq!(
        nested.return_site(504).unwrap().1.transition,
        Transition::Adapter
    );
    assert_eq!(
        retained.return_site(504).unwrap().1.transition,
        Transition::Private(7)
    );
}

#[derive(Debug)]
struct StackTable([u32; 2]);

impl NativeCodeOwner for StackTable {}

#[test]
fn shared_stack_table_is_charged_until_both_siblings_and_views_release_it() {
    let cancel = CancellationToken::default();
    let (queue, _) = Queue::channel(1);
    let mut tier = JitCache::new(queue, vec![Some(empty()); 2]);
    let owner = Arc::new(StackTable([16384; 2]));
    let weak_owner = Arc::downgrade(&owner);
    let stack_bytes = size_of_val(&owner.0);
    // SAFETY: both static Unit returns have no private edges. The image
    // owns the immutable bounds for their entire lifetime.
    let image = unsafe {
        let entries = owner
            .0
            .map(|peak| Some(JitEntry::new(unit, peak as usize, 4)));
        JitImage::new(entries.into(), owner)
    };
    let baseline = image.table_bytes();
    // SAFETY: the exact two-word allocation is pinned by the image owner.
    // Synthetic disjoint PCs are used for lookup only, never execution.
    let image = unsafe {
        image.with_stack_checks(stack_bytes).with_functions(vec![
            machine_function(100, 0, Transition::Call(0)),
            machine_function(300, 1, Transition::Private(0)),
        ])
    };
    let metadata = 2 * (size_of::<MachineFunction>() + size_of::<ReturnSite>());
    assert_eq!(image.table_bytes(), baseline + stack_bytes + metadata);
    let tables = image.table_bytes() + size_of::<CompileResult>() + size_of::<[u32; 2]>();
    let mut batch = CompileResult::new(image, Box::new([0, 1]), 1);
    tier.limit(|state| state.table_limit = tables - 1);
    assert_eq!(
        batch.charge(&tier.cursor.live, &tier.state),
        Err("tiered table budget reached")
    );
    assert_eq!(tier.cursor.live.tables.load(Ordering::Relaxed), 0);
    assert_eq!(tier.cursor.live.text.load(Ordering::Relaxed), 0);
    tier.limit(|state| state.table_limit = tables);
    let live = &tier.cursor.live;
    batch.charge(live, &tier.state).unwrap();
    assert_eq!(live.tables.load(Ordering::Relaxed), tables);
    let batch = Arc::new(batch);
    let mut snapshot = (*tier.state.read()).clone();
    snapshot.install(&batch, &[], &cancel).unwrap();
    drop(batch);
    snapshot.cutoff = 1;
    let capture = |snapshot: &JitSnapshot| NativeView {
        observed: 1,
        snapshot: Arc::new(snapshot.clone()),
    };
    let old = capture(&snapshot);
    assert_eq!(
        snapshot.table_bytes(),
        tables + snapshot.index.directory_bytes()
    );
    snapshot
        .invalidate(&replaced(0, [0]), false, &cancel)
        .unwrap();
    assert_eq!(snapshot.index.batches(), 1);
    assert!(snapshot.current(1).is_some());
    assert_eq!(live.text.load(Ordering::Relaxed), 8);
    let sibling = capture(&snapshot);
    snapshot
        .invalidate(&replaced(0, [1]), false, &cancel)
        .unwrap();
    assert_eq!(snapshot.index.batches(), 0);
    assert!(capture(&snapshot).snapshot.current(1).is_none());
    assert_eq!(
        old.snapshot
            .current(0)
            .unwrap()
            .batch
            .image
            .return_site(104)
            .unwrap()
            .1
            .transition,
        Transition::Call(0)
    );
    drop(old);
    let (function, site) = sibling
        .snapshot
        .current(1)
        .unwrap()
        .batch
        .image
        .return_site(304)
        .unwrap();
    assert_eq!(site.transition, Transition::Private(0));
    assert!(site.map.offsets(&function.wide_roots).unwrap().eq([0, 8]));
    assert_eq!(live.tables.load(Ordering::Relaxed), tables);
    assert_eq!(live.text.load(Ordering::Relaxed), 8);
    assert!(weak_owner.upgrade().is_some());
    drop(sibling);
    assert!(weak_owner.upgrade().is_none());
    assert_eq!(live.tables.load(Ordering::Relaxed), 0);
    assert_eq!(live.text.load(Ordering::Relaxed), 0);
}

#[test]
fn eager_foreground_does_not_exempt_worker_directory_growth() {
    let (queue, receiver) = Queue::channel(1);
    let cancel = CancellationToken::default();
    let compiler = UnitCompiler(AtomicUsize::new(1), Mutex::default());
    // SAFETY: static Unit return with a conservative extra dependency.
    let image = unsafe {
        let entry = JitEntry::new(unit, 16384, 4)
            .with_current(unit, 16384, 4, false)
            .with_assumptions(Box::new([Assumption::Binding(1)]));
        JitImage::new(vec![Some(entry), None], Arc::new(Code))
    };
    let initial = Changes::prepare(
        2,
        ChangedFacts::default(),
        vec![Some(empty()); 2],
        (0, &[], &bindings(2)),
        Some((image, 2)),
        &cancel,
    )
    .unwrap();
    let tier = JitCache::initial(Some(queue), initial, &cancel).unwrap();
    let edit = Changes::prepare(2, replaced(0, [1]), vec![], (1, &[], &[]), None, &cancel).unwrap();
    let mut next = tier.successor(tier.queue.clone());
    let mut commit = next.stage(&tier, &edit, &cancel).unwrap().unwrap();
    commit.switch();
    commit.finish();
    let image = compiler.prepare(&[Some(empty())], 1, &cancel).unwrap();
    let limit = CompileResult::new(image, Box::new([0]), 1).table_bytes();
    next.limit(|state| state.table_limit = limit);
    assert_eq!(next.state.read().directory_bytes(&next.state), 0);
    for _ in 0..COLD {
        next.sample(0);
    }
    receiver
        .try_recv()
        .unwrap()
        .run(&compiler, &next.queue.as_ref().unwrap().published);
    assert_eq!(
        next.stats().first_error.as_deref(),
        Some("tiered table budget reached")
    );
    assert_eq!(next.epoch(), 0);
    assert_eq!(next.cursor.live.tables.load(Ordering::Relaxed), 0);
    assert!(next.image(0, 0).is_none());
    assert!(tier.image(0, 0).is_some());
}

#[derive(Debug)]
struct CheckRelease(Weak<Cursor>);

impl NativeCodeOwner for CheckRelease {}

impl Drop for CheckRelease {
    fn drop(&mut self) {
        if let Some(cursor) = self.0.upgrade() {
            assert!(
                cursor.current.try_lock().is_ok(),
                "released native code under writer lock"
            );
        }
    }
}

struct Pair(Weak<Cursor>, AtomicUsize);

unsafe extern "C" fn call_unit(ctx: *mut JitVmCtx, _: *const u64, out: *mut u64) -> i32 {
    // SAFETY: the checked site passes no arguments and returns Unit.
    unsafe {
        let status = ((*ctx).call)((*ctx).runtime, 0, std::ptr::null(), out);
        if status == JIT_STATUS_OK {
            (*ctx).return_pc = 2;
        }
        status
    }
}

fn pair() -> JitBody {
    let mut caller = caller_loop();
    caller.blocks[0].terminator = ScalarTerminator::Return {
        pc: 2,
        value: JitSlot::Empty,
    };
    caller
}

// SAFETY: only the verified Unit call followed by a Unit return is accepted.
unsafe impl JitPreparation for Pair {
    fn prepare(
        &self,
        bodies: &[Option<JitBody>],
        _target_end: usize,
        _: &CancellationToken,
    ) -> Result<JitImage, JitPreparationError> {
        let paired = bodies.get(1).is_some_and(Option::is_some);
        assert_eq!(bodies, [Some(pair()), paired.then(empty)]);
        self.1.fetch_add(1, Ordering::Relaxed);
        // SAFETY: both implementations use the same checked call. The
        // optimized one conservatively assumes the private input.
        Ok(unsafe {
            let mut entry = JitEntry::new(call_unit, 16384, 4);
            if paired {
                entry = entry
                    .with_current(call_unit, 16384, 4, false)
                    .with_assumptions(Box::new([Assumption::Binding(1)]));
            }
            JitImage::new(
                vec![Some(entry), None],
                Arc::new(CheckRelease(self.0.clone())),
            )
        })
    }
}

#[test]
fn pressure_unblocks_replacement_of_a_charged_invalidated_root() {
    for headroom in [0, 2] {
        let (queue, receiver) = Queue::channel(1);
        let clock = queue.published.clone();
        let mut tier = JitCache::new(queue, vec![Some(pair()), Some(empty())]);
        tier.limit(|state| state.text_limit = 8 + headroom);
        let compiler = Pair(Arc::downgrade(&tier.cursor), AtomicUsize::default());
        let request = || {
            let view = tier.capture(tier.epoch());
            for _ in 0..COLD {
                tier.sample_body(view.snapshot.body(0).unwrap(), Some(&view), false);
            }
            receiver.try_recv().unwrap().run(&compiler, &clock);
        };
        request();
        let reader = tier.capture(tier.epoch());
        let mut next = (*reader.snapshot).clone();
        let mut changes = ChangedFacts::default();
        changes
            .facts
            .insert(Dependency::Binding(FunctionRef::new(1)));
        next.invalidate(&changes, true, &CancellationToken::default())
            .unwrap();
        next.body(0)
            .unwrap()
            .sample
            .count
            .store(LOOP, Ordering::Relaxed);
        *tier.state.latest.lock().unwrap() = Arc::new(next);
        for _ in 0..5 {
            request();
        }
        assert!(reader.snapshot.current(0).is_some());
        assert_eq!(tier.cursor.live.text.load(Ordering::Relaxed), 8);
        drop(reader);
        assert_eq!(tier.cursor.live.text.load(Ordering::Relaxed), 0);
        request();
        assert!(tier.image(0, tier.epoch()).is_some());
        assert_eq!(tier.stats().code_bytes, 8);
    }
}

#[test]
fn positive_headroom_retries_a_full_private_group_after_reader_refund() {
    let (queue, receiver) = Queue::channel(1);
    let clock = queue.published.clone();
    let mut tier = JitCache::new(queue, vec![Some(pair()), Some(empty())]);
    let compiler = Pair(Arc::downgrade(&tier.cursor), AtomicUsize::default());
    let cancel = CancellationToken::default();
    let original = compiler
        .prepare(&[Some(pair()), Some(empty())], 2, &cancel)
        .unwrap();
    tier.limit(|state| state.text_limit = original.code_bytes() + 2);
    let batch = Arc::new(CompileResult::new(original, Box::new([0, 1]), 0));
    let mut snapshot = (*tier.state.read()).clone();
    snapshot.install(&batch, &[], &cancel).unwrap();
    let mut changes = ChangedFacts::default();
    changes
        .facts
        .insert(Dependency::Binding(FunctionRef::new(1)));
    snapshot.invalidate(&changes, false, &cancel).unwrap();
    let root = snapshot.body(0).unwrap();
    assert!(snapshot.general(root).is_some());
    assert!(snapshot.current(0).is_none());
    root.sample.count.store(LOOP, Ordering::Relaxed);
    *tier.state.latest.lock().unwrap() = Arc::new(snapshot);
    let owner = UnitCompiler(AtomicUsize::new(1), Mutex::default());
    let image = owner.prepare(&[Some(empty())], 1, &cancel).unwrap();
    let mut held = CompileResult::new(image, Box::new([0]), 1);
    held.charge(&tier.cursor.live, &tier.state).unwrap();
    let request = || {
        let view = tier.capture(tier.epoch());
        for _ in 0..LOOP {
            tier.sample_body(view.snapshot.body(0).unwrap(), Some(&view), false);
        }
        receiver.try_recv().unwrap().run(&compiler, &clock);
    };
    request();
    request();
    assert_eq!(compiler.1.load(Ordering::Relaxed), 2);
    assert_eq!(tier.epoch(), 0);
    drop(held);
    request();
    assert_eq!(compiler.1.load(Ordering::Relaxed), 3);
    assert!(tier.image(0, tier.epoch()).is_some());
}

#[test]
fn a_cold_group_can_fit_its_root_without_waiting_for_a_live_sibling() {
    let (queue, receiver) = Queue::channel(1);
    let clock = queue.published.clone();
    let mut tier = JitCache::new(queue, vec![Some(pair()), Some(empty()), Some(empty())]);
    tier.limit(|state| state.text_limit = 8);
    let compiler = Pair(Arc::downgrade(&tier.cursor), AtomicUsize::default());
    let run = |index, backend: &dyn JitPreparation| {
        for _ in 0..COLD {
            tier.sample(index);
        }
        receiver.try_recv().unwrap().run(backend, &clock);
    };
    run(2, &UnitCompiler(AtomicUsize::new(1), Mutex::default()));
    run(0, &compiler);
    assert_eq!(tier.epoch(), 1);
    assert!(tier.image(0, 1).is_none());
    run(0, &compiler);
    assert_eq!(compiler.1.load(Ordering::Relaxed), 2);
    assert_eq!(tier.epoch(), 2);
    assert!(tier.image(2, 2).is_some() && tier.image(0, 2).is_some());
    assert_eq!(tier.stats().code_bytes, 8);
}

#[test]
fn cold_context_survives_temporary_pressure_from_a_previous_view() {
    let (queue, receiver) = Queue::channel(1);
    let clock = queue.published.clone();
    let mut tier = JitCache::new(queue, vec![Some(pair()), Some(empty())]);
    tier.limit(|state| state.text_limit = 8);
    let compiler = Pair(Arc::downgrade(&tier.cursor), AtomicUsize::default());
    let image = UnitCompiler(AtomicUsize::new(1), Mutex::default())
        .prepare(&[Some(empty())], 1, &CancellationToken::default())
        .unwrap();
    let mut held = CompileResult::new(image, Box::new([0]), 1);
    held.charge(&tier.cursor.live, &tier.state).unwrap();
    let request = || {
        for _ in 0..COLD {
            tier.sample(0);
        }
        receiver.try_recv().unwrap().run(&compiler, &clock);
    };
    request();
    request();
    assert_eq!(tier.epoch(), 0);
    drop(held);
    request();
    assert_eq!(tier.stats().code_bytes, 8);
    assert_eq!(compiler.1.load(Ordering::Relaxed), 2);
}

#[test]
fn cold_retirements_cannot_outrun_cleanup_with_two_alternating_readers() {
    const WIDTH: usize = 512;
    let cancel = CancellationToken::default();
    let mut snapshot = JitSnapshot::default();
    let mut readers = [None, None];
    for image in 0..23 {
        let linked =
            Published::link(verify(calling_product(i32_constant(1), false)), &cancel).unwrap();
        let unit = linked.revision.code.select(BodyIndex::new(0)).clone();
        let changes = if image == 0 {
            ChangedFacts::default()
        } else {
            replaced(image - 1, 0..WIDTH as u32)
        };
        let edit = Changes::prepare(
            WIDTH,
            changes,
            vec![Some(empty()); WIDTH],
            (image, &vec![unit.clone(); WIDTH], &bindings(WIDTH)),
            None,
            &cancel,
        )
        .unwrap();
        snapshot = edit.apply(snapshot, &cancel).unwrap().0;
        readers[image as usize % 2] = Some(unit);
        assert!(
            snapshot.detached.size() <= 4 * WIDTH,
            "image {image}, {} projections",
            snapshot.detached.size()
        );
        assert_eq!(snapshot.index.batches(), 0);
    }
}

#[test]
fn a_second_eager_recovery_can_reuse_the_first_workers_budget() {
    let (queue, receiver) = Queue::channel(1);
    let clock = queue.published.clone();
    let mut tier = JitCache::new(queue, vec![Some(pair()), Some(empty())]);
    tier.limit(|state| {
        state.text_limit = 8;
        state.eager = true;
    });
    let compiler = Pair(Arc::downgrade(&tier.cursor), AtomicUsize::default());
    let cancel = CancellationToken::default();
    let image = compiler
        .prepare(&[Some(pair()), Some(empty())], 2, &cancel)
        .unwrap();
    let original = Arc::new(CompileResult::new(image, Box::new([0, 1]), 0));
    let mut snapshot = (*tier.state.read()).clone();
    snapshot.install(&original, &[], &cancel).unwrap();
    *tier.state.latest.lock().unwrap() = Arc::new(snapshot);
    let mut changes = ChangedFacts::default();
    changes
        .facts
        .insert(Dependency::Binding(FunctionRef::new(1)));
    for pass in 1..=2 {
        let mut next = (*tier.state.read()).clone();
        let reset = next.invalidate(&changes, false, &cancel).unwrap();
        let root = next.body(0).unwrap();
        assert_eq!(reset.active.len(), 1);
        assert!(Arc::ptr_eq(&next.general(root).unwrap().batch, &original));
        root.sample.count.store(LOOP, Ordering::Relaxed);
        *tier.state.latest.lock().unwrap() = Arc::new(next);
        for _ in 0..LOOP {
            tier.sample(0);
        }
        receiver.try_recv().unwrap().run(&compiler, &clock);
        assert_eq!(tier.epoch(), pass);
        assert_eq!(tier.cursor.live.text.load(Ordering::Relaxed), 8);
    }
}

#[test]
fn a_temporary_projection_cut_reopens_without_revoking_the_checked_caller() {
    let (queue, receiver) = Queue::channel(1);
    let clock = queue.published.clone();
    let mut child = empty();
    child.slots.resize(RECOVERY_WORK, ValueType::I32);
    let tier = JitCache::new(queue, vec![Some(pair()), Some(child.clone())]);
    let compiler = Pair(Arc::downgrade(&tier.cursor), AtomicUsize::default());
    let demand = |tier: &JitCache| {
        let view = tier.capture(tier.epoch());
        for _ in 0..COLD {
            tier.sample_body(view.snapshot.body(0).unwrap(), Some(&view), false);
        }
        receiver.try_recv().ok()
    };
    demand(&tier).unwrap().run(&compiler, &clock);
    assert!(demand(&tier).is_none());
    let first = tier.image(0, tier.epoch()).unwrap();
    assert_eq!(first.text, 4);
    let (limited_queue, limited_rx) = Queue::channel(1);
    let mut limited = JitCache::new(limited_queue, vec![Some(pair()), Some(child)]);
    limited.limit(|state| state.table_limit = tier.stats().table_bytes - 1);
    for _ in 0..COLD {
        limited.sample(0);
    }
    limited_rx.try_recv().unwrap().run(
        &Pair(Arc::downgrade(&limited.cursor), AtomicUsize::default()),
        &limited.queue.as_ref().unwrap().published,
    );
    assert_eq!(limited.epoch(), 0);
    assert!(
        limited
            .stats()
            .first_error
            .unwrap()
            .contains("table budget")
    );
    let cancel = CancellationToken::default();
    let changes = Changes::prepare(
        2,
        replaced(0, [1]),
        vec![None, Some(empty())],
        (1, &[], &bindings(2)),
        None,
        &cancel,
    )
    .unwrap();
    let mut tight = tier.successor(tier.queue.clone());
    let mut commit = tight.stage(&tier, &changes, &cancel).unwrap().unwrap();
    commit.switch();
    commit.finish();
    tight.limit(|state| state.text_limit = 8);
    demand(&tight).unwrap().run(&compiler, &clock);
    assert!(
        demand(&tight).is_none(),
        "no worker spin while valid code occupies the budget"
    );
    assert!(Arc::ptr_eq(&tight.image(0, tight.epoch()).unwrap(), &first));
    let next = tight.successor(tight.queue.clone());
    let other = Changes::prepare(
        2,
        ChangedFacts::default(),
        vec![],
        (2, &[], &[]),
        None,
        &cancel,
    )
    .unwrap();
    let mut commit = next.stage(&tight, &other, &cancel).unwrap().unwrap();
    commit.switch();
    commit.finish();
    assert!(Arc::ptr_eq(&next.image(0, next.epoch()).unwrap(), &first));
    demand(&next)
        .expect("retry after restoring a small target")
        .run(&compiler, &clock);
    assert_eq!(next.image(0, next.epoch()).unwrap().text, 8);
    assert!(demand(&next).is_none());
    assert!(Arc::ptr_eq(&tier.image(0, tier.epoch()).unwrap(), &first));
}

#[test]
fn a_cold_group_sweeps_retired_code_before_splitting() {
    let cancel = CancellationToken::default();
    let linked = Published::link(verify(calling_product(i32_constant(1), false)), &cancel).unwrap();
    let unit = linked.revision.code.select(BodyIndex::new(0)).clone();
    let (queue, receiver) = Queue::channel(1);
    let clock = queue.published.clone();
    let initial = Changes::prepare(
        3,
        ChangedFacts::default(),
        vec![Some(pair()), Some(empty()), Some(empty())],
        (0, &[unit.clone(), unit.clone(), unit], &bindings(3)),
        None,
        &cancel,
    )
    .unwrap();
    let tier = JitCache::initial(Some(queue), initial, &cancel).unwrap();
    let run = |tier: &JitCache, i, backend: &dyn JitPreparation| {
        for _ in 0..COLD {
            tier.sample(i);
        }
        receiver.try_recv().unwrap().run(backend, &clock);
    };
    run(
        &tier,
        2,
        &UnitCompiler(AtomicUsize::new(1), Mutex::default()),
    );
    let edit = Changes::prepare(3, replaced(0, [2]), vec![], (1, &[], &[]), None, &cancel).unwrap();
    let mut next = tier.successor(tier.queue.clone());
    let mut commit = next.stage(&tier, &edit, &cancel).unwrap().unwrap();
    commit.switch();
    commit.finish();
    next.limit(|s| s.text_limit = 8);
    drop((tier, linked));
    assert_eq!(next.stats().detached_entries, 1);
    let compiler = Pair(Arc::downgrade(&next.cursor), AtomicUsize::default());
    run(&next, 0, &compiler);
    assert_eq!(next.stats().code_bytes, 0);
    run(&next, 0, &compiler);
    assert_eq!(next.stats().code_bytes, 8);
}

struct CancelGroup;

// SAFETY: the cancelled attempt never supplies executable code.
unsafe impl JitPreparation for CancelGroup {
    fn prepare(
        &self,
        bodies: &[Option<JitBody>],
        _target_end: usize,
        _: &CancellationToken,
    ) -> Result<JitImage, JitPreparationError> {
        assert_eq!(bodies, [Some(pair()), Some(empty())]);
        Err(JitPreparationError::Cancelled)
    }
}

fn demand(
    tier: &JitCache,
    receiver: &Receiver<CompileRequest>,
    index: u32,
) -> Option<CompileRequest> {
    let view = tier.capture(tier.epoch());
    for _ in 0..COLD {
        tier.sample_body(view.snapshot.body(index).unwrap(), Some(&view), false);
    }
    receiver.try_recv().ok()
}

fn replace_leaf(tier: &JitCache, index: u32) -> JitCache {
    let cancel = CancellationToken::default();
    let n = index as usize + 1;
    let mut inputs = vec![None; n];
    inputs[n - 1] = Some(empty());
    let edit = Changes::prepare(
        n,
        replaced(0, [index]),
        inputs,
        (1, &[], &bindings(n)),
        None,
        &cancel,
    )
    .unwrap();
    let next = tier.successor(tier.queue.clone());
    let mut commit = next.stage(tier, &edit, &cancel).unwrap().unwrap();
    commit.switch();
    commit.finish();
    next
}

#[test]
fn a_declined_context_does_not_trim_the_next_revision() {
    #[derive(Clone, Copy)]
    enum Attempt {
        Queued,
        Declined,
        Installed,
    }

    for attempt in [Attempt::Queued, Attempt::Declined, Attempt::Installed] {
        let (queue, receiver) = Queue::channel(1);
        let clock = queue.published.clone();
        let tier = JitCache::new(queue, vec![Some(pair()), Some(empty())]);
        let compiler = Pair(Arc::downgrade(&tier.cursor), AtomicUsize::default());
        demand(&tier, &receiver, 0)
            .unwrap()
            .run(&ProjectionOnly::default(), &clock);
        assert_eq!(tier.epoch(), 0);
        let job = demand(&tier, &receiver, 0).unwrap();
        let queued = match attempt {
            Attempt::Queued => Some(job),
            Attempt::Installed => {
                job.run(&compiler, &clock);
                assert_eq!(tier.image(0, tier.epoch()).unwrap().text, 4);
                let snapshot = tier.state.read();
                let root = snapshot.body(0).unwrap();
                assert_eq!(root.sample.count.load(Ordering::Relaxed), SKIP);
                None
            }
            Attempt::Declined => {
                job.run(&ProjectionOnly::default(), &clock);
                assert_eq!(tier.epoch(), 0);
                None
            }
        };
        assert!(demand(&tier, &receiver, 0).is_none());
        let next = replace_leaf(&tier, 1);
        queued
            .or_else(|| demand(&next, &receiver, 0))
            .unwrap()
            .run(&compiler, &clock);
        assert_eq!(next.image(0, next.epoch()).unwrap().text, 8);
        assert!(demand(&next, &receiver, 0).is_none());
        if matches!(attempt, Attempt::Installed) {
            assert_eq!(tier.image(0, tier.epoch()).unwrap().text, 4);
        }
    }
}

#[test]
fn a_cold_split_expires_when_a_patch_releases_the_budget() {
    for (budget, retry) in [(8, false), (8, true), (6, true)] {
        let (queue, receiver) = Queue::channel(1);
        let clock = queue.published.clone();
        let mut tier = JitCache::new(queue, vec![Some(pair()), Some(empty()), Some(empty())]);
        tier.limit(|state| state.text_limit = budget);
        let compiler = Pair(Arc::downgrade(&tier.cursor), AtomicUsize::default());
        demand(&tier, &receiver, 2)
            .unwrap()
            .run(&UnitCompiler(AtomicUsize::new(1), Mutex::default()), &clock);
        demand(&tier, &receiver, 0).unwrap().run(&compiler, &clock);
        assert!(tier.image(0, tier.epoch()).is_none());
        assert_eq!(tier.cursor.live.text.load(Ordering::Relaxed), 4);
        if retry {
            demand(&tier, &receiver, 0).unwrap().run(&compiler, &clock);
            if budget == 8 {
                assert_eq!(tier.image(0, tier.epoch()).unwrap().text, 4);
            } else {
                let snapshot = tier.state.read();
                let root = snapshot.body(0).unwrap();
                assert!(matches!(
                    *root.sample.retry.lock().unwrap(),
                    Retry::Waiting(_)
                ));
            }
        }
        let mut next = replace_leaf(&tier, 2);
        let reader = tier.capture(tier.epoch());
        drop(tier);
        next.limit(|state| state.text_limit = 8);
        assert_eq!(
            next.state.read().body(1).unwrap().sample.selection_kind(),
            Kind::Full
        );
        demand(&next, &receiver, 0).unwrap().run(&compiler, &clock);
        assert!(next.image(0, next.epoch()).is_none());
        drop(reader);
        for _ in 0..5 {
            if let Some(job) = demand(&next, &receiver, 0) {
                job.run(&compiler, &clock);
            }
        }
        assert_eq!(next.image(0, next.epoch()).unwrap().text, 8);
        assert!(demand(&next, &receiver, 0).is_none());
    }
}

#[test]
fn an_unrelated_patch_can_still_fit_the_standalone_caller() {
    let (queue, receiver) = Queue::channel(1);
    let clock = queue.published.clone();
    let mut tier = JitCache::new(
        queue,
        vec![Some(pair()), Some(empty()), Some(empty()), Some(empty())],
    );
    tier.limit(|s| s.text_limit = 8);
    let compiler = Pair(Arc::downgrade(&tier.cursor), AtomicUsize::default());
    demand(&tier, &receiver, 2)
        .unwrap()
        .run(&UnitCompiler(AtomicUsize::new(1), Mutex::default()), &clock);
    for _ in 0..2 {
        demand(&tier, &receiver, 0).unwrap().run(&compiler, &clock);
    }
    assert_eq!(tier.image(0, tier.epoch()).unwrap().text, 4);
    let mut next = replace_leaf(&tier, 3);
    drop(tier);
    next.limit(|s| s.text_limit = 8);
    for _ in 0..5 {
        if let Some(job) = demand(&next, &receiver, 0) {
            job.run(&compiler, &clock);
        }
    }
    assert_eq!(next.image(0, next.epoch()).unwrap().text, 4);
    assert!(next.image(2, next.epoch()).is_some());
    assert!(demand(&next, &receiver, 0).is_none());
}

#[test]
fn a_declined_projection_cut_can_retry_with_a_smaller_callee() {
    let (queue, receiver) = Queue::channel(1);
    let clock = queue.published.clone();
    let mut child = empty();
    child.slots.resize(RECOVERY_WORK, ValueType::I32);
    let tier = JitCache::new(queue, vec![Some(pair()), Some(child)]);
    demand(&tier, &receiver, 0)
        .unwrap()
        .run(&ProjectionOnly::default(), &clock);
    assert!(demand(&tier, &receiver, 0).is_none());
    let next = replace_leaf(&tier, 1);
    let compiler = Pair(Arc::downgrade(&next.cursor), AtomicUsize::default());
    demand(&next, &receiver, 0).unwrap().run(&compiler, &clock);
    assert_eq!(next.image(0, next.epoch()).unwrap().text, 8);
}

#[test]
fn cancellation_preserves_full_context_without_a_publication() {
    let (queue, receiver) = Queue::channel(1);
    let clock = queue.published.clone();
    let tier = JitCache::new(queue, vec![Some(pair()), Some(empty())]);
    let compiler = Pair(Arc::downgrade(&tier.cursor), AtomicUsize::default());
    demand(&tier, &receiver, 0)
        .unwrap()
        .run(&CancelGroup, &clock);
    assert_eq!(tier.epoch(), 0);
    demand(&tier, &receiver, 0).unwrap().run(&compiler, &clock);
    assert_eq!(tier.image(0, tier.epoch()).unwrap().text, 8);
    assert_eq!(tier.stats().entries, 1);
}

#[test]
fn a_dormant_caller_releases_the_budget_for_an_unrelated_root() {
    let (queue, receiver) = Queue::channel(1);
    let clock = queue.published.clone();
    let mut tier = JitCache::new(queue, vec![Some(pair()), Some(empty()), Some(empty())]);
    tier.limit(|s| s.text_limit = 8);
    let compiler = Pair(Arc::downgrade(&tier.cursor), AtomicUsize::default());
    demand(&tier, &receiver, 0).unwrap().run(&compiler, &clock);
    let reader = tier.capture(tier.epoch());
    let mut next = replace_leaf(&tier, 1);
    drop(tier);
    next.limit(|s| s.text_limit = 8);
    let other = UnitCompiler(AtomicUsize::new(1), Mutex::default());
    demand(&next, &receiver, 2).unwrap().run(&other, &clock);
    assert_eq!(other.0.load(Ordering::Relaxed), 1);
    assert_eq!(reader.snapshot.current(0).unwrap().batch.text, 8);
    assert_eq!(next.cursor.live.text.load(Ordering::Relaxed), 8);
    drop(reader);
    assert_eq!(next.cursor.live.text.load(Ordering::Relaxed), 0);
    assert_eq!(next.stats().dependency_bytes, 0);
    demand(&next, &receiver, 2).unwrap().run(&other, &clock);
    assert_eq!(next.image(2, next.epoch()).unwrap().text, 4);
    assert_eq!(compiler.1.load(Ordering::Relaxed), 1);
}

#[test]
fn a_context_refusal_retries_only_the_caller_before_any_publication() {
    let (queue, receiver) = Queue::channel(1);
    let clock = queue.published.clone();
    let tier = JitCache::new(queue, vec![Some(pair()), Some(empty())]);
    let compiler = Pair(Arc::downgrade(&tier.cursor), AtomicUsize::default());
    demand(&tier, &receiver, 0)
        .unwrap()
        .run(&ProjectionOnly::default(), &clock);
    assert_eq!(tier.epoch(), 0);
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
    demand(&tier, &receiver, 0).unwrap().run(&compiler, &clock);
    assert_eq!(tier.epoch(), 1);
    assert_eq!(tier.image(0, 1).unwrap().text, 4);
    assert!(tier.image(1, 1).is_none());
}
