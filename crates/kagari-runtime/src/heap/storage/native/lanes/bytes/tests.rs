use kagari_base::cancellation::CancellationToken;

use crate::heap::storage::{
    StringBuilder,
    native::lanes::{
        LaneLayout, LaneValue,
        resize::{NO_REBUILD, ResizeTarget::Preserve},
    },
};

use super::{
    ByteLane, ByteSource, COPY_CHUNK, GcError, GcHeap, LaneError, LaneKind, u8_string_bytes,
};

const TAG: u16 = 31;

fn new_lane(heap: &mut GcHeap, capacity: usize) -> ByteLane<'static> {
    let owner = heap
        .alloc_lane_native(TAG, (), &[LaneLayout::Prefix(LaneKind::U8)])
        .unwrap();
    // SAFETY: the fresh owner is live, and resize does not collect.
    unsafe {
        heap.resize_lane_targets::<(), _>(
            owner,
            TAG,
            None,
            &[Preserve(capacity)],
            &CancellationToken::default(),
            NO_REBUILD,
        )
    }
    .unwrap();
    ByteLane {
        owner,
        tag: TAG,
        guard: None,
    }
}

fn after_checks(mut remaining: usize) -> impl FnMut() -> Result<(), LaneError> {
    move || {
        remaining = remaining.checked_sub(1).ok_or(LaneError::Cancelled)?;
        Ok(())
    }
}

#[test]
fn u8_append_leaves_prefix_capacity_and_revision_unchanged_after_interrupted_copy() {
    let prefix = "é".repeat(COPY_CHUNK / 2);
    let tail = "🙂".repeat(COPY_CHUNK / 4 + 1);
    for initial_capacity in [prefix.len(), prefix.len() + tail.len()] {
        let mut heap = GcHeap::new();
        let lane = new_lane(&mut heap, initial_capacity);
        // SAFETY: the owner is live, and none of these operations can collect.
        unsafe {
            heap.append_u8::<()>(&lane, ByteSource::Text(&prefix), || Ok(()))
                .unwrap();
            let charged = heap.live_bytes();
            let growing = initial_capacity == prefix.len();
            // In place, stop after the first incoming chunk. During growth,
            // stop at the final check, after the entire replacement is written.
            let checks = if growing { 4 } else { 2 };
            assert_eq!(
                heap.append_u8::<()>(&lane, ByteSource::Text(&tail), after_checks(checks)),
                Err(LaneError::Cancelled)
            );
            assert_eq!(heap.live_bytes(), charged);
            heap.read_lane_native::<(), _>(lane.owner, TAG, None, |_, views| {
                assert_eq!(views.lane(0).unwrap().byte_prefix(), prefix.as_bytes());
                assert_eq!(
                    (views.capacity(0), views.revision()),
                    (Ok(initial_capacity), 1)
                );
            })
            .unwrap();
            // A shorter retry must neither observe nor publish canceled tail bytes.
            heap.append_u8::<()>(&lane, ByteSource::Text("!"), || Ok(()))
                .unwrap();
            let snapshot = heap.snapshot_u8::<()>(&lane, || Ok(())).unwrap();
            assert_eq!(heap.string(snapshot).unwrap(), format!("{prefix}!"));
        }
    }
}

#[test]
fn u8_growth_and_snapshot_enforce_exact_peaks_and_snapshot_outlives_builder() {
    let mut heap = GcHeap::new();
    let old_capacity = COPY_CHUNK;
    let new_capacity = 2 * old_capacity;
    let lane = new_lane(&mut heap, old_capacity);
    let prefix = "x".repeat(old_capacity - 1);
    let mut source = StringBuilder::new(4).unwrap();
    source.push("🙂");
    let suffix = heap.finish_string(source).unwrap();
    let text = format!("{prefix}🙂");
    // SAFETY: each collection retains all slots used afterwards; no copy
    // operation collects while borrowing a lane or String.
    unsafe {
        heap.append_u8::<()>(&lane, ByteSource::Text(&prefix), || Ok(()))
            .unwrap();
        let charged = heap.live_bytes();
        assert_eq!(heap.u8_append_bytes::<()>(&lane, 4), Ok(new_capacity));
        // A VM allocation poll can collect between estimation and the copy.
        heap.collect(&[lane.owner, suffix]).unwrap();
        assert_eq!(heap.live_bytes(), charged);
        let append =
            |heap: &mut GcHeap| heap.append_u8::<()>(&lane, ByteSource::String(suffix), || Ok(()));
        heap.max_live_bytes = charged + new_capacity - 1;
        assert_eq!(append(&mut heap), Err(GcError::LimitExceeded.into()));
        assert_eq!(heap.live_bytes(), charged);
        heap.max_live_bytes += 1;
        append(&mut heap).unwrap();
        let grown = charged - old_capacity + new_capacity;
        assert_eq!(heap.live_bytes(), grown);

        let output = u8_string_bytes(text.len()).unwrap();
        heap.max_live_bytes = grown + output - 1;
        assert_eq!(
            heap.snapshot_u8::<()>(&lane, || Ok(())),
            Err(GcError::LimitExceeded.into())
        );
        heap.max_live_bytes += 1;
        assert_eq!(
            heap.snapshot_u8::<()>(&lane, after_checks(2)),
            Err(LaneError::Cancelled)
        );
        assert_eq!(heap.live_bytes(), grown);
        let snapshot = heap.snapshot_u8::<()>(&lane, || Ok(())).unwrap();
        assert_eq!(heap.live_bytes(), grown + output);
        heap.edit_lane_native::<(), _>(lane.owner, TAG, None, |_, mut views| views.truncate(0, 0))
            .unwrap()
            .unwrap();
        heap.append_u8::<()>(&lane, ByteSource::Text("reused"), || Ok(()))
            .unwrap();
        assert_eq!(heap.live_bytes(), grown + output);
        heap.collect(&[snapshot]).unwrap();
        assert_eq!(heap.live_bytes(), output);
        assert_eq!(heap.string(snapshot).unwrap(), text);
    }
}

#[test]
fn u8_snapshot_rejects_non_utf8_without_publication() {
    let mut heap = GcHeap::new();
    let lane = new_lane(&mut heap, 1);
    let charged = heap.live_bytes();
    // SAFETY: the fresh owner is live and these operations do not collect.
    unsafe {
        heap.edit_lane_native::<(), _>(lane.owner, TAG, None, |_, mut views| {
            views.push(0, LaneValue::Scalar(0xff))
        })
        .unwrap()
        .unwrap();
        assert_eq!(
            heap.snapshot_u8::<()>(&lane, || Ok(())),
            Err(LaneError::InvalidValue)
        );
    }
    assert_eq!(heap.live_bytes(), charged);
}
