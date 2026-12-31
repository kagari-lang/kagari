use std::{ops::Range, sync::Arc, thread};

use super::{GcError, GcSlot, RootSlab, SPAN, State};
use crate::heap::GcHeap;

// Independent unfiltered entry walk. Check both order and work charged
// across yields, including a clipped first and last span.
fn check_scan(slab: &RootSlab, mut indices: Range<usize>, budget: usize) -> usize {
    let expected: Vec<_> = slab.entries[indices.clone()]
        .iter()
        .filter_map(|entry| match entry.state {
            State::Live(slot) => Some(slot),
            _ => None,
        })
        .collect();
    let mut observed = Vec::new();
    let mut work = 0;
    while !indices.is_empty() {
        let start = indices.start;
        let left = slab
            .scan(&mut indices, Some(budget), |slot| {
                observed.push(slot);
                Ok(())
            })
            .unwrap()
            .unwrap();
        assert!(indices.start > start);
        work += budget - left;
    }
    assert_eq!(expected, observed);
    work
}

#[test]
fn sparse_and_dense_scans_charge_each_probe_and_position() {
    let mut heap = GcHeap::new();
    let n = 2 * SPAN + 3;
    for (keep, cost) in [(0, 2), (SPAN + 1, 4), (n - 1, 6)] {
        let mut slab = RootSlab::default();
        let mut handles = Vec::new();
        for _ in 0..n {
            handles.push(slab.insert(heap.alloc_leaf(0, &[]).unwrap()).unwrap());
        }
        slab.check_handles();
        assert_eq!(slab.spans, [256, 256, 3]);
        assert_eq!(check_scan(&slab, slab.extent(), SPAN - 1), n);
        let root = handles.swap_remove(keep);
        drop(handles);
        slab.drain_releases();
        slab.check_handles();
        assert_eq!(check_scan(&slab, slab.extent(), usize::MAX), cost);
        assert_eq!(check_scan(&slab, slab.extent(), 1), keep + 1);
        for budget in [1, 2, 3, SPAN] {
            check_scan(&slab, SPAN - 1..n - 1, budget);
        }
        drop(root);
        slab.drain_releases();
        slab.check_handles();
        assert_eq!(check_scan(&slab, 0..n, 1), 0);
    }
}

#[test]
fn failed_mark_retains_insertions_in_skipped_spans_and_beyond_the_initial_end() {
    let mut heap = GcHeap::new();
    // SAFETY: the stable lease covers seed and every later edge has
    // an external lease before the next stop.
    unsafe {
        let seed = heap.alloc_leaf(0, &[19]).unwrap();
        let batch: Vec<_> = (0..2 * SPAN).map(|_| heap.root(seed).unwrap()).collect();
        let stable = heap.root(seed).unwrap();
        for root in batch.into_iter().rev() {
            drop(root);
        }
        heap.minor(&[]).unwrap();
        assert_eq!(heap.roots.spans, [0, 0, 1]);
        // One empty span and the next position. Reuse the first skipped
        // slot, grow past the initial end, then drop the middle again.
        heap.start_mark(&[], 2).unwrap();
        assert!(heap.phase.marking());
        let a = heap.alloc_edge(0, seed).unwrap();
        let first = heap.root(a).unwrap();
        let fill: Vec<_> = (1..2 * SPAN).map(|_| heap.root(seed).unwrap()).collect();
        let b = heap.alloc_edge(0, seed).unwrap();
        let last = heap.root(b).unwrap();
        assert_eq!(first.0.id.index, 0);
        assert_eq!(last.0.id.index, 2 * SPAN + 1);
        drop(fill);
        heap.roots.drain_releases();
        assert_eq!(heap.roots.spans, [1, 0, 2]);
        heap.fail_mark_growth = true;
        assert_eq!(
            heap.advance_mark(&[], 0, 2),
            Err(GcError::AllocationFailure)
        );
        assert!(!heap.phase.marking());
        assert_eq!(heap.roots.recent(), 0..2 * SPAN + 2);
        heap.minor(&[]).unwrap();
        assert!(heap.roots.recent().is_empty());
        heap.collect(&[]).unwrap();
        assert_eq!(heap.root_slot(&stable), Ok(seed));
        for root in [first, last] {
            assert_eq!(heap.refs(heap.root_slot(&root).unwrap()).unwrap(), [seed]);
        }
    }
}

#[test]
fn failed_summary_growth_discards_every_span_until_idle_reset() {
    let mut slab = RootSlab::default();
    let mut handles = Vec::new();
    for _ in 0..SPAN {
        handles.push(slab.insert(GcSlot::NULL).unwrap());
    }
    assert_eq!(slab.spans, [256]);
    slab.fail_span_growth = true;
    let middle = slab.insert(GcSlot::NULL).unwrap();
    slab.fail_span_growth = false;
    for _ in 1..SPAN {
        handles.push(slab.insert(GcSlot::NULL).unwrap());
    }
    let tail = slab.insert(GcSlot::NULL).unwrap();
    drop(handles);
    slab.drain_releases();
    slab.check_handles();
    assert!(slab.spans.is_empty());
    assert_eq!(check_scan(&slab, slab.extent(), 2), 2 * SPAN + 1);
    slab.committed();
    drop(middle);
    let reused = slab.insert(GcSlot::NULL).unwrap();
    assert_eq!(slab.recent(), SPAN..SPAN + 1);
    assert_eq!(check_scan(&slab, slab.recent(), 1), 1);
    assert!(!slab.reset_idle());
    drop((reused, tail));
    assert!(!slab.reset_idle());
    slab.committed();
    assert!(slab.reset_idle());
    let _root = slab.insert(GcSlot::NULL).unwrap();
    assert_eq!(slab.spans, [1]);
}

#[test]
fn idle_reset_retires_the_owner_and_preserves_live_and_reusable_capacity() {
    let mut slab = RootSlab::default();
    for _ in 0..3 {
        let handles: Vec<_> = (0..SPAN + 1)
            .map(|_| slab.insert(GcSlot::NULL).unwrap())
            .collect();
        let retained = handles[0].clone();
        let queue = Arc::clone(&retained.0.release);
        let id = retained.0.id;
        drop(handles);
        slab.committed();
        assert!(!slab.reset_idle());
        slab.check_handles();
        assert_eq!(slab.spans, [1, 0]);
        assert_eq!(slab.resolve(&retained), Ok(GcSlot::NULL));
        thread::spawn(move || drop(retained)).join().unwrap();
        assert!(slab.reset_idle());
        assert!(queue.lock().is_none());
        assert_eq!(slab.entries.capacity(), 0);
        assert_eq!(slab.spans.capacity(), 0);
        let fresh = slab.insert(GcSlot::NULL).unwrap();
        assert_eq!(fresh.0.id, id);
        assert!(!Arc::ptr_eq(&queue, &fresh.0.release));
        drop(fresh);
        slab.committed();
        assert!(slab.reset_idle());
    }
}

#[test]
fn stale_generation_does_not_decrement_a_reused_or_retired_span() {
    let mut slab = RootSlab::default();
    let old = slab.insert(GcSlot::NULL).unwrap();
    let stale = old.0.id;
    drop(old);
    let mut current = slab.insert(GcSlot::NULL).unwrap();
    assert_eq!(current.0.id.index, stale.index);
    assert_ne!(current.0.id.generation, stale.generation);
    current.0.release.lock().as_mut().unwrap().push(stale);
    slab.drain_releases();
    slab.check_handles();
    assert_eq!(slab.spans, [1]);
    assert_eq!(slab.resolve(&current), Ok(GcSlot::NULL));

    slab.entries[stale.index].generation = usize::MAX;
    Arc::get_mut(&mut current.0).unwrap().id.generation = usize::MAX;
    drop(current);
    slab.drain_releases();
    slab.check_handles();
    assert_eq!(slab.spans, [0]);
    assert!(matches!(slab.entries[stale.index].state, State::Retired));
    let next = slab.insert(GcSlot::NULL).unwrap();
    assert_ne!(next.0.id.index, stale.index);
    assert_eq!(slab.spans, [1]);
    slab.check_handles();
}

#[test]
fn stale_last_drop_races_close_and_does_not_keep_storage_or_a_live_owner() {
    let mut slab = RootSlab::default();
    let stale = slab.insert(GcSlot::NULL).unwrap();
    let queue = Arc::downgrade(&stale.0.release);
    let batch: Vec<_> = (0..2 * SPAN)
        .map(|_| slab.insert(GcSlot::NULL).unwrap())
        .collect();
    let worker = thread::spawn(move || drop(batch));
    drop(slab);
    worker.join().unwrap();
    assert!(stale.0.release.lock().is_none());
    let mut other = RootSlab::default();
    let active = other.insert(GcSlot::NULL).unwrap();
    assert_eq!(active.0.id, stale.0.id);
    assert_eq!(other.resolve(&stale), Err(GcError::InvalidSlot));
    thread::spawn(move || drop(stale)).join().unwrap();
    assert!(queue.upgrade().is_none());
    assert_eq!(other.resolve(&active), Ok(GcSlot::NULL));
}

#[test]
#[should_panic(expected = "GC stress: stale root span")]
fn independent_walk_detects_a_false_skip() {
    let mut slab = RootSlab::default();
    let _root = slab.insert(GcSlot::NULL).unwrap();
    slab.spans[0] = 0;
    slab.check_handles();
}
