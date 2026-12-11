use kagari_base::cancellation::CancellationToken;

use crate::heap::storage::native::lanes::{LaneAccess, LaneLayout};

use super::*;

const TAG: u16 = 17;

#[test]
fn wrapped_ref_ring_stages_both_runs_and_releases_popped_edges() {
    let mut heap = GcHeap::new();
    let owner = heap
        .alloc_lane_native(TAG, (), &[LaneLayout::Ring(LaneKind::Ref)])
        .unwrap();
    let at = RingLane {
        owner,
        tag: TAG,
        guard: None,
        index: 0,
        kind: LaneKind::Ref,
    };
    let roots = heap.scoped_reserve(3).unwrap();
    let input = roots + 1;
    let out = roots + 2;
    let push = |front| RingEdit::Push {
        front,
        value: LaneValue::Ref(input),
    };
    let observed = |heap: &mut GcHeap, expected: &[&[GcSlot]]| {
        let mut runs = expected.iter();
        // SAFETY: the test keeps the owner rooted for every trace check.
        unsafe {
            heap.visit_edges(owner, &mut |slots| {
                assert_eq!(Some(slots), runs.next().copied());
                Ok(())
            })
        }
        .unwrap();
        assert!(runs.next().is_none());
    };
    let pop = |heap: &mut GcHeap, front, out| {
        // SAFETY: owner and output are protected by the active root scope.
        unsafe {
            heap.edit_lane_native::<(), _>(owner, TAG, None, |_, mut views| {
                views.ring_pop(0, front, Some(out))
            })
        }
        .unwrap()
        .unwrap()
    };
    // SAFETY: root each allocation before the first safepoint or use as input.
    // Weak checks inspect each removed slot only before it has been swept.
    unsafe {
        heap.scoped_set(roots, owner);
        heap.edit_ring::<()>(&at, RingEdit::Reserve(5), || Ok(()))
            .unwrap();
        let children = [0, 1, 2, 3, 4, 5, 6, 7, 8].map(|n| heap.alloc_leaf(0, &[n]).unwrap());
        for &child in &children[..5] {
            heap.scoped_set(input, child);
            heap.edit_ring::<()>(&at, push(false), || Ok(())).unwrap();
        }
        for &child in &children[..3] {
            assert_eq!(pop(&mut heap, true, out), Some(LaneValue::Ref(out)));
            assert_eq!(heap.scoped_slot(out), child);
        }
        for &child in &children[5..7] {
            heap.scoped_set(input, child);
            heap.edit_ring::<()>(&at, push(false), || Ok(())).unwrap();
        }
        observed(&mut heap, &[&children[3..5], &children[5..7]]);
        heap.scoped_set(input, children[7]);
        heap.edit_ring::<()>(&at, push(false), || Ok(())).unwrap();

        heap.scoped_set(input, children[8]);
        let bytes = heap.live_bytes();
        let extra = 10 * size_of::<GcSlot>();
        assert_eq!(heap.ring_edit_bytes::<()>(&at, push(true)), Ok(extra));
        heap.max_live_bytes = bytes + extra - 1;
        assert_eq!(
            heap.edit_ring::<()>(&at, push(true), || Ok(())),
            Err(GcError::LimitExceeded.into())
        );
        heap.max_live_bytes += 1;
        let cancel = CancellationToken::default();
        let mut checks = 0;
        assert_eq!(
            heap.edit_ring::<()>(&at, push(true), || {
                checks += 1;
                if checks == 3 {
                    cancel.cancel();
                }
                // This injected copy failure is independent of automatic checks.
                cancel.check().map_err(|_| LaneError::Cancelled)
            }),
            Err(LaneError::Cancelled)
        );
        assert_eq!(heap.live_bytes(), bytes);
        observed(&mut heap, &[&children[3..5], &children[5..8]]);
        heap.read_lane_native::<(), _>(owner, TAG, None, |_, views| {
            assert_eq!((views.ring_len(0), views.revision()), (Ok(5), 11));
        })
        .unwrap();

        heap.edit_ring::<()>(&at, push(true), || Ok(())).unwrap();
        assert_eq!(heap.live_bytes(), bytes + 5 * size_of::<GcSlot>());
        observed(&mut heap, &[&children[8..], &children[3..8]]);
        heap.scoped_set(input, GcSlot::NULL);
        heap.scoped_set(out, GcSlot::NULL);
        heap.collect_with_weak(&[], |marked| {
            assert!(children[..3].iter().all(|&slot| !marked.is_marked(slot)));
            assert!(children[3..].iter().all(|&slot| marked.is_marked(slot)));
        })
        .unwrap();

        for (front, child, physical, root) in
            [(true, children[8], 9, input), (false, children[7], 4, out)]
        {
            assert_eq!(pop(&mut heap, front, root), Some(LaneValue::Ref(root)));
            assert_eq!(heap.scoped_slot(root), child);
            heap.read_lane_native::<(), _>(owner, TAG, None, |_, views| {
                // This slot was initialized by the preceding push or copy.
                assert_eq!(
                    views.ring(0).unwrap().refs_at(physical..physical + 1),
                    &[GcSlot::NULL]
                );
            })
            .unwrap();
        }
        observed(&mut heap, &[&children[3..7]]);
        heap.collect_with_weak(&[], |marked| {
            assert!(marked.is_marked(children[7]));
            assert!(marked.is_marked(children[8]));
        })
        .unwrap();
        heap.scoped_set(input, GcSlot::NULL);
        heap.scoped_set(out, GcSlot::NULL);
        heap.collect_with_weak(&[], |marked| {
            assert!(!marked.is_marked(children[7]));
            assert!(!marked.is_marked(children[8]));
        })
        .unwrap();
        heap.edit_lane_native::<(), _>(owner, TAG, None, |_, mut views| views.ring_clear(0))
            .unwrap()
            .unwrap();
        observed(&mut heap, &[]);
        heap.collect_with_weak(&[], |marked| {
            assert!(children[3..7].iter().all(|&slot| !marked.is_marked(slot)));
        })
        .unwrap();
        heap.scoped_truncate(roots);
        heap.collect(&[]).unwrap();
        assert_eq!(heap.live_bytes(), 0);
    }
}

#[test]
fn unit_ring_keeps_zero_bytes_and_checks_large_offsets_and_revision() {
    let mut heap = GcHeap::new();
    let owner = heap
        .alloc_lane_native(TAG, (), &[LaneLayout::Ring(LaneKind::Unit)])
        .unwrap();
    let at = RingLane {
        owner,
        tag: TAG,
        guard: None,
        index: 0,
        kind: LaneKind::Unit,
    };
    let push = |front| RingEdit::Push {
        front,
        value: LaneValue::Unit,
    };
    let bytes = heap.live_bytes();
    // SAFETY: the freshly allocated owner remains live without a safepoint.
    unsafe {
        heap.edit_lane_native::<(), _>(owner, TAG, None, |_, mut views| {
            assert_eq!(views.ring_pop(0, true, None), Ok(None));
            assert_eq!(views.revision(), 0);
            assert_eq!(views.get(0, 0, None), Err(LaneError::InvalidValue));
        })
        .unwrap();
        heap.edit_ring::<()>(&at, RingEdit::Reserve(usize::MAX), || Ok(()))
            .unwrap();
        for front in [false, true, false] {
            heap.edit_ring::<()>(&at, push(front), || Ok(())).unwrap();
        }
        assert_eq!(heap.live_bytes(), bytes);
        heap.edit_lane_native::<(), _>(owner, TAG, None, |_, mut views| {
            assert_eq!(views.ring_len(0), Ok(3));
            assert_eq!(views.ring_get(0, 2, None), Ok(LaneValue::Unit));
            assert_eq!(
                views.ring_get(0, 3, None),
                Err(GcError::InvalidIndex.into())
            );
            let LaneAccess::Write(lanes, revision) = &mut views.access else {
                unreachable!()
            };
            **revision = u64::MAX;
            assert_eq!(lanes[0].live_ranges(), [usize::MAX - 1..usize::MAX, 0..2]);
            assert_eq!(
                views.ring_pop(0, false, None),
                Err(LaneError::RevisionOverflow)
            );
            assert_eq!(views.ring_clear(0), Err(LaneError::RevisionOverflow));
            assert_eq!(views.ring_len(0), Ok(3));
        })
        .unwrap();
        assert_eq!(
            heap.edit_ring::<()>(&at, push(false), || Ok(())),
            Err(LaneError::RevisionOverflow)
        );
        heap.edit_lane_native::<(), _>(owner, TAG, None, |_, mut views| {
            let LaneAccess::Write(lanes, revision) = &mut views.access else {
                unreachable!()
            };
            **revision = 3;
            // Unit slots need no bytes; a logically full maximum-size ring is valid.
            lanes[0].len = usize::MAX;
        })
        .unwrap();
        assert_eq!(
            heap.edit_ring::<()>(&at, push(true), || Ok(())),
            Err(GcError::LayoutOverflow.into())
        );
        heap.read_lane_native::<(), _>(owner, TAG, None, |_, views| {
            assert_eq!((views.ring_len(0), views.revision()), (Ok(usize::MAX), 3));
        })
        .unwrap();
        assert_eq!(heap.live_bytes(), bytes);
    }
}
