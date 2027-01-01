use crate::{
    heap::{GcError, GcHeap, GcSlot},
    host::{HostBindings, HostFault, HostStore},
    scalar::ArrayElement,
    vm::{Fault, poll_heap},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_exec::{
    declarations::{
        TypeDeclaration, TypeDef, TypeDefKind,
        host::{HostReflectionPolicy, HostTypeOwnership, HostTypePolicy},
    },
    heap::HEADER,
    layout::{StructFieldLayout, StructLayout, logical::Applications, storage::StorageLayouts},
};
use kagari_types::{
    scalar::BuiltinType::{self, F64, I8, U8, U32, Unit},
    ty::Ty,
    visibility::Visibility,
};

use std::collections::HashMap;

#[cfg(target_pointer_width = "64")]
use super::PackedEnum;
use super::{ArrayInit, ArrayKind, ArrayValue};

fn admit(heap: &mut GcHeap, bytes: usize) -> Result<(), GcError> {
    heap.check_allocation(bytes)
}

fn record(name: &str, fields: impl IntoIterator<Item = Ty>) -> StructLayout {
    let root = DefinitionId::root(ModuleIdentity::single_file("records.kgr")).unwrap();
    let declaration = root.child(DefinitionKind::Struct, name, 0).unwrap();
    let fields = fields
        .into_iter()
        .enumerate()
        .map(|(i, ty)| {
            let name = format!("v{i}");
            StructFieldLayout {
                declaration: declaration.child(DefinitionKind::Field, &name, 0).unwrap(),
                name,
                ty,
                mutable: false,
                visibility: Visibility::Private,
            }
        })
        .collect();
    StructLayout {
        is_value: true,
        declaration,
        arguments: vec![],
        fields,
    }
}

fn applications(records: &[StructLayout], cancel: &CancellationToken) -> Applications {
    let index: HashMap<_, _> = records.iter().map(|s| (s.application(), s)).collect();
    Applications::derive(
        records.iter().map(StructLayout::application),
        |ty| index.get(ty).copied(),
        |_| None,
        [].into_iter(),
        cancel,
    )
    .unwrap()
}

fn products(records: &[StructLayout]) -> StorageLayouts {
    let cancel = CancellationToken::default();
    let applications = applications(records, &cancel);
    StorageLayouts::default()
        .with_products(&applications, &cancel)
        .unwrap()
}

#[test]
fn product_offsets_pack_whole_children_and_preserve_logical_word_order() {
    let packed = record("Packed", [I8, F64, U8, U32].map(Ty::builtin));
    let outer = record(
        "Outer",
        [Ty::builtin(U8), packed.application(), Ty::builtin(U8)],
    );
    let wrapper = record("Wrapper", [packed.application()]);
    let tied = record("Tie", [U8, U32].map(Ty::builtin));
    let empty = record("Empty", []);
    let sparse = record(
        "Sparse",
        [empty.application(), Ty::builtin(Unit), Ty::builtin(U32)],
    );
    let records = [packed, outer, wrapper, tied, empty, sparse];
    let layouts = products(&records);
    let [packed, outer, wrapper, tied, _, sparse] = records
        .each_ref()
        .map(|row| layouts.product_for(&row.application()).unwrap());
    assert_eq!((packed.stride(), packed.alignment()), (16, 8));
    assert_eq!(
        packed.scalar_fields().unwrap().collect::<Vec<_>>(),
        [
            (12, ArrayKind::I8),
            (0, ArrayKind::F64),
            (13, ArrayKind::U8),
            (8, ArrayKind::U32)
        ]
    );
    assert!(std::ptr::eq(packed, wrapper));
    assert_eq!(
        tied.scalar_fields().unwrap().collect::<Vec<_>>(),
        [(0, ArrayKind::U8), (4, ArrayKind::U32)]
    );
    assert_eq!((sparse.words(), sparse.stride()), (2, 4));
    assert_eq!(
        sparse.scalar_fields().unwrap().collect::<Vec<_>>(),
        [(0, ArrayKind::Unit), (0, ArrayKind::U32)]
    );
    assert_eq!((outer.words(), outer.stride()), (6, 24));
    assert!(outer.scalar_fields().is_none());

    // Verify actual bytes independently of read(), including a negative i8,
    // a NaN payload, child padding and the guards on both adjacent rows.
    let words = [3, (-2i64) as u64, 0x7ff8_0000_0000_4321, 9, 0x1234_5678, 5];
    let mut expected = [0xa5; 72];
    expected[24..32].copy_from_slice(&words[2].to_le_bytes());
    expected[32..38].copy_from_slice(&[0x78, 0x56, 0x34, 0x12, 0xfe, 9]);
    expected[40..42].copy_from_slice(&[3, 5]);
    let mut bytes = [0xa5; 72];
    outer.write(&mut bytes[24..48], &words);
    assert_eq!(bytes, expected);
    let mut actual = [0; 6];
    outer.read(&expected[24..48], &mut actual);
    assert_eq!(actual, words);
}

#[test]
fn inline_products_charge_one_backing_including_padding_and_buffer_occupancy() {
    let int = Ty::builtin(BuiltinType::I32);
    let float = Ty::builtin(BuiltinType::F32);
    let point = record("Point", [int.clone(), int.clone()]);
    let pair = record("Pair", [point.application(), point.application()]);
    let mut particle = vec![Ty::builtin(BuiltinType::F64); 6];
    particle.push(int);
    let records = [
        record("PlayerId", [Ty::builtin(BuiltinType::U64)]),
        point,
        record("Coordinates", [float.clone(), float]),
        pair,
        record("Particle", particle),
    ];
    let storage = products(&records);
    let controls: [(usize, usize, &[u64]); 5] = [
        (8, 8, &[u64::MAX]),
        (8, 4, &[i32::MIN as u64, i32::MAX as u64]),
        (8, 4, &[0x8000_0000, 0xffc0_1234]),
        (16, 4, &[1, u64::MAX, 3, 4]),
        (56, 8, &[0, 1, 2, 3, 4, 0x7ff8_0000_0000_1234, u64::MAX]),
    ];
    // Raw u64 and a pair of adjacent i32 words share the same payload
    // size as the first three examples but have just the base header.
    for len in [128, 256] {
        for (kind, count) in [(ArrayKind::U64, len), (ArrayKind::I32, 2 * len)] {
            let mut heap = GcHeap::new();
            heap.alloc_array(kind, count, admit).unwrap();
            assert_eq!(heap.live_bytes(), 8 + 8 * len as usize);
        }
    }
    for (record, (stride, alignment, words)) in records.iter().zip(controls) {
        let plan = storage.product_for(&record.application()).unwrap();
        assert_eq!((plan.stride(), plan.alignment()), (stride, alignment));
        assert_eq!(plan.words(), words.len());
        for len in [128, 256] {
            for buffer in [false, true] {
                let charge = 16 + len * stride + if buffer { len / 8 } else { 0 };
                let mut heap = GcHeap::with_limit(charge);
                let slot = heap
                    .alloc_product_array(plan, len as u32, buffer, |heap, bytes| {
                        assert_eq!(bytes, charge);
                        admit(heap, bytes)
                    })
                    .unwrap();
                // SAFETY: the fresh array stays private through fill, and
                // is the only live root during the explicit collection.
                unsafe {
                    heap.array_fill_product(slot, plan, words).unwrap();
                    heap.collect(&[slot]).unwrap();
                    assert_eq!(heap.live_bytes(), charge);
                    assert_eq!(heap.individual.len(), 1);
                    assert!(heap.refs(slot).unwrap().is_empty());
                    let mut actual = vec![0; words.len()];
                    heap.array_occupied(slot, len - 1).unwrap();
                    heap.array_product(slot, len - 1, plan, &mut actual)
                        .unwrap();
                    assert_eq!(actual, words);
                }
            }
        }
    }
}

#[test]
fn repeated_empty_products_keep_logical_edges_without_expanding_storage() {
    let mut records = vec![record("V0", [])];
    for i in 1..4096 {
        let ty = records.last().unwrap().application();
        records.push(record(&format!("V{i}"), [ty.clone(), ty]));
    }
    records.reverse();
    let cancel = CancellationToken::default();
    let graph = applications(&records, &cancel);
    let storage = StorageLayouts::default()
        .with_products(&graph, &cancel)
        .unwrap();
    let mut edges = 0;
    for layout in &records {
        let ty = layout.application();
        let logical = graph.get(&ty).unwrap();
        edges += logical.cases[0].fields.len();
        let plan = storage.product_for(&ty).unwrap();
        assert_eq!((plan.words(), plan.stride()), (0, 0));
        plan.write(&mut [], &[]);
        plan.read(&[], &mut []);
    }
    assert_eq!(edges, 8190);

    // A unit field has a logical scalar slot but no payload bytes.
    // The two edges must not turn one empty value into a million words.
    let mut units = vec![record("U0", [Ty::builtin(BuiltinType::Unit)])];
    for i in 1..=20 {
        let ty = units.last().unwrap().application();
        units.push(record(&format!("U{i}"), [ty.clone(), ty]));
    }
    let layouts = products(&units);
    assert_eq!(
        layouts
            .product_for(&units[0].application())
            .unwrap()
            .stride(),
        0
    );
    if let Some(plan) = layouts.product_for(&units[20].application()) {
        assert!(
            plan.words() <= 1,
            "{} words for an empty value",
            plan.words()
        );
    }
}

#[test]
fn product_bitmap_follows_overlapping_payloads_and_keeps_boundary_neighbors() {
    let record = record("PlayerId", [Ty::builtin(BuiltinType::U64)]);
    let ty = record.application();
    let storage = products(&[record]);
    let plan = storage.product_for(&ty).unwrap();
    // Only the occupied bits push the 62-element Buffer beyond a page slot.
    let mut limited = GcHeap::with_limit(512);
    assert_eq!(
        limited.alloc_product_array(plan, 62, true, admit),
        Err(GcError::LimitExceeded)
    );
    assert_eq!(limited.live_bytes(), 0);
    limited.alloc_product_array(plan, 62, false, admit).unwrap();
    assert_eq!(limited.live_bytes(), 512);
    let mut heap = GcHeap::new();
    let slot = heap.alloc_product_array(plan, 137, true, admit).unwrap();
    let mut expected = [None; 137];
    // SAFETY: these arrays contain only u64 products, and admit never collects.
    unsafe {
        let check = |heap: &GcHeap, slot, expected: &[Option<u64>]| {
            for (index, &item) in expected.iter().enumerate() {
                let mut value = [99];
                let result = heap.array_product(slot, index, plan, &mut value);
                assert_eq!(result, heap.array_occupied(slot, index));
                assert_eq!(result, item.map(|_| ()).ok_or(GcError::InvalidSlot));
                assert_eq!(value, [item.unwrap_or(99)], "index {index}");
            }
        };
        check(&heap, slot, &expected);
        for (i, cell) in expected.iter_mut().enumerate() {
            if i % 5 != 2 {
                let word = if i == 64 { u64::MAX } else { i as u64 };
                heap.array_insert_product(slot, i, 0, plan, &[word])
                    .unwrap();
                *cell = Some(word);
            }
        }
        for (from, to, count) in [(3, 12, 122), (18, 1, 117), (8, 0, 127)] {
            heap.array_copy(slot, from, slot, to, count).unwrap();
            expected.copy_within(from..from + count, to);
            check(&heap, slot, &expected);
        }
        assert_eq!(
            heap.array_insert_product(slot, 63, 74, plan, &[0]),
            Err(GcError::InvalidIndex)
        );
        check(&heap, slot, &expected);
        heap.array_insert_product(slot, 63, 73, plan, &[u64::MAX])
            .unwrap();
        expected.copy_within(63..136, 64);
        expected[63] = Some(u64::MAX);
        heap.array_release(slot, 118, 14, false).unwrap();
        expected[118..132].fill(None);
        heap.array_swap(slot, 63, 128).unwrap();
        expected.swap(63, 128);
        check(&heap, slot, &expected);
        heap.array_shift_left(slot, 61, 74, false).unwrap();
        expected.copy_within(62..136, 61);
        expected[135] = None;
        check(&heap, slot, &expected);
        let grown = heap.alloc_product_array(plan, 200, true, admit).unwrap();
        heap.array_fill_product(grown, plan, &[0]).unwrap();
        heap.array_copy(slot, 0, grown, 0, expected.len()).unwrap();
        check(&heap, grown, &expected);
        assert_eq!(heap.array_occupied(grown, expected.len()), Ok(()));
        let prefix = heap.alloc_product_array(plan, 63, false, admit).unwrap();
        heap.array_copy(grown, 137, prefix, 0, 63).unwrap();
        check(&heap, prefix, &[Some(0); 63]);
    }
}

#[test]
fn product_range_fill_preserves_boundary_bits_even_without_payload_bytes() {
    let records = [
        record("Pair", [U8, U32].map(Ty::builtin)),
        record("UnitField", [Ty::builtin(Unit)]),
        record("Empty", []),
    ];
    let storage = products(&records);
    let [pair, unit, empty] = records
        .each_ref()
        .map(|row| storage.product_for(&row.application()).unwrap());
    assert_eq!((unit.stride(), empty.stride()), (0, 0));
    let cases: [(_, &[u64], &[u64]); 3] = [
        (pair, &[7, 0x1234_5678], &[9, 0xabcd_ef01]),
        (unit, &[0], &[0]),
        (empty, &[], &[]),
    ];
    for (plan, first, second) in cases {
        let mut heap = GcHeap::new();
        let slot = heap.alloc_product_array(plan, 27, true, admit).unwrap();
        let mut expected = [None; 27];
        // SAFETY: the private Buffer stays live. Invalid spans must be
        // rejected before encoding or changing any occupancy bits.
        unsafe {
            let wrong = [0; 3];
            assert_eq!(
                heap.array_fill_product_range(slot, 26, 2, plan, &wrong),
                Err(GcError::InvalidIndex)
            );
            assert_eq!(
                heap.array_fill_product_range(slot, 1, 2, plan, &wrong),
                Err(GcError::InvalidSlot)
            );
            if plan.stride() != 0 {
                assert_eq!(
                    heap.array_fill_product_range(slot, 1, 2, empty, &[]),
                    Err(GcError::InvalidSlot)
                );
            }
            heap.array_fill_product_range(slot, 27, 0, plan, &wrong)
                .unwrap();
            for (start, count, words) in [
                (0, 1, first),
                (7, 2, first),
                (26, 1, first),
                (8, 16, second),
                (6, 13, first),
                (24, 3, second),
            ] {
                heap.array_fill_product_range(slot, start, count, plan, words)
                    .unwrap();
                expected[start..start + count].fill(Some(words));
                let mut actual = vec![u64::MAX; plan.words()];
                for (index, item) in expected.iter().enumerate() {
                    let result = heap.array_product(slot, index, plan, &mut actual);
                    assert_eq!(result, heap.array_occupied(slot, index));
                    if let Some(value) = item {
                        result.unwrap();
                        assert_eq!(actual.as_slice(), *value, "index {index}");
                    } else {
                        assert_eq!(result, Err(GcError::InvalidSlot), "index {index}");
                    }
                }
            }
        }
    }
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
    // On 32-bit hosts the 126-slot payload fits the largest page
    // class but the two card bytes force an individual allocation.
    #[cfg(target_pointer_width = "64")]
    let cut = [(63, 512), (64, 528)];
    #[cfg(target_pointer_width = "32")]
    let cut = [(125, 512), (126, 516)];
    // SAFETY: vacant reference Buffers have no outgoing edges.
    unsafe {
        for (slots, charge) in cut {
            let mut short = GcHeap::with_limit(charge - 1);
            assert_eq!(
                short.alloc_array(ArrayKind::Ref, slots, admit),
                Err(GcError::LimitExceeded)
            );
            assert_eq!(short.live_bytes(), 0);
            let mut heap = GcHeap::with_limit(charge);
            let array = heap.alloc_array(ArrayKind::Ref, slots, admit).unwrap();
            assert_eq!(heap.live_bytes(), charge);
            assert_eq!(
                array.ptr().unwrap().card_bytes(),
                match slots {
                    63 => None,
                    64 => Some(&[0][..]),
                    _ => Some(&[0, 0][..]),
                }
            );
            heap.collect(&[]).unwrap();
            assert_eq!(heap.live_bytes(), 0);
        }
    }
}

#[cfg(target_pointer_width = "64")]
#[test]
fn packed_range_fill_keeps_zero_reserved_for_vacancies() {
    let mut heap = GcHeap::new();
    let layout = PackedEnum::new(2, None).unwrap();
    let buffer = heap.alloc_array(layout.kind(), 4, admit).unwrap();
    let first = GcSlot::inline_enum(0, None).unwrap();
    let value = ArrayValue::element_ref(first, Some(layout)).unwrap();
    assert!(matches!(
        ArrayValue::element_ref(GcSlot::NULL, Some(layout)),
        Err(GcError::InvalidSlot)
    ));
    // SAFETY: this is the linked scalar storage for the packed immediate.
    unsafe {
        heap.array_fill_range(buffer, 1, 2, value).unwrap();
        let codes = [0, 1, 2, 3].map(|i| heap.array_scalar(buffer, i).unwrap());
        assert_eq!(codes, [0, 1, 1, 0]);
        let hole = Err(GcError::InvalidSlot);
        let values = [0, 1, 2, 3].map(|i| heap.array_element_ref(buffer, i, Some(layout)));
        assert_eq!(values, [hole, Ok(first), Ok(first), hole]);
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
            heap.array_shift_right(dst, 0, 3, ArrayValue::Wide(255, 0)),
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
        assert_eq!(
            heap.array_fill_range(dst, 1, 2, ArrayValue::Wide(255, 0)),
            Err(GcError::InvalidSlot)
        );
        assert_eq!(read(&heap), [Ok(alternate), hole, Ok(empty), Ok([254, 0])]);
        heap.array_fill_range(dst, 1, 2, ArrayValue::wide(full).unwrap())
            .unwrap();
        assert_eq!(
            read(&heap),
            [Ok(alternate), Ok(full), Ok(full), Ok([254, 0])]
        );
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
        heap.array_fill_range(empty, 0, 0, ArrayValue::Scalar(1))
            .unwrap();
        heap.array_fill_range(units, 0, last + 1, ArrayValue::Scalar(0))
            .unwrap();
        assert_eq!(
            heap.array_fill_range(units, last, 1, ArrayValue::Scalar(1)),
            Err(GcError::InvalidSlot)
        );
        assert_eq!(heap.array_range(units, last + 1, 0), Ok(()));
        assert_eq!(
            heap.array_range(units, last + 1, 1),
            Err(GcError::InvalidIndex)
        );
        #[cfg(target_pointer_width = "64")]
        for (start, count) in [(1 << 32, 0), (0, 1 << 32)] {
            assert_eq!(
                heap.array_fill_range(units, start, count, ArrayValue::Scalar(0)),
                Err(GcError::InvalidIndex)
            );
        }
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
        let record = record("Empty", []);
        let ty = record.application();
        let storage = products(&[record]);
        let plan = storage.product_for(&ty).unwrap();
        let mut heap = GcHeap::with_limit(32);
        let buffer = heap.alloc_product_array(plan, 65, true, admit).unwrap();
        heap.array_insert_product(buffer, 64, 0, plan, &[]).unwrap();
        heap.array_swap(buffer, 64, 0).unwrap();
        heap.array_product(buffer, 0, plan, &mut []).unwrap();
        assert_eq!(heap.array_occupied(buffer, 64), Err(GcError::InvalidSlot));
        heap.array_release(buffer, 0, 1, false).unwrap();
        assert_eq!(
            heap.array_product(buffer, 0, plan, &mut []),
            Err(GcError::InvalidSlot)
        );
        assert_eq!(heap.array_occupied(buffer, 65), Err(GcError::InvalidIndex));
    }
}

#[test]
fn numeric_array_loans_preserve_the_live_tail_and_exact_bits() {
    fn check<T: ArrayElement + Copy>(kind: ArrayKind, initial: T, replacement: T) {
        let mut heap = GcHeap::new();
        for len in [0, 3, 513] {
            let values = ArrayInit::RepeatScalar(kind, initial.encode(), len);
            // SAFETY: scalar initialization carries no edges.
            let slot = unsafe { heap.init_array(values, admit) }.unwrap();
            let address = slot.ptr().unwrap().addr() + HEADER as usize;
            // SAFETY: each initialized array stays live without collection.
            // The exclusive loan ends before reading the same tail again.
            unsafe {
                let view = heap.array_slice_mut::<T>(slot).unwrap();
                assert_eq!(view.as_ptr().addr(), address);
                assert_eq!(view.len(), len as usize);
                if let Some(last) = view.last_mut() {
                    assert_eq!(last.encode(), initial.encode());
                    *last = replacement;
                    assert_eq!(
                        heap.array_scalar(slot, len as usize - 1).unwrap(),
                        replacement.encode()
                    );
                }
                let shared = heap.array_slice::<T>(slot).unwrap();
                assert_eq!(shared.as_ptr().addr(), address);
                assert_eq!(
                    shared.last().map(|v| v.encode()),
                    (len != 0).then(|| replacement.encode())
                );
            }
        }
    }

    check(ArrayKind::U8, 0, u8::MAX);
    check(ArrayKind::I8, -1, i8::MIN);
    check(ArrayKind::U16, 0, u16::MAX);
    check(ArrayKind::I16, -1, i16::MIN);
    check(ArrayKind::U32, 0, u32::MAX);
    check(ArrayKind::I32, -1, i32::MIN);
    check(ArrayKind::U64, 0, u64::MAX);
    check(ArrayKind::I64, -1, i64::MIN);
    check(ArrayKind::F32, -0.0, f32::from_bits(0x7fc0_1234));
    check(ArrayKind::F64, -0.0, f64::from_bits(0x7ff8_0000_0000_1234));
}

#[test]
fn range_fill_checks_bounds_before_the_seed_and_needs_no_spare_slot() {
    let mut heap = GcHeap::new();
    let slot = heap.alloc_array(ArrayKind::I16, 4, admit).unwrap();
    // SAFETY: this live scalar tail is exclusive. Noncanonical seeds must
    // never be truncated into elements, even at the last slot.
    unsafe {
        heap.array_fill(slot, ArrayValue::Scalar(17)).unwrap();
        let read = |heap: &GcHeap| [0, 1, 2, 3].map(|i| heap.array_scalar(slot, i).unwrap() as i64);
        for (start, count) in [(4, 1), (5, 0), (3, 2), (usize::MAX, 0), (1, usize::MAX)] {
            assert_eq!(
                heap.array_range(slot, start, count),
                Err(GcError::InvalidIndex)
            );
            assert_eq!(
                heap.array_fill_range(slot, start, count, ArrayValue::Scalar(0xfffe)),
                Err(GcError::InvalidIndex)
            );
        }
        assert_eq!(heap.array_range(slot, 4, 0), Ok(()));
        heap.array_fill_range(slot, 4, 0, ArrayValue::Scalar(0xfffe))
            .unwrap();
        assert_eq!(heap.array_range(slot, 1, 3), Ok(()));
        assert_eq!(
            heap.array_fill_range(slot, 1, 3, ArrayValue::Scalar(0xfffe)),
            Err(GcError::InvalidSlot)
        );
        assert_eq!(read(&heap), [17; 4]);
        heap.array_fill_range(slot, 1, 3, ArrayValue::Scalar(-2_i64 as u64))
            .unwrap();
        assert_eq!(read(&heap), [17, -2, -2, -2]);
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
        assert_eq!(
            heap.array_slice::<u8>(bytes).unwrap(),
            "\u{1f642}".as_bytes()
        );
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
            assert_eq!(
                heap.array_fill_range(slot, 0, 1, ArrayValue::Scalar(bad)),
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
        assert!(
            heap.try_repeat_ref(source, 3, heap.reservation_ceiling())
                .is_some()
        );
        let before = heap.live_bytes();
        assert_eq!(before, baseline + 2 * charged);
        heap.collect_after_next_allocation();
        assert!(
            heap.try_repeat_ref(source, 3, heap.reservation_ceiling())
                .is_none()
        );
        assert_eq!(heap.live_bytes(), before);
        heap.collect(&[source]).unwrap();
        assert_eq!(heap.live_bytes(), baseline);

        // 1,025 slots need 17 card bytes before rounding to pointer alignment.
        let bytes = (8 + 1025 * size_of::<GcSlot>() + 17).next_multiple_of(align_of::<GcSlot>());
        heap.set_young_budget(bytes);
        let rejected = heap.init_array(init, |heap, upcoming| {
            assert_eq!(upcoming, bytes);
            assert!(!heap.collection_due_for(upcoming - 1));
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

#[test]
fn copying_an_expired_proxy_remembers_the_edge_without_reviving_the_slot() {
    let declaration = DefinitionId::root(ModuleIdentity::single_file("array-host"))
        .unwrap()
        .child(DefinitionKind::HostType, "Counter", 0)
        .unwrap();
    let mut bindings = HostBindings::default();
    let schema = bindings
        .install_type::<i32>(TypeDeclaration {
            declaration,
            definition: TypeDef {
                name: "Counter".to_owned(),
                kind: TypeDefKind::Host(HostTypePolicy {
                    ownership: HostTypeOwnership::HostRoot,
                    reflection: HostReflectionPolicy::Metadata,
                }),
                generic_params: Vec::new(),
                bounds: Vec::new(),
                fields: Vec::new(),
                variants: Vec::new(),
            },
        })
        .unwrap();
    let mut store = HostStore::new(&bindings);
    let mut heap = GcHeap::new();
    let buffer = heap.alloc_array(ArrayKind::Ref, 65, admit).unwrap();
    // SAFETY: promote the sole live object before allocating the proxy.
    unsafe { heap.collect(&[buffer]) }.unwrap();
    let baseline = heap.live_bytes();
    let (array, handle) = store
        .scope_host(&schema, &mut 13, |access, scoped| {
            let handle = access
                .admit_scoped(&scoped, schema.ty())
                .unwrap()
                .readonly();
            let proxy = heap.alloc_host_handle(handle).unwrap();
            // SAFETY: the allocation check cannot collect the fresh proxy.
            let array = unsafe { heap.init_array(ArrayInit::Refs(&[proxy]), admit) }.unwrap();
            (array, handle)
        })
        .unwrap();
    let replacement = store.insert_host(&schema, 42).unwrap();
    // SAFETY: both tails are live and have the same exact element type.
    // Only the old Buffer retains the young proxy across the minor collection.
    unsafe {
        heap.array_copy(array, 0, buffer, 64, 1).unwrap();
        assert_eq!(buffer.ptr().unwrap().card_bytes(), Some(&[0, 1][..]));
        heap.minor(&[buffer]).unwrap();
        let edge = heap.array_ref(buffer, 64).unwrap();
        assert_eq!(heap.host_handle(edge), Some(handle));
        assert_eq!(
            store.access().validate_ingress(handle, schema.ty()),
            Err(HostFault::StaleHandle)
        );
        store
            .access()
            .validate_ingress(replacement, schema.ty())
            .unwrap();
        heap.array_release(buffer, 64, 1, false).unwrap();
        heap.collect(&[buffer]).unwrap();
        assert_eq!(heap.array_ref(buffer, 64), Err(GcError::InvalidSlot));
        assert_eq!(heap.live_bytes(), baseline);
    }
}

#[test]
fn reference_range_fill_dirties_only_written_cards_and_survives_log_failure() {
    let mut heap = GcHeap::new();
    let buffer = heap.alloc_array(ArrayKind::Ref, 193, admit).unwrap();
    let ptr = buffer.ptr().unwrap();
    // SAFETY: the Buffer is rooted across each stop and its committed
    // edges are the only roots for the two young leaves.
    unsafe {
        heap.collect(&[buffer]).unwrap();
        let child = heap.alloc_leaf(0, &[11]).unwrap();
        heap.array_fill_range(buffer, 193, 0, ArrayValue::Ref(GcSlot::NULL))
            .unwrap();
        assert_eq!(
            heap.array_fill_range(buffer, 192, 2, ArrayValue::Ref(child)),
            Err(GcError::InvalidIndex)
        );
        assert_eq!(
            heap.array_fill_range(buffer, 127, 2, ArrayValue::Ref(GcSlot::NULL)),
            Err(GcError::InvalidSlot)
        );
        assert_eq!(heap.array_ref(buffer, 192), Err(GcError::InvalidSlot));
        assert_eq!(ptr.card_bytes().unwrap(), [0; 4]);
        assert!(heap.dirty.parents.is_empty());
        heap.array_fill_range(buffer, 127, 2, ArrayValue::Ref(child))
            .unwrap();
        assert_eq!(ptr.card_bytes().unwrap(), [0, 1, 1, 0]);
        assert_eq!(heap.dirty.parents, [ptr]);
        heap.minor(&[buffer]).unwrap();
        assert_eq!(heap.scalars(child).unwrap(), &[11]);
        let hole = Err(GcError::InvalidSlot);
        let neighbors = [126, 127, 128, 129].map(|i| heap.array_ref(buffer, i));
        assert_eq!(neighbors, [hole, Ok(child), Ok(child), hole]);

        let next = heap.alloc_leaf(0, &[29]).unwrap();
        heap.fail_next_dirty_append();
        heap.array_fill_range(buffer, 191, 2, ArrayValue::Ref(next))
            .unwrap();
        assert!(heap.dirty.full_required);
        assert!(heap.dirty.parents.is_empty());
        assert_eq!(ptr.card_bytes().unwrap(), [0, 0, 1, 1]);
        poll_heap(&mut heap, &[buffer], 0).unwrap();
        assert!(!heap.dirty.full_required);
        assert_eq!(ptr.card_bytes().unwrap(), [0; 4]);
        assert_eq!(heap.array_ref(buffer, 190), hole);
        assert_eq!(heap.array_ref(buffer, 191), Ok(next));
        assert_eq!(heap.array_ref(buffer, 192), Ok(next));
        assert_eq!(heap.scalars(next).unwrap(), &[29]);
    }
}

#[test]
fn committed_reference_ranges_survive_log_and_mark_failure() {
    let mut heap = GcHeap::with_limit(2048);
    // SAFETY: the private Buffer is the only incoming root. Each child
    // used after a stop has a committed edge in that Buffer.
    unsafe {
        let buffer = heap.alloc_array(ArrayKind::Ref, 129, admit).unwrap();
        let ptr = buffer.ptr().unwrap();
        let cards = || <[u8; 3]>::try_from(ptr.card_bytes().unwrap()).unwrap();
        let child = heap.alloc_leaf(0, &[73]).unwrap();
        heap.array_set_value(buffer, 0, ArrayValue::Ref(child))
            .unwrap();
        assert_eq!(cards(), [0; 3]);
        heap.collect(&[buffer]).unwrap();
        heap.array_copy(buffer, 129, buffer, 129, 0).unwrap();
        assert_eq!(
            heap.array_copy(buffer, 1, buffer, 128, 2),
            Err(GcError::InvalidIndex)
        );
        assert!(heap.dirty.parents.is_empty());

        heap.array_swap(buffer, 0, 128).unwrap();
        assert_eq!(cards(), [1, 0, 1]);
        assert_eq!(heap.dirty.parents.len(), 1);
        heap.minor(&[buffer]).unwrap();
        heap.array_shift_right(buffer, 63, 1, ArrayValue::Ref(child))
            .unwrap();
        assert_eq!(cards(), [1, 1, 0]);
        heap.minor(&[buffer]).unwrap();
        heap.array_copy(buffer, 126, buffer, 127, 2).unwrap();
        assert_eq!(cards(), [0, 1, 1]);
        heap.minor(&[buffer]).unwrap();
        heap.array_shift_left(buffer, 63, 2, false).unwrap();
        assert_eq!(cards(), [1, 1, 0]);
        let next = heap.alloc_leaf(0, &[95]).unwrap();
        heap.array_fill(buffer, ArrayValue::Ref(next)).unwrap();
        assert_eq!(cards(), [1; 3]);
        assert_eq!(heap.dirty.parents.len(), 1);
        heap.collect(&[buffer]).unwrap();

        let last = heap.alloc_leaf(0, &[29]).unwrap();
        heap.fail_next_dirty_append();
        heap.array_set_ref(buffer, 64, last).unwrap();
        heap.array_set_ref(buffer, 128, last).unwrap();
        assert!(heap.dirty.full_required);
        assert_eq!(heap.reservation_ceiling(), 0);
        assert!(heap.dirty.parents.is_empty());
        assert_eq!(cards(), [0, 1, 1]);
        heap.fail_mark_growth = true;
        // Even an empty heap could not admit this request. Keep the log
        // failure latched until the next admissible rooted poll.
        assert!(matches!(
            poll_heap(&mut heap, &[buffer], 2049),
            Err(Fault::Heap(GcError::LimitExceeded))
        ));
        assert!(matches!(
            poll_heap(&mut heap, &[buffer], 0),
            Err(Fault::Heap(GcError::AllocationFailure))
        ));
        assert!(heap.dirty.full_required);
        assert_eq!(cards(), [0, 1, 1]);
        let before = heap.live_bytes();
        poll_heap(&mut heap, &[buffer], 0).unwrap();
        assert_eq!(heap.live_bytes(), before);
        assert!(!heap.dirty.full_required);
        assert_eq!(cards(), [0; 3]);
        assert_eq!(heap.array_ref(buffer, 64).unwrap(), last);
        assert_eq!(heap.scalars(last).unwrap(), &[29]);
        assert_eq!(heap.array_ref(buffer, 127).unwrap(), next);
    }
}

#[test]
fn physical_card_cut_and_sole_edge_move_do_not_depend_on_the_page_cut() {
    for slots in [63, 64, 65] {
        let mut heap = GcHeap::new();
        let buffer = heap.alloc_array(ArrayKind::Ref, slots, admit).unwrap();
        // SAFETY: the buffer is rooted across every stop. After the
        // move its last element is the only surviving path to the leaf.
        unsafe {
            let ptr = buffer.ptr().unwrap();
            heap.collect(&[buffer]).unwrap();
            let leaf = heap.alloc_leaf(0, &[42]).unwrap();
            let last = slots as usize - 1;
            heap.array_set_ref(buffer, last - 1, leaf).unwrap();
            heap.array_swap(buffer, last - 1, last).unwrap();
            let bytes = match slots {
                63 => None,
                64 => Some(&[1][..]),
                _ => Some(&[1, 1][..]),
            };
            assert_eq!(ptr.card_bytes(), bytes);
            assert_eq!(heap.dirty.parents, [ptr]);
            heap.minor(&[buffer]).unwrap();
            assert_eq!(heap.array_ref(buffer, last - 1), Err(GcError::InvalidSlot));
            assert_eq!(heap.array_ref(buffer, last), Ok(leaf));
            assert_eq!(heap.scalars(leaf).unwrap(), &[42]);
            heap.fail_next_dirty_append();
            heap.array_set_ref(buffer, last, leaf).unwrap();
            assert!(heap.dirty.full_required);
            heap.collect(&[buffer]).unwrap();
            #[cfg(feature = "gc-stats")]
            assert_eq!(heap.metrics.cleared, bytes.map_or(0, <[u8]>::len));
            assert!(
                ptr.card_bytes()
                    .is_none_or(|cards| cards.iter().all(|&v| v == 0))
            );
        }
    }
}
