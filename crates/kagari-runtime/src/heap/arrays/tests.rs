use crate::{
    heap::{GcError, GcHeap, GcSlot},
    vm::{Fault, poll_heap},
};

use super::{ArrayInit, ArrayKind, ArrayValue};

fn admit(heap: &mut GcHeap, bytes: usize) -> Result<(), GcError> {
    heap.check_allocation(bytes)
}

#[test]
fn packed_widths_charge_the_actual_page_or_individual_layout() {
    for (kind, width, bits) in [
        (ArrayKind::I8, 1, -128_i64 as u64),
        (ArrayKind::I16, 2, -32768_i64 as u64),
        (ArrayKind::I32, 4, i32::MIN as u64),
        (ArrayKind::F32, 4, 0xffc0_0001),
        (ArrayKind::U64, 8, u64::MAX),
    ] {
        let limit = 504 / width;
        let mut heap = GcHeap::with_limit(512);
        // SAFETY: inputs are canonical scalars. Each array remains live until
        // its last use, and the forced poll below owns all live roots.
        unsafe {
            let array = heap
                .init_array(ArrayInit::RepeatScalar(kind, bits, limit), admit)
                .unwrap();
            assert_eq!(heap.live_bytes(), 512);
            assert!(heap.individual.is_empty());
            assert_eq!(heap.array_len(array), Ok(limit as usize));
            assert_eq!(heap.array_scalar(array, limit as usize - 1), Ok(bits));
            assert_eq!(
                heap.array_scalar(array, limit as usize),
                Err(GcError::InvalidIndex)
            );
            assert!(matches!(
                heap.alloc_array(kind, 1, |heap, bytes| poll_heap(heap, &[array], bytes)),
                Err(Fault::Heap(GcError::LimitExceeded))
            ));
            assert_eq!(heap.array_scalar(array, 0), Ok(bits));
            let fresh = heap
                .alloc_array(kind, limit, |heap, bytes| poll_heap(heap, &[], bytes))
                .unwrap();
            assert_eq!(heap.array_scalar(fresh, 0), Ok(0));
            heap.collect(&[]).unwrap();
            assert_eq!(
                heap.alloc_array(kind, limit + 1, admit),
                Err(GcError::LimitExceeded)
            );
            assert_eq!(heap.live_bytes(), 0);
            let mut heap = GcHeap::with_limit(520);
            let array = heap.alloc_array(kind, limit + 1, admit).unwrap();
            heap.collect(&[array]).unwrap();
            assert_eq!(heap.individual.len(), 1);
            assert_eq!(heap.live_bytes(), 512 + width.max(4) as usize);
        }
    }
}

#[test]
fn wide_boundary_preserves_vacancy_and_unaligned_payloads_through_moves() {
    // 56 nine-byte slots and the header exactly fill the last page class.
    // At 57 slots only the complete object rounds up to four-byte alignment.
    let mut heap = GcHeap::with_limit(524);
    let empty = [0, 0];
    let full = [254, u64::MAX];
    let alternate = [254, 0x8040_2010_0804_0200];
    // SAFETY: these words have no edges. The only collecting calls below
    // supply every live array explicitly, and admit cannot collect.
    unsafe {
        let repeated = heap
            .init_array(ArrayInit::RepeatWide(full, 56), admit)
            .unwrap();
        assert!(heap.individual.is_empty());
        assert_eq!(heap.live_bytes(), 512);
        assert_eq!(heap.array_wide(repeated, 55), Ok(full));
        assert_eq!(heap.array_wide(repeated, 56), Err(GcError::InvalidIndex));
        heap.collect(&[]).unwrap();
        let large = heap.alloc_array(ArrayKind::Wide, 57, admit).unwrap();
        assert_eq!(heap.live_bytes(), 524);
        assert_eq!(heap.array_wide(large, 56), Err(GcError::InvalidSlot));
        heap.array_fill(large, ArrayValue::wide(alternate).unwrap())
            .unwrap();
        heap.collect(&[large]).unwrap();
        assert!(heap.refs(large).unwrap().is_empty());
        assert_eq!(heap.array_wide(large, 56), Ok(alternate));
        heap.collect(&[]).unwrap();

        let src = heap.alloc_array(ArrayKind::Wide, 3, admit).unwrap();
        for (index, pair) in [empty, full, alternate].into_iter().enumerate() {
            heap.array_set_wide(src, index, pair).unwrap();
        }
        let dst = heap.alloc_array(ArrayKind::Wide, 4, admit).unwrap();
        heap.array_copy(src, 0, dst, 0, 3).unwrap();
        let read = |heap: &GcHeap| [0, 1, 2, 3].map(|i| heap.array_wide(dst, i));
        let hole = Err(GcError::InvalidSlot);
        // A tag that would wrap to the vacant code must fail before memmove.
        assert_eq!(
            dst.array().unwrap().insert(0, 3, ArrayValue::Wide(255, 0)),
            Err(GcError::InvalidSlot)
        );
        assert_eq!(dst.array().unwrap().scalar(0), Err(GcError::InvalidSlot));
        assert_eq!(heap.array_ref(dst, 0), Err(GcError::InvalidSlot));
        assert_eq!(read(&heap), [Ok(empty), Ok(full), Ok(alternate), hole]);
        heap.array_shift_right(dst, 0, 3, ArrayValue::wide(full).unwrap())
            .unwrap();
        heap.array_swap(dst, 1, 3).unwrap();
        assert_eq!(read(&heap), [Ok(full), Ok(alternate), Ok(full), Ok(empty)]);
        heap.array_shift_left(dst, 0, 3, false).unwrap();
        heap.array_release(dst, 1, 1, false).unwrap();
        heap.array_set_wide(dst, 3, [254, 0]).unwrap();
        assert_eq!(read(&heap), [Ok(alternate), hole, Ok(empty), Ok([254, 0])]);
    }
}

#[test]
fn zero_width_is_not_an_uninhabited_value() {
    let mut heap = GcHeap::with_limit(32);
    let units = heap.alloc_array(ArrayKind::Unit, u32::MAX, admit).unwrap();
    let empty = heap.alloc_array(ArrayKind::Never, 0, admit).unwrap();
    assert_eq!(
        heap.alloc_array(ArrayKind::Never, 1, admit),
        Err(GcError::InvalidSlot)
    );
    assert_eq!(heap.live_bytes(), 32);
    // SAFETY: both slots are fresh and no operation here can collect.
    unsafe {
        assert_eq!(heap.array_scalar(empty, 0), Err(GcError::InvalidIndex));
        let last = u32::MAX as usize - 1;
        heap.array_set_scalar(units, last, 0).unwrap();
        assert_eq!(heap.array_scalar(units, last), Ok(0));
        assert_eq!(
            heap.array_set_scalar(units, last, 1),
            Err(GcError::InvalidSlot)
        );
        assert_eq!(
            heap.array_scalar(units, last + 1),
            Err(GcError::InvalidIndex)
        );
    }
}

#[test]
fn checked_scalar_stores_and_physical_moves_preserve_canonical_bits() {
    let mut heap = GcHeap::new();
    // SAFETY: no collection or reentry occurs while these local slots are live.
    unsafe {
        let src = heap
            .init_array(
                ArrayInit::Scalars(ArrayKind::I16, &[1, -2_i64 as u64, 3]),
                admit,
            )
            .unwrap();
        let dst = heap.alloc_array(ArrayKind::I16, 4, admit).unwrap();
        heap.array_copy(src, 0, dst, 0, 3).unwrap();
        heap.array_copy(dst, 0, dst, 1, 3).unwrap();
        let read = |heap: &GcHeap| [0, 1, 2, 3].map(|i| heap.array_scalar(dst, i).unwrap() as i64);
        assert_eq!(read(&heap), [1, 1, -2, 3]);
        heap.array_copy(dst, 1, dst, 0, 3).unwrap();
        heap.array_release(dst, 3, 1, false).unwrap();
        assert_eq!(read(&heap), [1, -2, 3, 3]);
        heap.array_copy(dst, 4, dst, 4, 0).unwrap();
        assert_eq!(
            heap.array_copy(src, 1, dst, 0, 3),
            Err(GcError::InvalidIndex)
        );
        assert_eq!(
            heap.array_copy(src, 0, dst, 2, 3),
            Err(GcError::InvalidIndex)
        );
        assert_eq!(
            heap.array_release(dst, 1, usize::MAX, false),
            Err(GcError::InvalidIndex)
        );
        let bytes = heap.alloc_array(ArrayKind::U8, 4, admit).unwrap();
        heap.write_bytes(bytes, 0, "\u{1f642}".as_bytes()).unwrap();
        assert_eq!(
            heap.write_bytes(bytes, 1, "\u{1f642}".as_bytes()),
            Err(GcError::InvalidIndex)
        );
        assert_eq!(
            heap.write_bytes(bytes, usize::MAX, &[]),
            Err(GcError::InvalidIndex)
        );
        heap.write_bytes(bytes, 4, &[]).unwrap();
        assert_eq!(heap.array_bytes(bytes).unwrap(), "\u{1f642}".as_bytes());
        let unsigned = heap.alloc_array(ArrayKind::U16, 1, admit).unwrap();
        assert_eq!(
            heap.array_copy(unsigned, 0, dst, 1, 1),
            Err(GcError::InvalidSlot)
        );
        assert_eq!(
            heap.array_set_scalar(dst, 1, 0xfffe),
            Err(GcError::InvalidSlot)
        );
        assert_eq!(read(&heap), [1, -2, 3, 3]);
        for (kind, good, bad) in [
            (ArrayKind::Bool, 1, 2),
            (ArrayKind::Char, 0x10ffff, 0xd800),
            (ArrayKind::U8, 255, 256),
            (ArrayKind::F32, 0x8000_0000, 1 << 32),
        ] {
            let slot = heap.alloc_array(kind, 1, admit).unwrap();
            heap.array_set_scalar(slot, 0, good).unwrap();
            assert_eq!(
                heap.array_set_scalar(slot, 0, bad),
                Err(GcError::InvalidSlot)
            );
            assert_eq!(heap.array_scalar(slot, 0), Ok(good));
        }
    }
}

#[test]
fn repeated_edges_and_scoped_buffer_holes_survive_only_until_release() {
    let mut heap = GcHeap::new();
    let source = heap.alloc_leaf(0, &[37]).unwrap();
    let baseline = heap.live_bytes();
    let init = ArrayInit::RepeatRef(source, 1025);
    // SAFETY: the poll protects the sole incoming edge. Subsequent collections
    // retain the array or the scoped buffer, never an unregistered local copy.
    unsafe {
        // An attached class is reusable only while a poll would be a no-op.
        // A miss must leave the same charge for the collecting instruction.
        let small = ArrayInit::RepeatRef(source, 3);
        heap.init_array(small, admit).unwrap();
        let charged = heap.live_bytes() - baseline;
        assert!(heap.try_repeat_ref(source, 3).is_some());
        let before = heap.live_bytes();
        assert_eq!(before, baseline + 2 * charged);
        heap.collect_after_next_allocation();
        assert!(heap.try_repeat_ref(source, 3).is_none());
        assert_eq!(heap.live_bytes(), before);
        heap.collect(&[source]).unwrap();
        assert_eq!(heap.live_bytes(), baseline);

        let bytes = 8 + 1025 * size_of::<GcSlot>();
        heap.set_min_gc_threshold(baseline + bytes);
        let rejected = heap.init_array(init, |heap, upcoming| {
            assert_eq!(upcoming, bytes);
            assert!(heap.collection_due_for(upcoming));
            heap.collect(&[source])?;
            Err(Fault::Cancelled)
        });
        assert!(matches!(rejected, Err(Fault::Cancelled)));
        assert_eq!(heap.live_bytes(), baseline);
        let array = heap
            .init_array(init, |heap, _| heap.collect(&[source]))
            .unwrap();
        heap.collect(&[array]).unwrap();
        assert_eq!(heap.live_bytes(), baseline + bytes);
        assert_eq!(heap.refs(array).unwrap(), [source; 1025]);
        let base = heap.scoped_reserve(1).unwrap();
        let buffer = heap
            .alloc_array(ArrayKind::Ref, 1025, |heap, bytes| {
                poll_heap(heap, &[array], bytes)
            })
            .unwrap();
        heap.scoped_set(base, buffer);
        assert_eq!(heap.array_ref(buffer, 1024), Err(GcError::InvalidSlot));
        assert_eq!(
            heap.array_set_ref(buffer, 0, GcSlot::NULL),
            Err(GcError::InvalidSlot)
        );
        heap.array_copy(array, 1024, buffer, 1022, 1).unwrap();
        let none = GcSlot::inline_enum(0, None).unwrap_or_else(|| heap.alloc_leaf(0, &[]).unwrap());
        heap.array_set_ref(buffer, 1023, none).unwrap();
        heap.array_copy(buffer, 1021, buffer, 1022, 3).unwrap();
        heap.collect(&[]).unwrap();
        assert_eq!(heap.array_ref(buffer, 1022), Err(GcError::InvalidSlot));
        assert_eq!(heap.array_ref(buffer, 1024), Ok(none));
        let retained = heap.array_ref(buffer, 1023).unwrap();
        assert_eq!(heap.scalars(retained).unwrap(), &[37]);
        let before = heap.live_bytes();
        heap.array_release(buffer, 1023, 1, false).unwrap();
        heap.collect(&[]).unwrap();
        assert_eq!(heap.live_bytes(), before - baseline);
        assert_eq!(heap.array_ref(buffer, 1023), Err(GcError::InvalidSlot));
        assert_eq!(heap.array_ref(buffer, 1024), Ok(none));
        heap.scoped_truncate(base);
        heap.collect(&[]).unwrap();
        assert_eq!(heap.live_bytes(), 0);
    }
}
