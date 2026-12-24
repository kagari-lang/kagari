use kagari_exec::heap::ArrayKind;

use crate::heap::{GcError, GcHeap, GcSlot};

use super::Stop;

mod sweep;

#[test]
fn one_minor_keeps_white_parents_children_and_repairs_a_scanned_card() {
    let mut heap = GcHeap::new();
    // SAFETY: all writes join live objects in this actor. The array
    // is the sole root at every stop, including the interleaved Minor.
    unsafe {
        let seed = heap.alloc_leaf(0, &[1]).unwrap();
        let white = heap.alloc_edge(0, seed).unwrap();
        let moved = heap.alloc_edge(0, seed).unwrap();
        let array = heap
            .alloc_array(ArrayKind::Ref, 129, |h, n| h.check_allocation(n))
            .unwrap();
        heap.array_set_ref(array, 80, white).unwrap();
        heap.array_set_ref(array, 128, moved).unwrap();
        heap.minor(&[array]).unwrap();
        heap.start_mark(&[array], 64).unwrap();
        let large = heap.alloc_leaf(0, &[7; 80]).unwrap();
        let child = heap.alloc_edge(0, large).unwrap();
        heap.set_ref(white, 0, child).unwrap();
        heap.array_swap(array, 1, 128).unwrap();

        // Card one is clean. Scanning only discovered parents would
        // lose child, and forgetting the other cards would lose moved.
        heap.minor(&[array]).unwrap();
        assert!(!white.ptr().unwrap().is_marked());
        for object in [child, large, moved] {
            let ptr = object.ptr().unwrap();
            assert!(ptr.is_old() && ptr.is_marked());
        }
        assert_eq!(array.ptr().unwrap().card_bytes().unwrap(), [0; 3]);

        // Another write to a fully scanned promotion must participate
        // in the closing check, even far below young pressure.
        let newest = heap.alloc_leaf(0, &[42]).unwrap();
        assert_eq!(heap.scalars(large).unwrap(), [7; 80]);
        heap.set_ref(child, 0, newest).unwrap();
        heap.advance_mark(&[array], 0, 256).unwrap();
        assert!(!heap.phase.marking());
        assert_eq!(heap.array_ref(array, 1), Ok(moved));
        assert_eq!(heap.refs(white).unwrap(), [child]);
        assert_eq!(heap.refs(child).unwrap(), [newest]);
        assert_eq!(heap.scalars(newest).unwrap(), [42]);
        // Large was already marked when it became garbage.
        let floating = heap.live_bytes();
        heap.collect(&[array]).unwrap();
        assert_eq!(floating - heap.live_bytes(), 648);
    }
}

#[test]
fn repeated_closing_discovers_moved_old_edges_and_finishes_before_resumption() {
    let mut heap = GcHeap::new();
    // SAFETY: each moved value comes from a reachable, unscanned tail.
    // Overwrite its previous location before permitting another step.
    unsafe {
        let leaf = heap.alloc_leaf(0, &[63]).unwrap();
        let inner = heap.alloc_edge(0, leaf).unwrap();
        let outer = heap.alloc_edge(0, inner).unwrap();
        let array = heap
            .alloc_array(ArrayKind::Ref, 129, |h, n| h.check_allocation(n))
            .unwrap();
        heap.array_set_ref(array, 128, outer).unwrap();
        heap.minor(&[array]).unwrap();
        heap.start_mark(&[array], 64).unwrap();
        heap.array_swap(array, 1, 128).unwrap();
        heap.advance_mark(&[array], 0, 128).unwrap();
        assert!(heap.phase.marking());
        assert!(outer.ptr().unwrap().is_marked());
        assert!(!inner.ptr().unwrap().is_marked());

        heap.array_set_ref(array, 2, inner).unwrap();
        heap.set_ref(outer, 0, GcSlot::NULL).unwrap();
        heap.advance_mark(&[array], 0, 1).unwrap();
        assert!(!heap.phase.marking());
        assert_eq!(heap.array_ref(array, 2), Ok(inner));
        assert_eq!(heap.refs(inner).unwrap(), [leaf]);
        assert_eq!(heap.scalars(leaf).unwrap(), [63]);
    }
}

#[test]
fn failed_remark_retains_unconsumed_records_and_a_full_retry_uses_fresh_liveness() {
    let mut heap = GcHeap::new();
    // SAFETY: values reachable from holder stay rooted through all retries.
    unsafe {
        let old = heap.alloc_leaf(0, &[4]).unwrap();
        let tail = heap.alloc_edge(0, old).unwrap();
        let holder = heap.alloc(0, &[old, tail], &[]).unwrap();
        heap.minor(&[holder]).unwrap();
        heap.start_mark(&[holder], 1).unwrap();
        heap.fail_mark_growth = true;
        assert_eq!(
            heap.advance_mark(&[holder], 0, 1),
            Err(GcError::AllocationFailure)
        );
        assert!(!heap.phase.marking());
        for object in [old, tail, holder] {
            assert!(!object.ptr().unwrap().is_marked());
        }
        heap.minor(&[holder]).unwrap();
        heap.start_mark(&[holder], 2).unwrap();
        let young = heap.alloc_edge(0, old).unwrap();
        heap.set_ref(holder, 0, young).unwrap();
        let before = heap.live_bytes();
        heap.fail_mark_growth = true;
        assert_eq!(
            heap.advance_mark(&[holder], 0, 1),
            Err(GcError::AllocationFailure)
        );
        assert!(!heap.phase.marking());
        assert_eq!(heap.dirty.parents, [holder.ptr().unwrap()]);
        assert_eq!(heap.live_bytes(), before);
        assert!(!young.ptr().unwrap().is_old());
        heap.minor(&[holder]).unwrap();

        // Force a recording miss during a later cycle. A failed fresh
        // trace must preserve the committed store and the full latch.
        heap.start_mark(&[holder], 1).unwrap();
        heap.fail_next_dirty_append();
        let replacement = heap.alloc_leaf(0, &[5]).unwrap();
        heap.set_ref(holder, 0, replacement).unwrap();
        assert_eq!(heap.reservation_ceiling(), 0);
        heap.fail_mark_growth = true;
        assert_eq!(
            heap.collect_due(&[holder], 0),
            Err(GcError::AllocationFailure)
        );
        assert_eq!(heap.reservation_ceiling(), 0);
        assert!(!heap.phase.marking());
        assert_eq!(heap.refs(holder).unwrap(), [replacement, tail]);
        heap.collect_due(&[holder], 0).unwrap();
        assert_eq!(heap.live_bytes(), before);
        assert!(heap.reservation_ceiling() > 0);
        assert_eq!(heap.scalars(replacement).unwrap(), [5]);
    }
}

#[test]
fn closing_reads_reused_external_roots_and_statics_and_releases_floating_garbage() {
    let mut heap = GcHeap::new();
    heap.reserve_static_roots(1).unwrap();
    heap.commit_static_roots(1);
    // SAFETY: no payload is used after its last protecting stop.
    unsafe {
        let prior = heap.alloc_leaf(0, &[10]).unwrap();
        let root = heap.root(prior).unwrap();
        let holder = heap.alloc(0, &[prior, prior], &[]).unwrap();
        heap.minor(&[holder]).unwrap();
        heap.start_mark(&[holder], 1).unwrap();
        let (index, generation, _) = heap.roots.live_handles().next().unwrap();
        drop(root);
        let a = heap.alloc_leaf(0, &[31]).unwrap();
        let root = heap.root(a).unwrap();
        let (reused, next, _) = heap.roots.live_handles().next().unwrap();
        assert_eq!(reused, index);
        assert_ne!(next, generation);
        let b = heap.alloc_leaf(0, &[37]).unwrap();
        heap.set_static_root(0, b);
        heap.advance_mark(&[], 0, 1).unwrap();
        assert_eq!(heap.root_slot(&root), Ok(a));
        assert_eq!(heap.scalars(a).unwrap(), [31]);
        assert_eq!(heap.scalars(heap.static_root(0)).unwrap(), [37]);
        let before = heap.live_bytes();
        heap.collect(&[]).unwrap();
        assert_eq!(heap.live_bytes(), 32);
        assert!(before > heap.live_bytes());
    }
}

#[test]
fn failed_drain_keeps_the_closing_minor_and_forgets_only_the_mark() {
    let mut heap = GcHeap::new();
    // SAFETY: move a live edge behind the cursor. No resumption or
    // unrooted access between the closing check and the forced drain.
    unsafe {
        let leaf = heap.alloc_leaf(0, &[4]).unwrap();
        let tail = heap.alloc_edge(0, leaf).unwrap();
        let moved = heap.alloc_edge(0, tail).unwrap();
        let holder = heap
            .alloc(0, &[GcSlot::NULL, GcSlot::NULL, moved], &[])
            .unwrap();
        let roots = [holder];
        heap.minor(&roots).unwrap();
        heap.start_mark(&roots, 1).unwrap();
        let young = heap.alloc_leaf(0, &[37]).unwrap();
        heap.set_ref(holder, 0, moved).unwrap();
        heap.set_ref(holder, 1, young).unwrap();
        heap.set_ref(holder, 2, GcSlot::NULL).unwrap();
        let charge = heap.live_bytes();
        heap.run_stop(&roots, Stop::Mark(2), |_| {}).unwrap();
        heap.run_stop(&roots, Stop::Remark, |_| {}).unwrap();
        assert!(moved.ptr().unwrap().is_marked());
        assert!(!tail.ptr().unwrap().is_marked());
        heap.fail_mark_growth = true;
        assert_eq!(
            heap.run_stop(&roots, Stop::Drain, |_| {}),
            Err(GcError::AllocationFailure)
        );
        assert!(!heap.phase.marking());
        assert!(heap.dirty.parents.is_empty());
        assert_eq!(heap.live_bytes(), charge);
        assert_eq!(heap.baseline, charge);
        for object in [leaf, tail, moved, holder, young] {
            let ptr = object.ptr().unwrap();
            assert!(ptr.is_old() && !ptr.is_marked());
        }
        heap.collect(&roots).unwrap();
        assert_eq!(heap.scalars(young).unwrap(), [37]);
        assert_eq!(heap.refs(tail).unwrap(), [leaf]);
    }
}
