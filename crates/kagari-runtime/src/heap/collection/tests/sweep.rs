#[cfg(feature = "gc-stress")]
use crate::{
    compact::gc_stress::{Schedule, Stress},
    vm::poll_heap,
};
#[cfg(feature = "gc-stress")]
use std::num::NonZeroU64;

use kagari_exec::heap::{ArrayKind, REMEMBERED};

use crate::heap::{
    GcError, GcHeap, GcSlot,
    collection::{STEP_OWNERS, Stop},
    page::{DATA_OFFSET, PAGE_BYTES, SLOT_SIZES},
    storage::{NativeBuilder, StringBuilder},
};

#[test]
fn frozen_holes_and_moving_boundaries_preserve_new_active_words() {
    let mut heap = GcHeap::new();
    let stride = SLOT_SIZES[0];
    let n = (PAGE_BYTES - DATA_OFFSET) / stride;
    let mut roots: Vec<_> = (0..4 * n)
        .map(|i| heap.alloc_leaf(0, &[i as u64]).unwrap())
        .collect();
    let hole = roots.remove(0);
    // SAFETY: only compare addresses of dead slots. Keep every used
    // payload in the root set through each intervening stop.
    unsafe {
        heap.minor(&roots).unwrap();
        let last = roots.pop().unwrap();
        roots.truncate(2 * n - 1);
        roots.push(last);
        // The four frozen pages will become partial, full, empty and
        // partial. The allocator must not take the pre-existing hole.
        heap.start_mark(&roots, 1).unwrap();
        assert!(heap.phase.sweeping());
        assert!(
            heap.reserve_existing(0, heap.reservation_ceiling())
                .is_none()
        );
        let old = heap.live_bytes();
        for i in 0..=n {
            roots.push(heap.alloc_leaf(0, &[(4 * n + i) as u64]).unwrap());
        }
        let fresh = (n + 1) * stride;
        assert_eq!(heap.live_bytes(), old + fresh);
        assert_ne!(roots[2 * n], hole);
        // The new full and active pages straddle the touched boundary.
        // Owners may have changed order at allocation and Minor.
        let mut freed = Vec::new();
        let mut step = |heap: &mut GcHeap, roots: &[GcSlot]| {
            let before = heap.live_bytes();
            heap.sweep_stop(&roots, Stop::Sweep(1)).unwrap();
            freed.push(before - heap.live_bytes());
        };
        step(&mut heap, &roots);
        step(&mut heap, &roots);
        assert_eq!(heap.live_bytes() - heap.baseline, fresh);
        assert_eq!(heap.major_retained, heap.baseline);
        let next = heap.alloc_leaf(0, &[98]).unwrap();
        assert_ne!(next, roots[3 * n]);
        roots.push(next);
        heap.minor(&roots).unwrap();
        let promoted = fresh + stride;
        assert_eq!(heap.baseline - heap.major_retained, promoted);
        step(&mut heap, &roots);
        assert!(heap.phase.sweeping());
        let young = heap.alloc_leaf(0, &[99]).unwrap();
        roots.push(young);
        step(&mut heap, &roots);
        assert!(!heap.phase.sweeping());
        freed.sort_unstable();
        assert_eq!(freed, [0, 0, (n - 1) * stride, n * stride]);
        assert_eq!(heap.major_retained, 2 * n * stride);
        assert_eq!(heap.live_bytes(), roots.len() * stride);
        assert_eq!(heap.live_bytes() - heap.baseline, stride);
        assert_eq!(heap.since_major, promoted);
        assert_eq!(heap.baseline - heap.major_retained, promoted);
        heap.collect(&roots).unwrap();
        assert_eq!(heap.live_bytes(), roots.len() * stride);
        for (i, &slot) in roots[2 * n..=3 * n].iter().enumerate() {
            assert_eq!(heap.scalars(slot).unwrap(), [(4 * n + i) as u64]);
        }
        assert_eq!(heap.scalars(next).unwrap(), [98]);
        assert_eq!(heap.scalars(young).unwrap(), [99]);
    }
}

#[test]
fn sweeping_dirty_blocks_preserves_new_cards_suffix_and_committed_ages() {
    let mut heap = GcHeap::new();
    // SAFETY: all roots and edges point into this heap. Fresh blocks
    // survive only through the cards on their frozen old parent.
    unsafe {
        let first = heap.alloc(0, &[GcSlot::NULL], &[5; 64]).unwrap();
        let before = heap.live_bytes();
        let dead = heap.alloc_leaf(0, &[3; 80]).unwrap();
        let garbage = heap.live_bytes() - before;
        let array = heap
            .alloc_array(ArrayKind::Ref, 129, |h, n| h.check_allocation(n))
            .unwrap();
        heap.minor(&[first, dead, array]).unwrap();
        let roots = [first, array];
        heap.start_mark(&roots, 130).unwrap();
        assert_eq!(heap.phase.frozen_blocks(), 3);
        let frozen = heap.live_bytes();
        let child = heap.alloc(0, &[first], &[7; 80]).unwrap();
        let added = heap.live_bytes() - frozen;
        heap.array_set_ref(array, 128, child).unwrap();
        heap.alloc_leaf(0, &[9; 80]).unwrap();
        heap.fail_mark_growth = true;
        assert_eq!(heap.minor(&roots), Err(GcError::AllocationFailure));
        assert_eq!(heap.phase.frozen_blocks(), 3);
        let parent = array.ptr().unwrap();
        assert!(parent.is_marked());
        heap.sweep_stop(&roots, Stop::Sweep(2)).unwrap();
        assert_eq!(heap.phase.frozen_blocks(), 1);
        assert!(!parent.is_marked());
        assert_ne!(parent.flags() & REMEMBERED, 0);
        assert_eq!(parent.card_bytes().unwrap(), [0, 0, 1]);
        assert_eq!(heap.major_retained, frozen - garbage);
        assert_eq!(heap.old_individual, 2);
        assert_eq!(heap.individual.len(), 4);
        // The removed block preceded both a swept and two new owners.
        // Consume the last unswept block's log without losing its mark.
        heap.set_ref(first, 0, array).unwrap();
        heap.minor(&roots).unwrap();
        assert!(first.ptr().unwrap().is_marked());
        assert_eq!(first.ptr().unwrap().flags() & REMEMBERED, 0);
        assert_eq!(heap.live_bytes(), frozen - garbage + added);
        assert_eq!(heap.baseline - heap.major_retained, added);
        assert_eq!(heap.old_individual, 3);
        assert_eq!(heap.array_ref(array, 128), Ok(child));
        assert_eq!(heap.refs(child).unwrap(), [first]);
        assert_eq!(parent.card_bytes().unwrap(), [0; 3]);
        let latest = heap.alloc_leaf(0, &[31; 64]).unwrap();
        let young = heap.live_bytes() - (frozen - garbage + added);
        heap.array_set_ref(array, 63, latest).unwrap();
        heap.sweep_stop(&roots, Stop::Sweep(1)).unwrap();
        assert!(!heap.phase.sweeping());
        assert_eq!(heap.live_bytes() - heap.baseline, young);
        assert_eq!(heap.baseline - heap.major_retained, added);
        heap.minor(&roots).unwrap();
        assert_eq!(heap.array_ref(array, 63), Ok(latest));
        assert_eq!(heap.scalars(latest).unwrap(), [31; 64]);
        assert_eq!(heap.refs(first).unwrap(), [array]);
    }
}

#[test]
fn pressure_drains_before_retracing_and_retries_an_unlogged_store() {
    let mut heap = GcHeap::new();
    // SAFETY: the rooted array remains live. Only its new edge needs
    // to survive the latched full trace and failed first attempt.
    unsafe {
        let array = heap
            .alloc_array(ArrayKind::Ref, 65, |h, n| h.check_allocation(n))
            .unwrap();
        let retained = heap.live_bytes();
        let dead = heap.alloc_leaf(0, &[17; 80]).unwrap();
        let garbage = heap.live_bytes() - retained;
        heap.max_live_bytes = heap.live_bytes();
        heap.minor(&[array, dead]).unwrap();
        heap.start_mark(&[array], 65).unwrap();
        assert_eq!(heap.check_allocation(garbage), Err(GcError::LimitExceeded));
        heap.fail_mark_growth = true;
        heap.collect_due(&[array], garbage).unwrap();
        assert!(heap.fail_mark_growth, "one block freed the exact charge");
        // The 65-slot array is a frozen page on 32-bit hosts and an
        // individual block on 64-bit hosts. Neither has been swept.
        assert!(heap.phase.sweeping());
        assert_eq!(
            heap.phase.frozen_blocks(),
            usize::from(size_of::<GcSlot>() == 8)
        );
        assert_eq!(heap.reservation_ceiling(), retained - 1);
        heap.sweep_stop(&[array], Stop::DrainSweep).unwrap();
        heap.fail_mark_growth = false;
        assert_eq!(
            heap.check_allocation(garbage + 1),
            Err(GcError::LimitExceeded)
        );
        let floating = heap.alloc_leaf(0, &[19; 80]).unwrap();
        let both = [array, floating];
        heap.minor(&both).unwrap();
        heap.start_mark(&both, 65).unwrap();
        // Frozen liveness includes floating. Re-evaluate current roots.
        heap.collect_due(&[array], garbage).unwrap();
        assert_eq!(heap.live_bytes(), retained);
        // A missing write record overrides the same first-block fit.
        // The failed fresh trace must preserve that physical refund.
        let expired = heap.alloc_leaf(0, &[23; 80]).unwrap();
        heap.minor(&[array, expired]).unwrap();
        heap.start_mark(&[array], 65).unwrap();
        heap.max_live_bytes += garbage;
        let child = heap.alloc_leaf(0, &[53; 80]).unwrap();
        heap.fail_next_dirty_append();
        heap.array_set_ref(array, 64, child).unwrap();
        heap.fail_mark_growth = true;
        assert_eq!(
            heap.collect_due(&[array], garbage),
            Err(GcError::AllocationFailure)
        );
        assert_eq!(heap.live_bytes(), retained + garbage);
        assert!(!heap.phase.sweeping());
        assert_eq!(heap.reservation_ceiling(), 0);
        assert_eq!(array.ptr().unwrap().card_bytes().unwrap(), [0, 1]);
        assert!(!child.ptr().unwrap().is_old());
        heap.collect_due(&[array], garbage).unwrap();
        assert_eq!(heap.array_ref(array, 64), Ok(child));
        assert_eq!(heap.scalars(child).unwrap(), [53; 80]);
        assert_eq!(array.ptr().unwrap().card_bytes().unwrap(), [0, 0]);
        assert_eq!(heap.live_bytes(), retained + garbage);
        assert_eq!(heap.check_allocation(garbage), Ok(()));
        assert!(heap.reservation_ceiling() > 0);
    }
}

#[test]
fn repeated_pressure_stops_at_first_physical_fit_and_keeps_overdue_work() {
    let mut heap = GcHeap::new();
    let old: Vec<_> = (0..4)
        .map(|i| heap.alloc_leaf(0, &[i; 64]).unwrap())
        .collect();
    let block = heap.live_bytes() / old.len();
    // SAFETY: only the last old block and the new roots remain live.
    // Each replacement is published before the next pressure stop.
    unsafe {
        heap.minor(&old).unwrap();
        let mut roots = vec![old[3]];
        heap.start_mark(&roots, 1).unwrap();
        heap.set_young_budget(16);
        roots.push(heap.alloc_leaf(0, &[19]).unwrap());
        heap.alloc_leaf(0, &[20]).unwrap();
        heap.max_live_bytes = heap.live_bytes();
        for remaining in [2, 1] {
            // First skip one live owner, then stop after exactly one death.
            let debt = heap.live_bytes() - heap.next_threshold;
            assert!(debt > 0);
            heap.collect_due(&roots, block).unwrap();
            assert_eq!(heap.phase.frozen_blocks(), remaining);
            assert_eq!(heap.live_bytes(), heap.max_live_bytes - block);
            assert_eq!(heap.baseline, (remaining + 1) * block);
            assert_eq!(heap.major_retained, heap.baseline);
            assert_eq!(heap.live_bytes() - heap.next_threshold, debt);
            assert!(heap.collection_due());
            assert!(!roots[1].ptr().unwrap().is_old());
            assert_eq!(heap.check_allocation(block), Ok(()));
            assert_eq!(
                heap.check_allocation(block + 1),
                Err(GcError::LimitExceeded)
            );
            roots.push(heap.alloc_leaf(0, &[31; 64]).unwrap());
        }
        heap.collect(&roots).unwrap();
        assert_eq!(heap.live_bytes(), 3 * block + 16);
        assert_eq!(heap.scalars(roots[0]).unwrap(), [3; 64]);
        assert_eq!(heap.scalars(roots[1]).unwrap(), [19]);
    }
}

#[test]
fn pressure_leaves_the_next_dead_page_frozen() {
    let mut heap = GcHeap::new();
    let stride = SLOT_SIZES[0];
    let slots = (PAGE_BYTES - DATA_OFFSET) / stride;
    let old: Vec<_> = (0..3 * slots)
        .map(|_| heap.alloc_leaf(0, &[7]).unwrap())
        .collect();
    // SAFETY: all old roots expire at freeze. Only the new leaf is
    // inspected after the remaining pages are drained.
    unsafe {
        heap.minor(&old).unwrap();
        heap.start_mark(&[], 1).unwrap();
        heap.max_live_bytes = heap.live_bytes();
        heap.collect_due(&[], slots * stride + 1).unwrap();
        assert!(heap.phase.sweeping());
        assert_eq!(heap.live_bytes(), slots * stride);
        let young = heap.alloc_leaf(0, &[33]).unwrap();
        heap.collect(&[young]).unwrap();
        assert_eq!(heap.live_bytes(), stride);
        assert_eq!(heap.scalars(young).unwrap(), [33]);
    }
}

#[cfg(feature = "gc-stress")]
#[test]
fn stress_request_at_exact_drain_fit_still_traces_current_roots() {
    for owners in [1, 2] {
        let mut heap = GcHeap::new();
        let dead: Vec<_> = (0..owners)
            .map(|_| heap.alloc_leaf(0, &[1; 64]).unwrap())
            .collect();
        let request = heap.live_bytes() / owners;
        // SAFETY: the old roots expire at Major start. The new young leaf
        // is also unreachable, but the pending sweep cannot collect it.
        unsafe {
            heap.minor(&dead).unwrap();
            heap.start_mark(&[], 1).unwrap();
            heap.alloc_leaf(0, &[2]).unwrap();
            heap.max_live_bytes = heap.live_bytes();
            heap.stress = Some(Stress::new(Schedule::Every(NonZeroU64::MIN)));
            poll_heap(&mut heap, &[], request).unwrap();
        }
        let stats = heap.stress.as_ref().unwrap().statistics();
        assert_eq!((stats.requested, stats.completed, stats.minors), (1, 1, 1));
        assert_eq!(stats.sweeping_minors, (owners - 1) as u64);
        assert_eq!(heap.phase.frozen_blocks(), owners - 1);
        assert_eq!(heap.live_bytes(), (owners - 1) * request);
    }
}

#[test]
fn string_poll_freezes_the_last_hole_before_selecting_a_slot() {
    let mut heap = GcHeap::new();
    let stride = SLOT_SIZES[0];
    let n = (PAGE_BYTES - DATA_OFFSET) / stride;
    let mut roots: Vec<_> = (0..2 * n - 1)
        .map(|i| heap.alloc_leaf(0, &[i as u64]).unwrap())
        .collect();
    let hole = roots.last().unwrap().ptr().unwrap().addr() + stride;
    // SAFETY: keep all live payloads rooted through each collection.
    unsafe {
        let result = heap.build_string(
            8,
            |heap, _| {
                heap.minor(&roots)?;
                heap.start_mark(&roots, 1).map(|_| ())
            },
            |heap, mut out| {
                assert!(heap.phase.sweeping());
                out.push("partial");
                Err(GcError::InvalidSlot)
            },
        );
        assert_eq!(result, Err(GcError::InvalidSlot));
        assert_eq!(heap.live_bytes(), roots.len() * stride);
        let reused = heap.alloc_leaf(0, &[83]).unwrap();
        assert_ne!(reused.ptr().unwrap().addr(), hole);
        roots.push(reused);
        let text = heap
            .build_string(
                8,
                |heap, _| heap.sweep_stop(&roots, Stop::Sweep(1)).map(|_| ()),
                |heap, mut out| {
                    assert!(heap.phase.sweeping());
                    out.push("κ");
                    out.push("agari!");
                    Ok(())
                },
            )
            .unwrap();
        roots.push(text);
        assert_eq!(heap.live_bytes() - heap.baseline, 2 * stride);
        assert!(!text.ptr().unwrap().is_old());
        heap.minor(&roots).unwrap();
        heap.sweep_stop(&roots, Stop::Sweep(1)).unwrap();
        assert!(!heap.phase.sweeping());
        assert_eq!(heap.string(text), Ok("κagari!"));
        assert_eq!(heap.scalars(reused).unwrap(), [83]);
    }
}

#[test]
fn native_preflight_freezes_the_old_page_before_a_single_publication() {
    let mut heap = GcHeap::new();
    let mut roots: Vec<_> = (0..199)
        .map(|_| {
            heap.build_string(
                9,
                |_, _| Ok::<_, GcError>(()),
                |_, mut out| {
                    out.push("123456789");
                    Ok(())
                },
            )
            .unwrap()
        })
        .collect();
    let old_page = roots.last().unwrap().ptr().unwrap().addr() / PAGE_BYTES;
    // SAFETY: every live object remains in roots through all interleaved stops.
    unsafe {
        let mut builder = NativeBuilder::new_with_poll(9, |bytes| {
            assert_eq!(bytes, 20);
            heap.minor(&roots)?;
            heap.start_mark(&roots, 1).map(|_| ())
        })
        .unwrap();
        assert!(heap.phase.sweeping());
        builder.push("1234");
        builder.push("56789");
        assert_eq!(heap.live_bytes(), 199 * 20);
        let slot = heap.finish_native_string(builder).unwrap();
        assert_ne!(slot.ptr().unwrap().addr() / PAGE_BYTES, old_page);
        roots.push(slot);
        assert_eq!(heap.live_bytes() - heap.baseline, 20);
        heap.sweep_stop(&roots, Stop::Sweep(1)).unwrap();
        assert!(heap.phase.sweeping());
        heap.minor(&roots).unwrap();
        assert_eq!(heap.baseline, 200 * 20);
        heap.sweep_stop(&roots, Stop::DrainSweep).unwrap();
        assert!(!heap.classes.has_unswept());
        assert_eq!(heap.string(slot), Ok("123456789"));
        heap.collect(&[slot]).unwrap();
        assert_eq!(heap.live_bytes(), 20);
    }
}

#[test]
fn sweep_budget_leaves_charge_until_explicit_collection_drains_first() {
    let mut heap = GcHeap::new();
    // A Host string can own a block much smaller than a page slot.
    let old: Vec<GcSlot> = (0..=STEP_OWNERS)
        .map(|_| heap.finish_string(StringBuilder::new(0).unwrap()).unwrap())
        .collect();
    // SAFETY: the old addresses are never dereferenced after freeze.
    unsafe {
        heap.minor(&old).unwrap();
        let stride = heap.live_bytes() / old.len();
        heap.start_mark(&[], 1).unwrap();
        let before = heap.live_bytes();
        let upcoming = 1024 * 1024;
        assert!(heap.collection_due_for(upcoming));
        // This request polls but never commits its allocation.
        heap.collect_due(&[], upcoming).unwrap();
        let remaining = heap.phase.frozen_blocks();
        assert_eq!(remaining, 1);
        assert_eq!(heap.live_bytes(), remaining * stride);
        // Even an inline producer cannot replace the entire released
        // charge without another step. No debt for the uncommitted request.
        assert!(!heap.collection_due());
        assert!(heap.collection_due_for(before - heap.live_bytes()));
        assert!(heap.reservation_ceiling() < before);
        let young = heap.alloc_leaf(0, &[34; 64]).unwrap();
        let new_charge = heap.live_bytes() - remaining * stride;
        let mut called = false;
        heap.collect_with_weak(&[], |marked| {
            assert!(!called);
            called = true;
            assert!(!marked.heap.phase.sweeping());
            assert_eq!(marked.heap.live_bytes(), new_charge);
            assert_eq!(marked.layout_tag(young), Ok(0));
            assert!(!marked.is_marked(young));
        })
        .unwrap();
        assert!(called);
        assert_eq!(heap.live_bytes(), 0);
    }
}
