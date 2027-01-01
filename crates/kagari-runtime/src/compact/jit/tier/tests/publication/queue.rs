use super::*;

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
