use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use crate::{
    heap::{
        GcError, GcHeap, GcSlot,
        arrays::ArrayInit,
        collection::Collection,
        page::{DATA_OFFSET, PAGE_BYTES, SLOT_SIZES},
    },
    task::{PendingFuture, ProducerOwner},
};
use kagari_base::cancellation::CancellationToken;
use kagari_types::{scalar::BuiltinType, ty::Ty};

#[test]
fn compact_struct_store_checks_receiver_offset_and_barrier_before_commit() {
    let mut heap = GcHeap::new();
    // SAFETY: all receivers are live and no raw child outlives its root.
    unsafe {
        let parent = heap.alloc_struct(0, &[GcSlot::NULL], &[11, 22]).unwrap();
        let other = heap.alloc_struct(0, &[parent], &[]).unwrap();
        let tuple = heap.alloc_tuple(&[other], &[11]).unwrap();
        // A compact interpretation of this wide ref count would claim one scalar.
        let wide = heap.alloc_struct(0, &vec![other; 65_537], &[11]).unwrap();
        let boxed = heap.alloc(0, &[other], &[11]).unwrap();
        for receiver in [tuple, wide, boxed] {
            assert!(!heap.try_set_struct_ref(receiver, 0, parent));
            assert!(!heap.try_set_struct_scalar(receiver, 0, 42));
            assert_eq!(heap.refs(receiver).unwrap()[0], other);
            assert_eq!(heap.scalars(receiver).unwrap(), [11]);
        }
        assert!(!heap.try_set_struct_ref(wide, 65_536, parent));
        heap.set_ref(wide, 65_536, parent).unwrap();
        assert_eq!(heap.refs(wide).unwrap()[65_536], parent);
        assert_eq!(heap.refs(wide).unwrap()[0], other);
        heap.set_scalar(wide, 0, 42).unwrap();
        assert_eq!(heap.scalars(wide).unwrap(), [42]);
        assert!(!heap.try_set_struct_scalar(GcSlot::NULL, 0, 42));
        assert!(!heap.try_set_struct_scalar(other, 0, 42));
        for index in [2, 65_536, usize::MAX] {
            assert!(!heap.try_set_struct_scalar(parent, index, 42));
            assert_eq!(heap.scalars(parent).unwrap(), [11, 22]);
        }
        assert!(!heap.try_set_struct_ref(GcSlot::NULL, 0, other));
        for index in [1, 65_536, usize::MAX] {
            assert!(!heap.try_set_struct_ref(parent, index, other));
            assert_eq!(heap.refs(parent).unwrap(), [GcSlot::NULL]);
        }
        if let Some(tag) = GcSlot::inline_enum(7, None) {
            assert!(!heap.try_set_struct_scalar(tag, 0, 42));
            assert!(!heap.try_set_struct_ref(tag, 0, parent));
            assert!(heap.try_set_struct_ref(parent, 0, tag));
            assert_eq!(heap.refs(parent).unwrap(), [tag]);
        }
        assert!(heap.try_set_struct_ref(parent, 0, parent));
        assert_eq!(heap.refs(parent).unwrap(), [parent]);
        assert!(heap.try_set_struct_ref(parent, 0, other));
        assert!(heap.try_set_struct_scalar(parent, 1, u64::MAX));
        assert_eq!(heap.scalars(parent).unwrap(), [11, u64::MAX]);
        heap.minor(&[parent]).unwrap();
        assert!(heap.try_set_struct_scalar(parent, 0, 42));
        assert_eq!(heap.scalars(parent).unwrap(), [42, u64::MAX]);
        assert!(!heap.try_set_struct_ref(parent, 0, GcSlot::NULL));
        assert_eq!(heap.refs(parent).unwrap(), [other]);
        assert!(heap.dirty.parents.is_empty());
        heap.set_ref(parent, 0, GcSlot::NULL).unwrap();
        assert!(heap.try_set_struct_ref(parent, 0, other));
        assert_eq!(heap.dirty.parents, [parent.ptr().unwrap()]);
        heap.minor(&[parent]).unwrap();
        assert_eq!(heap.refs(other).unwrap(), [parent]);
    }
}

#[test]
fn minor_shares_reuse_across_classes_without_counting_old_holes_twice() {
    let mut heap = GcHeap::new();
    let mut roots = Vec::new();
    let fill =
        |heap: &mut GcHeap, roots: &mut Vec<GcSlot>, class: usize, count: usize, retain: bool| {
            let words = SLOT_SIZES[class] / 8 - 1;
            for _ in 0..count {
                let slot = heap.alloc_leaf(0, &[0; 5][..words]).unwrap();
                if retain {
                    roots.push(slot);
                }
            }
        };
    // A nearly full 16 B page and a partial 32 B page remain active.
    // Their credit already covers unused 32 B pages after the full stop.
    fill(&mut heap, &mut roots, 0, 247, true);
    for (class, partial) in [(1, 9), (2, 4)] {
        let slots = (PAGE_BYTES - DATA_OFFSET) / SLOT_SIZES[class];
        fill(&mut heap, &mut roots, class, slots, true);
        fill(&mut heap, &mut roots, class, slots * 2, false);
        fill(&mut heap, &mut roots, class, partial, true);
        // SAFETY: all retained slots are rooted before each stop.
        unsafe {
            if class == 1 {
                heap.collect(&roots).unwrap();
            } else {
                heap.minor(&roots).unwrap();
            }
        }
        let used = 1 + class * 2;
        let spare = heap.classes.work_pages(Collection::Full) - used;
        assert!(
            spare * PAGE_BYTES <= heap.live_bytes(),
            "{spare} spare pages at {} bytes",
            heap.live_bytes()
        );
    }

    // An empty young interval can reuse its full pages up to one budget.
    // Change classes between intervals so the unvisited prefix in the first
    // class would survive in addition to a second allowance if ignored.
    roots.clear();
    // SAFETY: all previous allocations are now unreachable.
    unsafe { heap.collect(&[]).unwrap() };
    heap.spare_limit = 2 * PAGE_BYTES;
    for (class, stride) in SLOT_SIZES.into_iter().take(2).enumerate() {
        let count = (PAGE_BYTES - DATA_OFFSET) / stride;
        fill(&mut heap, &mut roots, class, 3 * count, false);
        // SAFETY: the interval has no surviving roots.
        unsafe { heap.minor(&[]).unwrap() };
        assert_eq!(heap.live_bytes(), 0);
        assert_eq!(heap.classes.work_pages(Collection::Full), 2);
    }
    // SAFETY: full collection should release both class-local spares.
    unsafe { heap.collect(&[]).unwrap() };
    assert_eq!(heap.classes.work_pages(Collection::Full), 0);
}

#[test]
fn idle_collection_releases_full_spares_only_after_a_successful_trace() {
    let count = (PAGE_BYTES - DATA_OFFSET) / SLOT_SIZES[0];
    for idle in [false, true] {
        let mut heap = GcHeap::new();
        let mut head = GcSlot::NULL;
        // SAFETY: every new link targets the current same-heap chain. Its
        // head is leased before collecting and no discarded slot is read.
        unsafe {
            // With an active fourth page, Full visits 4, 3, 1, 2
            // (swap-remove 4). Pages 3 and 1 earn the spare credit
            // before the collector reaches the empty second page.
            for _ in 0..count {
                head = heap.alloc_edge(0, head).unwrap();
            }
            let charge = 2 * heap.live_bytes();
            for _ in 0..count {
                heap.alloc_leaf(0, &[41]).unwrap();
            }
            for _ in 0..count {
                head = heap.alloc_edge(0, head).unwrap();
            }
            let lease = heap.root(head).unwrap();
            heap.alloc_leaf(0, &[41]).unwrap();
            let before = heap.live_bytes();
            assert_eq!(heap.classes.work_pages(Collection::Full), 4);
            if idle {
                heap.fail_mark_growth = true;
                assert_eq!(heap.collect_idle(), Err(GcError::AllocationFailure));
                assert_eq!(heap.classes.work_pages(Collection::Full), 4);
                assert_eq!(heap.live_bytes(), before);
                heap.collect_idle().unwrap();
            } else {
                heap.collect(&[]).unwrap();
            }
            assert_eq!(heap.live_bytes(), charge);
            assert_eq!(heap.root_slot(&lease).unwrap(), head);
            assert_eq!(
                heap.classes.work_pages(Collection::Full),
                if idle { 2 } else { 3 }
            );
            // Only same-class refill can spend the retained spare.
            heap.alloc_leaf(0, &[11; 2]).unwrap();
            assert_eq!(
                heap.classes.work_pages(Collection::Full),
                if idle { 3 } else { 4 }
            );
            heap.alloc_leaf(0, &[17]).unwrap();
            assert_eq!(heap.classes.work_pages(Collection::Full), 4);
            drop(lease);
            heap.collect_idle().unwrap();
            assert_eq!(heap.classes.work_pages(Collection::Full), 0);
            assert_eq!(heap.live_bytes(), 0);
        }
    }
}

#[test]
fn dirty_parents_cover_partial_cards_and_unrooted_old_owners_after_abort() {
    let mut heap = GcHeap::new();
    // SAFETY: all stores use live same-heap allocations. Only the array
    // is rooted through the young trace. We compare charges for garbage
    // retained by old parents without dereferencing those raw pointers.
    unsafe {
        let leaf = heap.alloc_leaf(0, &[1]).unwrap();
        let white = heap.alloc_edge(0, leaf).unwrap();
        // Dirty a card in the first group and the last, partial card.
        // An entire group in the middle must be clean on retry.
        let array = heap
            .init_array(ArrayInit::RepeatRef(leaf, 8193), |h, n| {
                h.check_allocation(n)
            })
            .unwrap();
        heap.collect(&[array, white]).unwrap();
        let base = heap.live_bytes();
        let floating = heap.alloc_leaf(0, &[11; 80]).unwrap();
        heap.set_ref(white, 0, floating).unwrap();
        let first = heap.alloc_leaf(0, &[13]).unwrap();
        let last = heap.alloc_leaf(0, &[17]).unwrap();
        let chain = heap.alloc_edge(0, last).unwrap();
        heap.array_set_ref(array, 63, first).unwrap();
        heap.array_set_ref(array, 8192, chain).unwrap();
        let expected = heap.live_bytes();
        heap.alloc_leaf(0, &[42; 81]).unwrap();
        heap.alloc_leaf(0, &[29]).unwrap();
        let before = heap.live_bytes();
        heap.fail_mark_growth = true;
        assert_eq!(heap.minor(&[array]), Err(GcError::AllocationFailure));
        assert_eq!(heap.live_bytes(), before);
        assert_eq!(heap.dirty.parents.len(), 2);
        let cards = array.ptr().unwrap().card_bytes().unwrap();
        assert_eq!((cards[0], cards[128]), (1, 1));
        assert_eq!(cards[1..128], [0; 127]);
        heap.minor(&[array]).unwrap();
        assert_eq!(heap.live_bytes(), expected);
        assert_eq!(heap.array_ref(array, 63), Ok(first));
        assert_eq!(heap.array_ref(array, 8192), Ok(chain));
        assert_eq!(heap.refs(chain).unwrap(), [last]);
        assert_eq!(heap.scalars(last).unwrap(), [17]);
        assert_eq!(array.ptr().unwrap().card_bytes().unwrap(), [0; 129]);
        heap.collect(&[array]).unwrap();
        // White and its large-only target die. The original leaf remains
        // in the other cells and three additional page slots survive.
        assert_eq!(heap.live_bytes(), base + 2 * SLOT_SIZES[0]);
    }
}

#[test]
fn minor_only_visits_activated_pages_including_old_holes() {
    let mut heap = GcHeap::new();
    let stride = SLOT_SIZES[0];
    let slots = (PAGE_BYTES - DATA_OFFSET) / stride;
    let mut roots = Vec::new();
    for i in 0..4 * slots {
        roots.push(heap.alloc_leaf(0, &[i as u64]).unwrap());
    }
    // Leave two sparse holes among clean full pages.
    roots.remove(slots);
    roots.remove(0);
    // SAFETY: only explicitly retained slots and fresh inputs are read.
    unsafe {
        heap.collect(&roots).unwrap();
        let old_charge = heap.live_bytes();
        assert_eq!(heap.classes.work_pages(Collection::Minor), 1);
        // Exhaust both old holes and start a fresh page. Only one
        // hole's new occupant survives, allowing reuse on the next fill.
        let hole = heap.alloc_leaf(0, &[69]).unwrap();
        let extra = heap.alloc_leaf(0, &[71]).unwrap();
        roots.push(extra);
        heap.alloc_leaf(0, &[73]).unwrap();
        assert_eq!(heap.classes.work_pages(Collection::Minor), 3);
        heap.minor(&roots).unwrap();
        assert_eq!(heap.live_bytes(), old_charge + stride);
        let replacement = heap.alloc_leaf(0, &[77]).unwrap();
        assert_eq!(heap.classes.work_pages(Collection::Minor), 1);
        assert_eq!(replacement, hole);
        roots.push(replacement);
        heap.minor(&roots).unwrap();
        assert_eq!(heap.live_bytes(), 4 * slots * stride);
        assert_eq!(heap.scalars(extra).unwrap(), [71]);
        assert_eq!(heap.scalars(replacement).unwrap(), [77]);
        assert_eq!(heap.classes.work_pages(Collection::Minor), 0);
    }
}

struct UnwindOnDrop(Arc<AtomicUsize>);

impl Drop for UnwindOnDrop {
    fn drop(&mut self) {
        let ordinal = self.0.fetch_add(1, Ordering::Relaxed);
        panic!("cold producer drop {ordinal}");
    }
}

pub(in crate::heap) fn unpublished_producer(drops: &Arc<AtomicUsize>) -> PendingFuture {
    let capture = UnwindOnDrop(Arc::clone(drops));
    PendingFuture::cold(
        ProducerOwner::Worker,
        Ty::builtin(BuiltinType::I32),
        None,
        CancellationToken::default(),
        move |_| {
            drop(capture);
            Ok(())
        },
    )
}

#[test]
fn failed_retirement_preserves_weak_owners_and_drain_propagates_after_commit() {
    let mut heap = GcHeap::new();
    let drops = Arc::new(AtomicUsize::new(0));
    let survivor = heap.alloc_leaf(0, &[19]).unwrap();
    let live = heap.live_bytes();
    let (claimed, _completion) = PendingFuture::new(Ty::builtin(BuiltinType::I32)).unwrap();
    let slot = heap.alloc_pending_future(claimed).unwrap();
    // SAFETY: claim is synchronous while the slot and log entry are fresh.
    let _claimed = unsafe { heap.claim_pending_future(slot) }.unwrap();
    let a = heap
        .alloc_pending_future(unpublished_producer(&drops))
        .unwrap();
    let b = heap
        .alloc_pending_future(unpublished_producer(&drops))
        .unwrap();
    let before = heap.live_bytes();
    // SAFETY: neither aborted trace reclaims anything. After success only
    // survivor is inspected. Claimed metadata is held outside the heap.
    unsafe {
        heap.fail_retirement = true;
        assert_eq!(
            heap.collect_with_weak(&[survivor], |_| panic!("premature weak callback")),
            Err(GcError::AllocationFailure)
        );
        heap.fail_retirement = true;
        assert_eq!(heap.minor(&[survivor]), Err(GcError::AllocationFailure));
        assert_eq!(heap.live_bytes(), before);
        assert_eq!(drops.load(Ordering::Relaxed), 0);
        assert!(heap.pending_future(a).is_some());
        assert!(heap.pending_future(b).is_some());
        let error = catch_unwind(AssertUnwindSafe(|| heap.minor(&[survivor]))).unwrap_err();
        assert_eq!(
            error.downcast_ref::<String>().map(String::as_str),
            Some("cold producer drop 0")
        );
        assert_eq!(drops.load(Ordering::Relaxed), 2);
        assert_eq!(heap.live_bytes(), live);
        assert_eq!(heap.scalars(survivor).unwrap(), [19]);
        heap.collect(&[]).unwrap();
        assert_eq!(heap.live_bytes(), 0);
    }
    drop(heap);
    assert_eq!(drops.load(Ordering::Relaxed), 2);
}

#[test]
fn postcommit_unwind_and_failed_young_retirement_preserve_frozen_owners() {
    let mut heap = GcHeap::new();
    let drops = Arc::new(AtomicUsize::new(0));
    let live = heap.alloc_leaf(0, &[17]).unwrap();
    let hold = heap.live_bytes();
    let retired = heap
        .alloc_pending_future(unpublished_producer(&drops))
        .unwrap();
    let frozen = heap.live_bytes();
    // SAFETY: retire the producer after promotion. Its release unwinds
    // after detachment. Keep only the live leaf as a root from then on.
    unsafe {
        heap.minor(&[live, retired]).unwrap();
        let error = catch_unwind(AssertUnwindSafe(|| heap.start_mark(&[live], 1))).unwrap_err();
        assert_eq!(
            error.downcast_ref::<String>().map(String::as_str),
            Some("cold producer drop 0")
        );
        assert_eq!(drops.load(Ordering::Relaxed), 1);
        assert!(heap.phase.sweeping());
        assert_eq!(heap.live_bytes(), frozen);
        let (pending, _completion) = PendingFuture::new(Ty::builtin(BuiltinType::I32)).unwrap();
        let next = heap.alloc_pending_future(pending).unwrap();
        heap.fail_retirement = true;
        assert_eq!(heap.minor(&[live]), Err(GcError::AllocationFailure));
        assert!(heap.pending_future(next).is_some());
        assert!(heap.phase.sweeping());
        assert_eq!(heap.baseline, frozen);
        heap.minor(&[live]).unwrap();
        assert_eq!(heap.live_bytes(), frozen);
        heap.collect(&[live]).unwrap();
        assert_eq!(heap.live_bytes(), hold);
        assert_eq!(heap.scalars(live).unwrap(), [17]);
    }
    drop(heap);
    assert_eq!(drops.load(Ordering::Relaxed), 1);
}

#[test]
fn major_preparation_failure_respects_the_minor_commit_boundary() {
    let mut heap = GcHeap::new();
    heap.set_young_budget(32);
    heap.major_floor = 32 * 8;
    let (pending, _completion) = PendingFuture::new(Ty::builtin(BuiltinType::I32)).unwrap();
    let old = heap.alloc_pending_future(pending).unwrap();
    // SAFETY: the holder references a live Future in this heap.
    // Only rooted objects will be read after each step.
    // No young weak entry can consume the retirement failure injection.
    unsafe {
        let holder = heap.alloc(0, &[old], &[4; 14]).unwrap();
        heap.collect(&[holder]).unwrap();
        assert_eq!(heap.live_bytes(), 144);
        // Enough promotion for the growth trigger, below the 576 B
        // volume that triggers Major independently of survival.
        let survivor = heap.alloc_leaf(0, &[7; 31]).unwrap();
        let retained = heap.live_bytes();
        heap.alloc_leaf(0, &[1]).unwrap();
        heap.fail_retirement = true;
        assert_eq!(
            heap.collect_due(&[holder, survivor], 0),
            Err(GcError::AllocationFailure)
        );
        assert_eq!(heap.live_bytes(), retained);
        assert!(heap.pending_future(old).is_some());
        assert!(survivor.ptr().unwrap().is_old());

        // 272 bytes before the committed Minor plus 304 now reach the
        // volume trigger. A failed direct full trace must leave both
        // the young root and the eighteen unreachable slots untouched.
        let young = heap.alloc_leaf(0, &[41]).unwrap();
        for _ in 0..18 {
            heap.alloc_leaf(0, &[0]).unwrap();
        }
        let roots = [holder, survivor, young];
        heap.max_live_bytes = heap.live_bytes();
        heap.fail_retirement = true;
        assert_eq!(heap.collect_due(&roots, 1), Err(GcError::AllocationFailure));
        assert_eq!(heap.live_bytes(), retained + 304);
        assert!(!young.ptr().unwrap().is_old());

        // With room for the request, the volume trigger commits a Minor
        // first. Failing the subsequent Major cannot undo that promotion.
        heap.fail_retirement = true;
        assert_eq!(heap.collect_due(&roots, 0), Err(GcError::AllocationFailure));
        assert_eq!(heap.live_bytes(), retained + 16);
        assert!(young.ptr().unwrap().is_old());
        heap.collect_due(&roots, 0).unwrap();
        assert_eq!(heap.live_bytes(), retained + 16);
        assert!(young.ptr().unwrap().is_old());
        assert_eq!(heap.scalars(young).unwrap(), [41]);
        heap.collect(&[survivor]).unwrap();
        assert_eq!(heap.scalars(survivor).unwrap(), [7; 31]);
        heap.collect(&[]).unwrap();
        assert_eq!(heap.live_bytes(), 0);
    }
}

#[test]
fn young_quota_recovery_can_fit_exactly_or_need_a_fresh_full_trace() {
    let mut heap = GcHeap::new();
    let (pending, _completion) = PendingFuture::new(Ty::builtin(BuiltinType::I32)).unwrap();
    let old = heap.alloc_pending_future(pending).unwrap();
    // SAFETY: parent protects the newly allocated Future until the
    // first exact fit. Only keep is read after dropping both owners.
    unsafe {
        let parent = heap.alloc_edge(0, old).unwrap();
        heap.collect(&[parent]).unwrap();
        let keep = heap.alloc_leaf(0, &[7]).unwrap();
        let retained = heap.live_bytes();
        heap.alloc_leaf(0, &[13]).unwrap();
        heap.max_live_bytes = heap.live_bytes();
        let request = heap.live_bytes() - retained;
        // Only a full trace can try to retire the old Future.
        heap.fail_retirement = true;
        heap.collect_due(&[parent, keep], request).unwrap();
        assert!(heap.fail_retirement);
        assert_eq!(heap.live_bytes(), retained);
        assert_eq!(heap.check_allocation(request), Ok(()));
        assert_eq!(
            heap.check_allocation(request + 1),
            Err(GcError::LimitExceeded)
        );

        let floating = heap.alloc_leaf(0, &[19]).unwrap();
        heap.set_ref(parent, 0, floating).unwrap();
        // The dead parent keeps floating alive through the Minor.
        // Failing the fresh full trace cannot undo that commit.
        assert_eq!(
            heap.collect_due(&[keep], request),
            Err(GcError::AllocationFailure)
        );
        assert_eq!(heap.live_bytes(), retained + request);
        assert_eq!(heap.baseline, heap.live_bytes());
        assert!(heap.dirty.parents.is_empty());
        assert_eq!(heap.check_allocation(request), Err(GcError::LimitExceeded));
        heap.collect_due(&[keep], request).unwrap();
        assert_eq!(heap.live_bytes(), request);
        assert_eq!(heap.scalars(keep).unwrap(), [7]);
    }
}

#[test]
fn continuing_with_zero_survival_releases_a_dropped_old_graph() {
    let mut heap = GcHeap::new();
    heap.set_young_budget(64);
    heap.major_floor = 64 * 8;
    let large = heap.alloc_leaf(0, &[3; 256]).unwrap();
    // SAFETY: the first collection owns all roots. None remain afterwards.
    unsafe { heap.collect(&[large]).unwrap() };
    let old = heap.live_bytes();
    for _ in 0..1024 {
        if heap.collection_due() {
            unsafe { heap.collect_due(&[], 0) }.unwrap();
            if heap.live_bytes() == 0 {
                return;
            }
            assert_eq!(heap.live_bytes(), old);
        }
        heap.alloc_leaf(0, &[7]).unwrap();
    }
    panic!("continued allocation left an unreachable old block indefinitely");
}
