use kagari_base::cancellation::CancellationToken;
use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;

use crate::heap::{
    GcError, GcHeap, GcSlot,
    storage::native::lanes::{LaneError, LaneKind, LaneLayout, LaneValue},
};

use super::{
    NO_REBUILD, RebuildLanes,
    ResizeTarget::{Keep, Preserve, RebuildU32},
};

#[test]
fn rebuild_rolls_back_peak_admission_allocation_fault_and_cancellation() {
    const TAG: u16 = 3;
    const OLD: u32 = 81;
    const ELEMENT: i64 = -39;
    let kinds =
        [LaneKind::U32, LaneKind::I64, LaneKind::Ref, LaneKind::U32].map(LaneLayout::Prefix);
    let mut heap = GcHeap::new();
    let cancel = CancellationToken::default();
    let owner = heap.alloc_lane_native(TAG, (), &kinds).unwrap();
    let child = heap.alloc_leaf(0, &[93]).unwrap();
    let roots = heap.scoped_reserve(2).unwrap();
    let bucket_capacity = 1031;
    let ref_capacity = 4;
    let targets = &[
        RebuildU32(bucket_capacity),
        Preserve(1),
        Preserve(ref_capacity),
        Preserve(2),
    ];
    // SAFETY: both objects are freshly allocated. Owner is scoped; the input
    // child root is replaced by the lane edge before collecting below.
    unsafe {
        heap.scoped_set(roots, owner);
        heap.scoped_set(roots + 1, child);
        heap.resize_lane_targets::<(), _>(
            owner,
            TAG,
            None,
            &[
                Preserve(bucket_capacity),
                Preserve(1),
                Preserve(1),
                Preserve(1),
            ],
            &cancel,
            NO_REBUILD,
        )
        .unwrap();
        heap.edit_lane_native::<(), _>(owner, TAG, None, |_, mut lanes| {
            lanes.push(0, LaneValue::Scalar(u64::from(OLD))).unwrap();
            lanes.push(1, LaneValue::Scalar(ELEMENT as u64)).unwrap();
            lanes.push(2, LaneValue::Ref(roots + 1)).unwrap();
            lanes.push(3, LaneValue::Scalar(57)).unwrap();
            lanes.mark_structural().unwrap();
        })
        .unwrap();
        heap.scoped_truncate(roots + 1);

        let baseline = heap.live_bytes();
        let peak_delta =
            (bucket_capacity + 2) * size_of::<u32>() + ref_capacity * size_of::<GcSlot>();
        assert_eq!(
            heap.lane_target_bytes::<()>(owner, TAG, None, targets),
            Ok(peak_delta)
        );
        let unchanged = |heap: &mut GcHeap| {
            assert_eq!(heap.live_bytes(), baseline);
            let out = heap.scoped_reserve(1).unwrap();
            heap.read_lane_native::<(), _>(owner, TAG, None, |_, mut views| {
                assert_eq!(views.revision(), 1);
                assert_eq!(views.len(0), Ok(1));
                assert_eq!(views.capacity(0), Ok(bucket_capacity));
                assert_eq!(views.get(0, 0, None), Ok(LaneValue::Scalar(u64::from(OLD))));
                assert_eq!(views.len(2), Ok(1));
                assert_eq!(views.capacity(2), Ok(1));
                assert_eq!(views.get(2, 0, Some(out)), Ok(LaneValue::Ref(out)));
                assert_eq!(views.capacity(3), Ok(1));
                assert_eq!(views.len(3), Ok(1));
                assert_eq!(views.get(3, 0, None), Ok(LaneValue::Scalar(57)));
            })
            .unwrap();
            assert_eq!(heap.scoped_slot(out), child);
            heap.scoped_truncate(out);
        };

        // A provider can reject an append even when no backing block changes.
        assert_eq!(
            heap.resize_lane_targets::<(), LaneError>(
                owner,
                TAG,
                None,
                &[Keep; 4],
                &cancel,
                Some(|loan: RebuildLanes<'_>| {
                    assert_eq!(loan.old_scalar(LaneKind::U32, 0, 0), Ok(u64::from(OLD)));
                    Err(LaneError::RevisionOverflow)
                })
            ),
            Err(LaneError::RevisionOverflow)
        );
        unchanged(&mut heap);

        heap.max_live_bytes = baseline + peak_delta - 1;
        assert_eq!(
            heap.resize_lane_targets::<(), LaneError>(
                owner,
                TAG,
                None,
                targets,
                &cancel,
                Some(|_: RebuildLanes<'_>| -> Result<(), LaneError> {
                    panic!("failed staging must not call rebuild")
                })
            ),
            Err(GcError::LimitExceeded.into())
        );
        unchanged(&mut heap);
        heap.max_live_bytes += 1;
        heap.fail_lane_allocation_at = Some(2);
        assert_eq!(
            heap.resize_lane_targets::<(), LaneError>(
                owner,
                TAG,
                None,
                targets,
                &cancel,
                Some(|_: RebuildLanes<'_>| -> Result<(), LaneError> {
                    panic!("injected failure must not call rebuild")
                })
            ),
            Err(GcError::AllocationFailure.into())
        );
        unchanged(&mut heap);

        assert_eq!(
            heap.resize_lane_targets::<(), LaneError>(
                owner,
                TAG,
                None,
                targets,
                &cancel,
                Some(|mut loan: RebuildLanes<'_>| {
                    loan.set_u32(0, 0, 99)?;
                    loan.set_u32(3, 0, 101)
                })
            ),
            Err(LaneError::InvalidValue)
        );
        unchanged(&mut heap);
        if EXECUTION_CANCELLATION {
            let cancelled = CancellationToken::default();
            assert_eq!(
                heap.resize_lane_targets::<(), LaneError>(
                    owner,
                    TAG,
                    None,
                    targets,
                    &cancelled,
                    Some(|mut loan: RebuildLanes<'_>| {
                        loan.set_u32(0, bucket_capacity - 1, 77)?;
                        cancelled.cancel();
                        assert_eq!(loan.check_cancel(), Err(LaneError::Cancelled));
                        Ok(()) // The transaction also observes cancellation at commit.
                    })
                ),
                Err(LaneError::Cancelled)
            );
            unchanged(&mut heap);
        }

        heap.resize_lane_targets::<(), LaneError>(
            owner,
            TAG,
            None,
            targets,
            &cancel,
            Some(|mut loan: RebuildLanes<'_>| {
                assert_eq!(loan.old_scalar(LaneKind::U32, 0, 0), Ok(u64::from(OLD)));
                assert_eq!(loan.old_scalar(LaneKind::I64, 1, 0), Ok(ELEMENT as u64));
                assert_eq!(
                    loan.old_scalar(LaneKind::U32, 1, 0),
                    Err(LaneError::InvalidValue)
                );
                assert_eq!(
                    loan.old_scalar(LaneKind::U32, 0, 1),
                    Err(GcError::InvalidIndex.into())
                );
                assert_eq!(
                    loan.set_u32(0, bucket_capacity, 5),
                    Err(GcError::InvalidIndex.into())
                );
                assert_eq!(loan.staged_u32(0, 0), Ok(0));
                loan.set_u32(0, bucket_capacity - 1, OLD)?;
                assert_eq!(loan.staged_u32(0, bucket_capacity - 1), Ok(OLD));
                Ok(())
            }),
        )
        .unwrap();
        assert_eq!(
            heap.live_bytes(),
            baseline + (ref_capacity - 1) * size_of::<GcSlot>() + size_of::<u32>()
        );
        heap.collect(&[]).unwrap();
        assert_eq!(heap.scalars(child).unwrap(), [93]);
        let out = heap.scoped_reserve(1).unwrap();
        heap.read_lane_native::<(), _>(owner, TAG, None, |_, mut views| {
            assert_eq!(views.revision(), 1);
            assert_eq!(views.len(0), Ok(bucket_capacity));
            assert_eq!(views.capacity(0), Ok(bucket_capacity));
            for index in 0..bucket_capacity - 1 {
                assert_eq!(views.get(0, index, None), Ok(LaneValue::Scalar(0)));
            }
            assert_eq!(
                views.get(0, bucket_capacity - 1, None),
                Ok(LaneValue::Scalar(u64::from(OLD)))
            );
            assert_eq!(views.get(1, 0, None), Ok(LaneValue::Scalar(ELEMENT as u64)));
            assert_eq!(views.len(2), Ok(1));
            assert_eq!(views.capacity(2), Ok(ref_capacity));
            assert_eq!(views.get(2, 0, Some(out)), Ok(LaneValue::Ref(out)));
            assert_eq!(views.capacity(3), Ok(2));
            assert_eq!(views.len(3), Ok(1));
            assert_eq!(views.get(3, 0, None), Ok(LaneValue::Scalar(57)));
        })
        .unwrap();
        assert_eq!(heap.scoped_slot(out), child);
    }
}
