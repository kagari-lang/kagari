use crate::code::tests::patch;
use std::{
    collections::HashMap,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::Arc,
    thread,
};

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_exec::declarations::{
    TypeDeclaration, TypeDef, TypeDefKind,
    host::{HostReflectionPolicy, HostTypeOwnership, HostTypePolicy},
};
use kagari_types::{scalar::BuiltinType, ty::Ty};

#[cfg(all(target_pointer_width = "64", target_endian = "little"))]
use crate::code::tests::describe_closure;
use crate::{
    code::{
        BodyIndex, ProgramImage, Published, Selection,
        tests::{calling_product, i32_constant, verify},
    },
    heap::page::{DATA_OFFSET, PAGE_BYTES, PageHeader, SLOT_SIZES},
    host::{HostBindings, HostStore},
    task::{PendingFuture, PendingOutcome},
    vm::Value,
};

use super::{
    GcError, GcHeap, GcSlot, InterfaceReceiver, ObjectLayout,
    callables::{Callable, CallerSlot},
    collection::Collection,
    storage::{NativeTail, ShortLiteral},
    strings::StringLiteralPool,
};

pub(in crate::heap) mod generations;

#[test]
#[ignore = "repeated half-live chain stress"]
fn heap_stress() {
    const ROUNDS: usize = 100;
    const NODES: usize = 4096;
    let mut heap = GcHeap::new();
    for round in 0..ROUNDS {
        let mut head = GcSlot::NULL;
        let mut survivor = GcSlot::NULL;
        for index in 0..NODES {
            // SAFETY: head is a same-heap edge, and allocating cannot collect.
            head = unsafe { heap.alloc(0, &[head], &[index as u64]) }.unwrap();
            if index == NODES / 2 - 1 {
                survivor = head;
            }
        }
        // SAFETY: a live half-chain survives. A full trace every fourth
        // round also checks old garbage from the preceding Minor stops.
        unsafe {
            if round % 4 == 3 {
                heap.collect(&[survivor]).unwrap();
            } else {
                heap.minor(&[survivor]).unwrap();
                if round % 4 == 0 {
                    heap.start_mark(&[survivor], 512).unwrap();
                } else {
                    heap.advance_mark(&[survivor], 0, 768).unwrap();
                }
                assert_eq!(heap.phase.marking(), round % 4 != 2);
            }
        }
        assert_eq!(
            unsafe { heap.scalars(survivor) }.unwrap(),
            [(NODES / 2 - 1) as u64]
        );
    }
    // SAFETY: no earlier roots are used after this final sweep.
    unsafe { heap.collect(&[]) }.unwrap();
    assert_eq!(heap.live_bytes, 0);
}

#[test]
fn page_string_polls_before_fill_and_charges_only_complete_text() {
    let mut heap = GcHeap::with_limit(16);
    for (len, size) in [(505, 516), (72, 128)] {
        let denied = heap.build_string(
            len,
            |heap, bytes| {
                assert_eq!(bytes, size);
                heap.check_allocation(bytes)
            },
            |_, _| unreachable!(),
        );
        assert_eq!(denied, Err(GcError::LimitExceeded));
    }
    heap.fail_object_allocation = true;
    let failed = heap.build_string(8, |_, _| Ok::<_, GcError>(()), |_, _| unreachable!());
    assert_eq!(failed, Err(GcError::AllocationFailure));

    let slot = heap
        .build_string(
            8,
            |heap, bytes| {
                assert_eq!(bytes, 16);
                // SAFETY: the heap is empty at this allocation poll.
                unsafe { heap.collect(&[]) }
            },
            |heap, mut out| {
                out.push("κ");
                assert_eq!(heap.live_bytes(), 0);
                out.push("agari!");
                Ok(())
            },
        )
        .unwrap();
    assert_eq!(heap.live_bytes, 16);
    assert_eq!(heap.check_allocation(1), Err(GcError::LimitExceeded));
    assert!(heap.individual.is_empty());
    // SAFETY: the exact result stays rooted until its final use.
    unsafe {
        heap.collect(&[slot]).unwrap();
        assert_eq!(heap.string(slot), Ok("κagari!"));
        heap.collect(&[]).unwrap();
    }
    assert_eq!(heap.live_bytes, 0);
    assert!(heap.check_allocation(16).is_ok());
}

#[test]
fn interrupted_string_leaves_the_next_slot_free_across_word_and_page_cuts() {
    // Next allocation in the same word, at the last bit or at the last slot.
    for (filled, length, words, stride, same_page) in [
        (1, 400, 32, 512, true),
        (63, 8, 1, 16, true),
        (6, 400, 32, 512, false),
    ] {
        let mut heap = GcHeap::new();
        for _ in 1..filled {
            heap.alloc_leaf(0, &[11; 32][..words]).unwrap();
        }
        let peer = heap.alloc_leaf(0, &[71; 32][..words]).unwrap();
        let fill = |heap: &mut GcHeap, unwind: bool| {
            heap.build_string(
                length,
                |_, bytes| {
                    assert_eq!(bytes, stride);
                    Ok(())
                },
                |_, mut out| {
                    out.push("κ");
                    if unwind {
                        panic!("interrupted copy");
                    }
                    Err(GcError::InvalidSlot)
                },
            )
        };
        assert_eq!(fill(&mut heap, false), Err(GcError::InvalidSlot));
        let panic = catch_unwind(AssertUnwindSafe(|| fill(&mut heap, true))).unwrap_err();
        assert_eq!(panic.downcast_ref::<&str>(), Some(&"interrupted copy"));
        assert_eq!(heap.live_bytes, filled * stride);
        let reused = heap.alloc_leaf(0, &[23; 32][..words]).unwrap();
        assert_eq!(address(reused), address(peer) + stride);
        let next = heap.alloc_leaf(0, &[37; 32][..words]).unwrap();
        assert_eq!(page_of(address(next)) == page_of(address(peer)), same_page);
        if same_page {
            assert_eq!(address(next), address(reused) + stride);
        }
        // SAFETY: retain the two initialized leaves through the collection.
        unsafe {
            heap.collect(&[peer, reused]).unwrap();
            assert_eq!(heap.live_bytes, 2 * stride);
            assert_eq!(heap.scalars(peer).unwrap(), &[71; 32][..words]);
            assert_eq!(heap.scalars(reused).unwrap(), &[23; 32][..words]);
        }
    }
}

#[test]
fn interface_boxes_trace_only_reference_receivers() {
    let mut heap = GcHeap::new();
    let receiver = heap.alloc_leaf(0, &[42]).unwrap();
    let unrooted = heap.alloc_leaf(0, &[99]).unwrap();
    let bits = address(unrooted) as u64;
    // SAFETY: the receiver is a live same-heap edge. The box is its only root
    // path during collection; weak inspection runs before any slot is freed.
    unsafe {
        let boxed = heap
            .alloc_interface(3, InterfaceReceiver::Ref(receiver))
            .unwrap();
        let scalar = heap
            .alloc_interface(4, InterfaceReceiver::Scalar(bits))
            .unwrap();
        heap.collect_with_weak(&[boxed, scalar], |marked| {
            assert!(marked.is_marked(receiver));
            assert!(!marked.is_marked(unrooted));
        })
        .unwrap();
        let (table, recovered) = heap.interface(boxed).unwrap();
        assert_eq!(table, 3);
        assert_eq!(recovered, InterfaceReceiver::Ref(receiver));
        assert_eq!(heap.scalars(receiver).unwrap(), &[42]);
        assert_eq!(
            heap.interface(scalar),
            Some((4, InterfaceReceiver::Scalar(bits)))
        );
        heap.collect(&[]).unwrap();
    }
    assert_eq!(heap.live_bytes, 0);
}

fn address(slot: GcSlot) -> usize {
    slot.ptr().unwrap().addr()
}

fn page_of(address: usize) -> usize {
    address & !(PAGE_BYTES - 1)
}

#[test]
fn native_reservation_preserves_the_canonical_failure_and_collection_point() {
    let mut heap = GcHeap::with_limit(32);
    let first = heap.alloc_leaf(0, &[3]).unwrap();
    heap.fail_object_allocation = true;
    assert!(
        heap.reserve_existing(0, heap.reservation_ceiling())
            .is_none()
    );
    assert_eq!(heap.alloc_leaf(0, &[7]), Err(GcError::AllocationFailure));
    // The next charge equals both limits. Pressure must win here.
    heap.set_young_budget(32);
    assert!(
        heap.reserve_existing(0, heap.reservation_ceiling())
            .is_none()
    );
    assert_eq!(heap.live_bytes, 16);
    // SAFETY: the rooted leaf has survived every collection.
    unsafe { heap.collect(&[first]).unwrap() };
    // The same charge at the hard limit alone must succeed.
    heap.set_young_budget(64);
    let layout = ObjectLayout::new(0, 1).unwrap();
    let ptr = heap
        .reserve_existing(0, heap.reservation_ceiling())
        .unwrap();
    // SAFETY: this exclusive 16-byte slot fits the one-word leaf.
    unsafe { ptr.initialize(layout, 0, &[], &[7], false) };
    let second = GcSlot::from_ptr(ptr);
    assert_eq!(address(second), address(first) + 16);
    assert!(
        heap.reserve_existing(0, heap.reservation_ceiling())
            .is_none()
    );
    assert_eq!(heap.alloc_leaf(0, &[9]), Err(GcError::LimitExceeded));
    assert_eq!(heap.live_bytes, 32);
}

#[test]
fn exact_page_geometry_and_reuse_of_partial_pages() {
    assert_eq!(size_of::<PageHeader>(), 128);
    assert_eq!(SLOT_SIZES, [16, 32, 48, 64, 128, 256, 512]);
    for (stride, count) in SLOT_SIZES.into_iter().zip([248, 124, 82, 62, 31, 15, 7]) {
        let mut heap = GcHeap::new();
        let scalars = vec![11; (stride - 8) / size_of::<u64>()];
        let class = SLOT_SIZES.iter().position(|&size| size == stride).unwrap();
        assert_eq!(GcHeap::bitmap(class).unwrap().stride as usize, stride);
        let layout = ObjectLayout::new(0, scalars.len()).unwrap();
        let slots: Vec<_> = (0..=count)
            .map(|index| {
                if index == 0 || index == count {
                    assert!(
                        heap.reserve_existing(class, heap.reservation_ceiling())
                            .is_none()
                    );
                } else if index % 2 == 1 || index == count - 1 {
                    let ptr = heap
                        .reserve_existing(class, heap.reservation_ceiling())
                        .unwrap();
                    // SAFETY: the page stride fits this exact leaf. No
                    // intervening operation can observe the reservation.
                    unsafe { ptr.initialize(layout, 3, &[], &scalars, false) };
                    return GcSlot::from_ptr(ptr);
                }
                heap.alloc_leaf(3, &scalars).unwrap()
            })
            .collect();
        assert_eq!(heap.live_bytes, (count + 1) * stride);
        let first_page = page_of(address(slots[0]));
        for (index, &slot) in slots[..count].iter().enumerate() {
            assert_eq!(address(slot), first_page + 128 + index * stride);
            // SAFETY: these allocations have not reached a safepoint.
            assert_eq!(unsafe { heap.scalars(slot) }.unwrap(), scalars);
        }
        let other_page = page_of(address(slots[count]));
        assert_ne!(first_page, other_page);
        assert_eq!(address(slots[count]), other_page + DATA_OFFSET);

        let midpoint = count / 2;
        let hole = address(slots[midpoint]);
        let surviving: Vec<_> = slots
            .iter()
            .copied()
            .filter(|&slot| slot != slots[midpoint])
            .collect();
        // SAFETY: all supplied roots are still live; the omitted slot is never dereferenced again.
        unsafe { heap.collect(&surviving).unwrap() };
        assert_eq!(heap.live_bytes, count * stride);
        let replacement = (0..count)
            .find_map(|_| {
                let slot = heap.alloc_leaf(4, &scalars).unwrap();
                (address(slot) == hole).then_some(slot)
            })
            .expect("sweep must make the hole available for allocation");
        // SAFETY: only the fresh pointer to the reused address is used to dereference it.
        assert_eq!(unsafe { heap.layout_tag(replacement) }, Ok(4));
    }
}

#[test]
fn sweep_shares_live_credit_across_active_classes_and_returns_idle_pages() {
    let mut heap = GcHeap::new();
    let stride = SLOT_SIZES[2];
    let count = (PAGE_BYTES - DATA_OFFSET) / stride;
    let words = [42; 4];
    let mut roots: Vec<_> = (0..count)
        .map(|_| heap.alloc_leaf(1, &words).unwrap())
        .collect();
    let fill_page = |heap: &mut GcHeap, payload: &[u64], size: usize| {
        let first = heap.alloc_leaf(1, payload).unwrap();
        for _ in 1..(PAGE_BYTES - DATA_OFFSET) / size {
            heap.alloc_leaf(1, payload).unwrap();
        }
        page_of(address(first))
    };
    fill_page(&mut heap, &[0; 2], SLOT_SIZES[1]);
    let old = [(); 4].map(|()| fill_page(&mut heap, &words, stride));
    let prefix = PAGE_BYTES.div_ceil(stride) - count;
    roots.extend((0..prefix).map(|_| heap.alloc_leaf(2, &words).unwrap()));
    // The 48 B class covers one spare. Live 16 B slots cover two more.
    // The entirely dead 32 B class cannot spend any of that credit.
    let charge = roots.len() * stride + 2 * PAGE_BYTES;
    roots.extend((0..2 * PAGE_BYTES / SLOT_SIZES[0]).map(|_| heap.alloc_leaf(1, &[0]).unwrap()));
    // SAFETY: all roots are live in this heap. Old addresses are integers only.
    unsafe { heap.collect(&roots).unwrap() };
    assert_eq!(heap.live_bytes(), charge);
    // Two live pages in the 48 B class plus three spares, and three
    // pages of 16 B slots. The idle class and fourth spare detached.
    assert_eq!(heap.classes.work_pages(Collection::Full), 8);
    assert!(
        heap.reserve_existing(1, heap.reservation_ceiling())
            .is_none()
    );

    let fill_holes = |heap: &mut GcHeap| {
        for i in prefix..count {
            let slot = heap.alloc_leaf(3, &words).unwrap();
            assert_eq!(address(slot), address(roots[count]) + i * stride);
        }
    };
    fill_holes(&mut heap);
    let layout = ObjectLayout::new(0, words.len()).unwrap();
    let ptr = heap
        .reserve_existing(2, heap.reservation_ceiling())
        .expect("spare after filling holes");
    // SAFETY: the leaf fits the reserved class and is initialized immediately.
    unsafe { ptr.initialize(layout, 4, &[], &words, false) };
    let fresh = GcSlot::from_ptr(ptr);
    let recycled = page_of(address(fresh));
    assert!(old.contains(&recycled));
    assert_eq!(address(fresh), recycled + DATA_OFFSET);

    // Removing two untouched spares brings both surviving pages forward.
    // The third spare has credit again but was used for just one slot.
    // SAFETY: retain the same live leaves, discarding all later allocations.
    unsafe { heap.collect(&roots).unwrap() };
    assert_eq!(heap.live_bytes(), charge);
    fill_holes(&mut heap);
    assert!(
        heap.reserve_existing(2, heap.reservation_ceiling())
            .is_none()
    );
    assert_eq!(heap.classes.work_pages(Collection::Full), 5);
}

#[test]
fn complete_mixed_layout_routes_by_size_and_keeps_typed_tails() {
    let mut heap = GcHeap::new();
    let child = heap.alloc_leaf(7, &[17]).unwrap();
    // SAFETY: child comes from this heap and does not cross a safepoint here.
    let small = unsafe { heap.alloc(8, &[child], &[11; 62]) }.unwrap();
    assert!(heap.individual.is_empty());
    assert_eq!(page_of(address(small)) + DATA_OFFSET, address(small));
    // The raw payload fits in 512 bytes, but the complete mixed layout does not.
    let large = unsafe { heap.alloc(9, &[child], &[12; 63]) }.unwrap();
    assert_eq!(heap.individual.len(), 1);
    // SAFETY: both objects are live; either can trace the child, and the last
    // collection discards all three without further accesses.
    unsafe {
        // The first word alone fits. Reject the whole store before mutating it.
        assert_eq!(
            heap.set_scalars(small, 61, &[21, 22]),
            Err(GcError::InvalidIndex)
        );
        assert_eq!(heap.refs(small), Ok(&[child][..]));
        assert_eq!(heap.scalars(small), Ok(&[11; 62][..]));
        heap.collect(&[large]).unwrap();
        assert_eq!(heap.refs(large), Ok(&[child][..]));
        assert_eq!(heap.scalars(large), Ok(&[12; 63][..]));
        assert_eq!(heap.scalars(child), Ok(&[17][..]));
        heap.collect(&[]).unwrap();
    }
    assert!(heap.individual.is_empty());
    assert_eq!(heap.live_bytes, 0);
}

// The body is an opaque identity here; bytecode execution is tested by the VM.
fn mock_dispatch() -> (ProgramImage, BodyIndex) {
    let image = Published::link(
        verify(calling_product(i32_constant(9), false)),
        &CancellationToken::default(),
    )
    .unwrap()
    .revision;
    let entry = image.body_index(image.entry().unwrap()).unwrap();
    (Arc::try_unwrap(image).unwrap().code, entry)
}

fn leased_body() -> (Selection, BodyIndex) {
    let (dispatch, entry) = mock_dispatch();
    let selection = dispatch.resolved(entry).capture();
    let local = selection.body.local();
    (selection, local)
}

#[test]
fn native_closure_reservation_requires_space_for_both_owners() {
    // The synthetic body is a lease witness. No code is called in this test.
    let (lease, body) = leased_body();
    let code = Arc::downgrade(&lease.body.unit);
    let tail = NativeTail::Closure(body, 0);
    let layout = GcHeap::native_layout(tail, [0, 0]).unwrap();
    assert!(layout.bitmap.is_none());
    let mut heap = GcHeap::new();
    let anchor = heap.alloc_leaf(0, &[]).unwrap();
    let reserve = |heap: &mut GcHeap| {
        // SAFETY: emulate the generated zero-capture constructor. No
        // effect can intervene before initialization. Discard the result.
        unsafe {
            let ptr = heap.reserve_native(
                layout.request as usize,
                heap.reservation_ceiling(),
                lease.image_id(),
                |target| (target == body).then(|| lease.resolved()),
            )?;
            ptr.cast::<u64>().write(layout.header);
        }
        Some(())
    };
    let stride = heap.live_bytes();
    assert_eq!(reserve(&mut heap), None);
    assert_eq!(heap.live_bytes(), stride);
    heap.callables.reserve(0).unwrap();
    heap.fail_object_allocation = true;
    assert_eq!(reserve(&mut heap), None);
    assert_eq!(heap.alloc_leaf(0, &[]), Err(GcError::AllocationFailure));
    assert_eq!(heap.live_bytes(), stride);
    assert_eq!(Arc::strong_count(&lease.body.unit), 1);
    // Fill the weak table while the first page still has space.
    let mut count = 0;
    while heap.callables.has_space(0) {
        assert_eq!(reserve(&mut heap), Some(()));
        count += 1;
    }
    assert!(count > 0);
    assert_eq!(reserve(&mut heap), None);
    assert_eq!(heap.live_bytes(), (count + 1) * stride);
    assert_eq!(Arc::strong_count(&lease.body.unit), count + 1);
    // Ordinary allocation can grow the weak table after the miss.
    heap.callables.reserve(0).unwrap();
    assert_eq!(reserve(&mut heap), Some(()));
    drop(lease);
    assert!(code.upgrade().is_some());
    // SAFETY: only the anchor is retained. Sweep must drop all weak owners.
    unsafe { heap.minor(&[anchor]) }.unwrap();
    assert_eq!(heap.live_bytes(), stride);
    assert!(code.upgrade().is_none());
}

#[cfg(all(target_pointer_width = "64", target_endian = "little"))]
#[test]
fn reused_closure_tag_does_not_merge_live_selections() {
    let cancel = CancellationToken::default();
    let base = Published::link(verify(calling_product(i32_constant(9), false)), &cancel).unwrap();
    let change = patch::bodies(&base, calling_product(i32_constant(10), false));
    let next = patch::prepare(&base, &change, &cancel).unwrap();
    let entry = base
        .revision
        .body_index(base.revision.entry().unwrap())
        .unwrap();
    let mut root = Arc::try_unwrap(base.revision).unwrap().code;
    describe_closure(&mut root, entry, 1, [0, 0]);
    let unit = root.resolved(entry).capture();
    let body = unit.body.local();
    let selected = Selection {
        body: unit.body.clone(),
        descriptors: next.next.revision.code.descriptors.clone(),
    };
    assert_eq!(selected.body.id(), unit.body.id());
    assert_ne!(selected.image_id(), unit.image_id());
    let mut heap = GcHeap::new();
    let allocate = |heap: &mut GcHeap, lease: &Selection| {
        // SAFETY: both selections share the same mock empty capture layout.
        unsafe { heap.alloc_callable(Callable::Generated(lease), &[], &[]) }.unwrap()
    };
    let old = allocate(&mut heap, &unit);
    let layout = GcHeap::native_layout(NativeTail::Closure(body, 1), [0, 0]).unwrap();
    let before = heap.live_bytes();
    // SAFETY: the same defining unit supplies this request. A conflict
    // must leave the page and the old callable binding untouched.
    unsafe {
        assert!(
            heap.reserve_native(
                layout.request as usize,
                heap.reservation_ceiling(),
                selected.image_id(),
                |_| Some(unit.resolved())
            )
            .is_none()
        );
        assert_eq!(heap.live_bytes(), before);
        let new = allocate(&mut heap, &selected);
        assert_eq!(heap.layout_tag(old), Ok(1));
        assert!(heap.fields(old, Some(1)).is_none());
        assert!(heap.boxed_enum_tail(old).unwrap().is_none());
        assert_eq!(heap.layout_tag(new), Ok(0));
        assert!(heap.generated_target(old, selected.image_id()).is_none());
        assert!(heap.generated_target(new, unit.image_id()).is_none());
        heap.minor(&[new]).unwrap();
        heap.start_mark(&[new], 1).unwrap();
        let again = allocate(&mut heap, &selected);
        assert_eq!(heap.layout_tag(again), Ok(1));
        for slot in [new, again] {
            let owner = heap.generated_target(slot, selected.image_id()).unwrap();
            assert!(Arc::ptr_eq(&owner.descriptors, &selected.descriptors));
        }
    }
}

#[cfg(all(target_pointer_width = "64", target_endian = "little"))]
#[test]
fn tagged_callables_hold_code_until_the_last_live_instance_per_body() {
    const HIGH: u16 = u16::MAX - 1;
    let (mut lease, first) = mock_dispatch();
    let second = BodyIndex::new(first.index() ^ 1);
    describe_closure(&mut lease, first, 1, [0, 0]);
    describe_closure(&mut lease, second, HIGH, [0, 64]);
    let code = Arc::downgrade(&lease.descriptors);
    let mut heap = GcHeap::new();
    let collider = heap.alloc_leaf(HIGH, &[]).unwrap();
    let allocate = |heap: &mut GcHeap, body, scalars: &[u64]| {
        // SAFETY: these opaque targets have the exact supplied scalar tails.
        unsafe {
            heap.alloc_callable(
                Callable::Generated(&lease.resolved(body).capture()),
                &[],
                scalars,
            )
        }
    };
    // The adopted address is distinct from the target's local ordinal.
    let address = BodyIndex::new(17);
    let layout = GcHeap::native_layout(NativeTail::Closure(address, 1), [0, 0]).unwrap();
    assert!(layout.bitmap.is_some());
    let reserve = |heap: &mut GcHeap| {
        // SAFETY: emulate the native zero-capture constructor and its
        // pointer-sized root store. Nothing can collect before publication.
        unsafe {
            let raw = heap.reserve_native(
                layout.request as usize,
                heap.reservation_ceiling(),
                lease.image_id(),
                |target| {
                    assert_eq!(target, address);
                    Some(lease.resolved(first))
                },
            )?;
            raw.cast::<u64>().write(layout.header);
            let mut root = [GcSlot::NULL];
            root.as_mut_ptr().cast::<*mut u8>().write(raw);
            Some(root[0])
        }
    };
    let bytes = heap.live_bytes();
    assert_eq!(reserve(&mut heap), None);
    heap.fail_object_allocation = true;
    assert_eq!(
        allocate(&mut heap, first, &[]),
        Err(GcError::AllocationFailure)
    );
    assert_eq!(heap.live_bytes(), bytes);
    assert_eq!(code.strong_count(), 1);
    let small = reserve(&mut heap).unwrap();
    // SAFETY: the constructor initialized this live zero-capture closure.
    assert_eq!(
        unsafe { heap.generated_target(small, lease.image_id()) }
            .unwrap()
            .body
            .local(),
        first
    );
    allocate(&mut heap, first, &[]).unwrap();
    let large = allocate(&mut heap, second, &[42; 64]).unwrap();
    // SAFETY: this ordinary wrapper owns the only live edge to the large closure.
    let wrapper = unsafe { heap.alloc(1, &[large], &[]) }.unwrap();
    assert_eq!(code.strong_count(), 3);
    // SAFETY: the two closures are reached directly and through the wrapper.
    unsafe { heap.minor(&[small, wrapper, collider]) }.unwrap();
    assert_eq!(code.strong_count(), 3);

    heap.fail_mark_growth = true;
    // SAFETY: neither interrupted collection reclaims storage.
    unsafe {
        assert_eq!(
            heap.start_mark(&[small, wrapper, collider], 1),
            Err(GcError::AllocationFailure)
        );
        assert!(!heap.phase.marking());
    }
    let failure = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: all objects are still allocated. Stop before any sweep.
        unsafe { heap.collect_with_weak(&[small], |_| panic!("interrupted")) }.unwrap();
    }));
    assert!(failure.is_err());
    assert_eq!(code.strong_count(), 3);

    // SAFETY: only the wrapper and collider survive as roots. Both share
    // numerical tags with closures and must not keep those bindings alive.
    unsafe {
        heap.collect(&[wrapper, collider]).unwrap();
        assert_eq!(code.strong_count(), 2);
        let owner = heap.generated_target(large, lease.image_id()).unwrap();
        assert_eq!(owner.body.local(), second);
        assert!(Arc::ptr_eq(&owner.descriptors, &lease.descriptors));
        assert_eq!(heap.scalars(large).unwrap(), &[42; 64]);
        heap.collect(&[collider]).unwrap();
    }
    assert_eq!(code.strong_count(), 1);
    // SAFETY: only the rooted collider remains. The next closure is
    // constructed and promoted during an unrelated old tail scan.
    unsafe {
        let pair = heap.alloc(0, &[collider, collider], &[]).unwrap();
        heap.minor(&[pair]).unwrap();
        heap.start_mark(&[pair], 1).unwrap();
    }
    let again = reserve(&mut heap).unwrap();
    let mut other = GcHeap::new();
    let independent = allocate(&mut other, first, &[]).unwrap();
    drop(lease);
    // SAFETY: each actor roots only its own instance of the same target.
    unsafe {
        heap.minor(&[again]).unwrap();
        heap.advance_mark(&[again], 0, 1).unwrap();
        assert!(!heap.phase.marking());
        assert_eq!(code.strong_count(), 2);
        let owner = heap
            .generated_target(again, code.upgrade().unwrap().image_id())
            .unwrap();
        assert_eq!(owner.body.local(), first);
        assert!(Arc::ptr_eq(&owner.descriptors, &code.upgrade().unwrap()));
        heap.collect(&[]).unwrap();
        assert_eq!(code.strong_count(), 1);
        other.collect(&[independent]).unwrap();
        assert_eq!(code.strong_count(), 1);
        other.collect(&[]).unwrap();
    }
    assert!(code.upgrade().is_none());
}

#[test]
fn a_borrowed_callable_lookup_preserves_the_lease_until_sweep() {
    let mut heap = GcHeap::new();
    let (lease, body) = leased_body();
    let old_code = Arc::downgrade(&lease.body.unit);
    let slot = heap.alloc_leaf(0, &[]).unwrap();
    heap.callables.reserve(0).unwrap();
    let image = lease.image_id();
    let site = CallerSlot {
        caller: body,
        source: 0,
    };
    heap.callables.insert_new(slot, 0, lease);
    // SAFETY: model successful admission of this live receiver at one
    // verified slot. Failed validation at a second slot must not publish.
    unsafe {
        let Some(Callable::Generated(owner)) = heap.active_callable(slot, image, site, |_| true)
        else {
            panic!("expected generated closure")
        };
        assert_eq!(owner.body.local(), body);
        assert!(Arc::ptr_eq(&owner.body.unit, &old_code.upgrade().unwrap()));
        let other = CallerSlot { source: 1, ..site };
        for _ in 0..2 {
            assert!(
                heap.active_callable(slot, image, other, |_| false)
                    .is_none()
            );
        }
        assert!(
            heap.active_callable(slot, image.wrapping_add(1), site, |_| panic!("stale image"))
                .is_none()
        );
    }

    // SAFETY: the registered callable is live and rooted by the first sweep.
    unsafe { heap.collect(&[slot]) }.unwrap();
    // SAFETY: the rooted callable survived collection and is still readable.
    assert!(
        matches!(unsafe { heap.active_callable(slot, image, site, |_| panic!("lost live proof")) },
        Some(Callable::Generated(owner)) if owner.body.local() == body)
    );
    // SAFETY: the successful lookup above cannot collect.
    let target = unsafe { heap.callable(slot) };
    let Some(Callable::Generated(lease)) = target else {
        panic!("rooted callable must keep its code");
    };
    assert_eq!(lease.body.local(), body);
    assert!(Arc::ptr_eq(&lease.body.unit, &old_code.upgrade().unwrap()));
    // SAFETY: the borrowed lookup has ended; the slot is never read after sweep.
    unsafe { heap.collect(&[]) }.unwrap();
    assert!(old_code.upgrade().is_none());
}

#[test]
fn claiming_a_cold_future_transfers_captures_and_releases_its_lease() {
    let budget = GcHeap::with_limit(4096);
    let child_bytes = budget.upcoming_tail_bytes(0, 1).unwrap();
    let future_bytes = budget.upcoming_future_bytes(2, 1).unwrap();
    let mut heap = GcHeap::with_limit(child_bytes + future_bytes);
    let (lease, body) = leased_body();
    let old_code = Arc::downgrade(&lease.body.unit);
    let child = heap.alloc_leaf(0, &[23]).unwrap();
    // SAFETY: allocation does not collect and the child is from this heap.
    let future = unsafe { heap.alloc_script_future(lease, &[child, child], &[71]) }.unwrap();
    assert_eq!(heap.live_bytes(), child_bytes + future_bytes);
    let alias = future;
    // SAFETY: the Future and child remain live through the first collection.
    // The simulated VM roots the copied capture before claiming. After the
    // second collection the child is only examined before the final sweep.
    unsafe {
        heap.minor(&[future]).unwrap();
        heap.start_mark(&[future], 1).unwrap();
        assert!(heap.phase.marking());
        assert!(heap.is_future(alias));
        let selected = heap.script_future(future).unwrap();
        assert_eq!(selected.body.local(), body);
        assert!(Arc::ptr_eq(
            &selected.body.unit,
            &old_code.upgrade().unwrap()
        ));
        assert_eq!(heap.scalars(future), Ok(&[71][..]));
        let capture = heap.refs(future).unwrap()[0];
        assert_eq!(capture, child);
        assert_eq!(
            heap.set_ref(future, 0, GcSlot::NULL),
            Err(GcError::InvalidSlot)
        );
        assert_eq!(heap.set_scalar(future, 0, 0), Err(GcError::InvalidSlot));

        let vm_roots = [future, capture];
        heap.claim_script_future(future);
        assert!(heap.script_future(alias).is_none());
        heap.claim_script_future(alias);
        assert!(heap.is_future(alias));
        assert_eq!(heap.refs(alias), Ok(&[][..]));
        assert_eq!(heap.scalars(alias), Ok(&[][..]));
        drop(selected);
        assert!(old_code.upgrade().is_none());

        // Resume a slice after claim discarded the unvisited capture.
        heap.advance_mark(&vm_roots, 0, 1).unwrap();
        assert!(!heap.phase.marking());
        assert_eq!(heap.scalars(capture), Ok(&[23][..]));
        heap.collect_with_weak(&[alias], |marked| assert!(!marked.is_marked(capture)))
            .unwrap();
    }
}

#[test]
fn reserving_a_script_future_excludes_aliases_without_discarding_captures() {
    let mut heap = GcHeap::new();
    let (lease, body) = leased_body();
    let old_code = Arc::downgrade(&lease.body.unit);
    let child = heap.alloc_leaf(0, &[17]).unwrap();
    // SAFETY: child is live in this heap; allocating the Future cannot collect.
    let future = unsafe { heap.alloc_script_future(lease, &[child], &[37]) }.unwrap();
    let alias = future;
    // SAFETY: the queued Future remains rooted through both collections. Its
    // captured child is inspected only before cancellation and the final sweep.
    unsafe {
        assert!(heap.queued_script_future(future).is_none());
        assert!(heap.reserve_script_future(future));
        assert!(!heap.reserve_script_future(alias));
        assert!(heap.script_future(alias).is_none());

        heap.collect(&[future]).unwrap();
        let selected = heap.queued_script_future(future).unwrap();
        assert_eq!(selected.body.local(), body);
        assert!(Arc::ptr_eq(
            &selected.body.unit,
            &old_code.upgrade().unwrap()
        ));
        assert_eq!(heap.refs(future), Ok(&[child][..]));
        assert_eq!(heap.scalars(child), Ok(&[17][..]));
        assert_eq!(heap.scalars(future), Ok(&[37][..]));
        drop(selected);

        // Cancel the queued entry without running it or transferring captures.
        heap.claim_script_future(future);
        assert!(heap.queued_script_future(alias).is_none());
        assert!(heap.script_future(alias).is_none());
        assert!(!heap.reserve_script_future(alias));
        assert_eq!(heap.refs(alias), Ok(&[][..]));
        assert_eq!(heap.scalars(alias), Ok(&[][..]));
        assert!(old_code.upgrade().is_none());
        heap.collect_with_weak(&[alias], |marked| assert!(!marked.is_marked(child)))
            .unwrap();
    }
}

#[test]
fn an_unreachable_cold_future_is_pruned_only_when_collection_succeeds() {
    let mut heap = GcHeap::with_limit(4096);
    let (lease, _) = leased_body();
    let old_code = Arc::downgrade(&lease.body.unit);
    let result = Ty::builtin(BuiltinType::I32);
    let (pending, completion) = PendingFuture::new(result.clone()).unwrap();
    let pending_bytes = heap.upcoming_future_bytes(0, 0).unwrap();
    let pending = heap.alloc_pending_future(pending).unwrap();
    assert_eq!(heap.live_bytes(), pending_bytes);
    let (orphan, _orphan_completion) = PendingFuture::new(result).unwrap();
    let orphan = heap.alloc_pending_future(orphan).unwrap();
    let orphan_address = address(orphan);
    let ordinary = heap.alloc_leaf(0, &[]).unwrap();
    // SAFETY: both ref banks contain only objects allocated by this heap.
    let cold = unsafe { heap.alloc_script_future(lease, &[ordinary], &[1; 64]) }.unwrap();
    let root = unsafe { heap.alloc_parked_refs(&[pending]) }.unwrap();
    heap.fail_mark_growth = true;
    // SAFETY: the failed collection performs no sweep, so the original keys
    // remain live. The successful collection only needs the pending aggregate.
    unsafe {
        assert_eq!(heap.collect(&[root]), Err(GcError::AllocationFailure));
        assert!(heap.claim_pending_future(cold).is_none());
        assert!(heap.script_future(cold).is_some());
        heap.claim_script_future(pending);
        assert!(heap.is_future(pending));
        assert!(!heap.is_future(ordinary));
        assert!(!heap.is_future(GcSlot::NULL));
        assert!(heap.script_future(pending).is_none());
        heap.collect_with_weak(&[root], |marked| {
            assert!(marked.is_marked(pending));
            assert!(!marked.is_marked(orphan));
            assert!(!marked.is_marked(cold));
            assert!(!marked.is_marked(ordinary));
        })
        .unwrap();
        let claimed = heap.claim_pending_future(pending).unwrap();
        assert!(heap.claim_pending_future(pending).is_none());
        assert!(heap.is_future(pending));
        assert!(completion.complete(Value::Scalar(49)).unwrap());
        assert!(matches!(
            claimed.outcome(),
            Some(PendingOutcome::Scalar(49))
        ));

        let replacement = heap.alloc_leaf(0, &[]).unwrap();
        assert_eq!(address(replacement), orphan_address);
        assert!(heap.claim_pending_future(replacement).is_none());
    }
    assert!(old_code.upgrade().is_none());
    assert!(heap.individual.is_empty());
}

#[test]
fn wide_tail_counts_preserve_parked_references_and_mixed_scalars() {
    let mut heap = GcHeap::new();
    let child = heap.alloc_leaf(0, &[31]).unwrap();
    let mut bank = vec![GcSlot::NULL; usize::from(u16::MAX) + 2];
    *bank.last_mut().unwrap() = child;
    // SAFETY: the bank's only non-null edge is a live same-heap child, kept
    // live across the collection solely by its aggregate.
    unsafe {
        let parked = heap.alloc_parked_refs(&bank).unwrap();
        heap.minor(&[parked]).unwrap();
        heap.start_mark(&[parked], bank.len() - 1).unwrap();
        assert!(!child.ptr().unwrap().is_marked());
        heap.advance_mark(&[parked], 0, 1).unwrap();
        let refs = heap.refs(parked).unwrap();
        assert_eq!(refs.len(), bank.len());
        assert_eq!(refs.last(), Some(&child));
        assert_eq!(heap.scalars(child), Ok(&[31][..]));

        // A scalar count spilling into the reference count would truncate
        // this tail or make the marker follow scalar bits as edges.
        let scalars = vec![42; usize::from(u16::MAX) + 1];
        let wide = heap.alloc(9, &[child], &scalars).unwrap();
        heap.collect(&[wide]).unwrap();
        let (tag, edges, words) = heap.boxed_enum_tail(wide).unwrap().unwrap();
        assert_eq!(tag, 9);
        assert_eq!(edges, &[child]);
        assert_eq!(words, scalars);
        assert_eq!(heap.scalars(child), Ok(&[31][..]));
    }
}

#[test]
fn host_proxy_preserves_the_exact_capability_as_a_traced_leaf() {
    let declaration = DefinitionId::root(ModuleIdentity::single_file("heap-host"))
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
    let handle = store.insert_host(&schema, 13).unwrap().readonly();
    let mut heap = GcHeap::new();
    let proxy = heap.alloc_host_handle(handle).unwrap();
    // SAFETY: the aggregate's edge points to a live object in this heap. The
    // successful collection preserves both objects via the aggregate root.
    unsafe {
        let aggregate = heap.alloc(0, &[proxy], &[]).unwrap();
        heap.collect(&[aggregate]).unwrap();
        let edge = heap.refs(aggregate).unwrap()[0];
        assert_eq!(heap.host_handle(edge), Some(handle));
        assert_eq!(heap.refs(edge), Ok(&[][..]));
        assert_eq!(heap.scalars(edge), Ok(&[][..]));
        assert_eq!(heap.host_handle(aggregate), None);
        assert_eq!(heap.host_handle(GcSlot::NULL), None);
    }
}

#[test]
fn leased_literals_are_marked_without_joining_the_heap() {
    let literals = StringLiteralPool::default();
    let literal = literals.intern("κ").unwrap();
    let mut heap = GcHeap::new();
    heap.lease_literals(&Arc::from([literal.clone()])).unwrap();
    assert!(ShortLiteral::lookup("κ").is_none());
    let escaped = literal.slot();
    // SAFETY: the source table is gone. A clean old holder is the
    // only script path to the escaped string across both Minor stops.
    unsafe {
        let holder = heap.alloc_struct(0, &[GcSlot::NULL; 2], &[]).unwrap();
        heap.minor(&[holder]).unwrap();
        assert!(!heap.try_set_struct_ref(holder, 1, escaped));
        heap.set_ref(holder, 1, escaped).unwrap();
        heap.minor(&[holder]).unwrap();
        heap.start_mark(&[holder], 1).unwrap();
        heap.minor(&[holder]).unwrap();
        heap.advance_mark(&[holder], 0, 1).unwrap();
        assert!(heap.literals.owns(escaped.ptr().unwrap()));
        assert_eq!(heap.string(heap.refs(holder).unwrap()[1]), Ok("κ"));
    }
    for (text, slot) in [
        ("κ", literal.slot()),
        ("", ShortLiteral::lookup("").unwrap().slot()),
        ("\0", ShortLiteral::lookup("\0").unwrap().slot()),
        ("\x7f", ShortLiteral::lookup("\x7f").unwrap().slot()),
    ] {
        // SAFETY: the pool literal stays leased and the static leaves
        // outlive this heap. Mark queries run before sweep.
        unsafe {
            heap.collect_with_weak(&[slot], |marked| assert!(marked.is_marked(slot)))
                .unwrap();
            assert!(!heap.try_set_struct_ref(slot, 0, GcSlot::NULL));
            assert!(!heap.try_set_struct_scalar(slot, 0, 42));
            assert_eq!(heap.set_scalar(slot, 0, 42), Err(GcError::InvalidSlot));
            assert_eq!(heap.string(slot), Ok(text));
            assert_eq!(heap.refs(slot), Ok(&[][..]));
            assert_eq!(heap.host_handle(slot), None);
        }
    }
    assert!(!heap.literals.owns(escaped.ptr().unwrap()));
    assert!(heap.individual.is_empty());
    assert_eq!(heap.live_bytes, 0);
}

#[test]
fn nullable_slots_are_empty_roots_and_invalid_objects() {
    assert_eq!(size_of::<GcSlot>(), size_of::<usize>());
    // SAFETY: the transparent slot word represents null with a zero raw pointer.
    assert_eq!(unsafe { std::mem::zeroed::<GcSlot>() }, GcSlot::NULL);
    assert!(GcSlot::NULL.is_null());
    assert!(!GcSlot::NULL.is_inline());
    assert!(GcSlot::NULL.ptr().is_none());
    let mut heap = GcHeap::new();
    heap.alloc_leaf(1, &[3]).unwrap();
    // SAFETY: NULL is valid as a root-bank entry and does not dereference anything.
    unsafe {
        assert_eq!(heap.layout_tag(GcSlot::NULL), Err(GcError::InvalidSlot));
        assert_eq!(
            heap.enum_tail(GcSlot::NULL, &mut None),
            Err(GcError::InvalidSlot)
        );
        assert_eq!(
            heap.value_scalars(GcSlot::NULL, &mut 0),
            Err(GcError::InvalidSlot)
        );
        heap.collect(&[GcSlot::NULL]).unwrap();
    }
    assert_eq!(heap.live_bytes, 0);
    assert_eq!(heap.classes.work_pages(Collection::Full), 0);
}

#[cfg(not(target_pointer_width = "64"))]
#[test]
fn inline_enums_require_a_64_bit_slot() {
    assert_eq!(GcSlot::inline_enum(0, None), None);
    assert_eq!(GcSlot::inline_enum(1, Some(0)), None);
}

#[cfg(target_pointer_width = "64")]
#[test]
fn inline_enum_preserves_empty_signed_and_unsigned_payloads() {
    let heap = GcHeap::with_limit(0);
    let mut scratch = 42;
    let empty = GcSlot::inline_enum(0, None).unwrap();
    assert_ne!(empty, GcSlot::inline_enum(0, Some(0)).unwrap());
    assert!(!empty.is_null());
    // SAFETY: inline values are self-contained; no object leases are required.
    unsafe {
        assert_eq!(heap.layout_tag(empty), Ok(0));
        assert_eq!(heap.value_scalars(empty, &mut scratch), Ok(&[][..]));
        for bits in [i32::MIN as u64, u64::MAX, 0, 1 << 31, u64::from(u32::MAX)] {
            let slot = GcSlot::inline_enum(u16::MAX, Some(bits)).unwrap();
            assert!(slot.is_inline());
            assert_eq!(heap.layout_tag(slot), Ok(u16::MAX));
            assert_eq!(
                heap.enum_tail(slot, &mut None),
                Ok(Some((u16::MAX, &[][..], &[bits][..])))
            );
            assert_eq!(heap.value_scalars(slot, &mut scratch), Ok(&[bits][..]));
            assert_eq!(scratch, bits);
        }
    }
    assert_eq!(GcSlot::inline_enum(0, Some(i32::MIN as u64 - 1)), None);
    assert_eq!(GcSlot::inline_enum(0, Some(1 << 32)), None);
    assert_eq!(heap.live_bytes(), 0);
}

#[cfg(target_pointer_width = "64")]
#[test]
fn inline_enum_is_not_an_object_or_a_traced_edge() {
    let mut heap = GcHeap::new();
    let inline = GcSlot::inline_enum(u16::MAX, Some(0)).unwrap();
    let child = heap.alloc_leaf(7, &[11, 22]).unwrap();
    assert!(inline.ptr().is_none());
    assert!(!inline.is_null());
    assert!(!child.is_inline());
    assert_ne!(inline, child);
    // SAFETY: the child is live in this heap. The registered parent is its
    // only root path; no object slots are used after the final collection.
    unsafe {
        assert_eq!(heap.refs(inline), Ok(&[][..]));
        assert_eq!(heap.scalars(inline), Err(GcError::InvalidSlot));
        assert_eq!(heap.set_scalar(inline, 0, 1), Err(GcError::InvalidSlot));
        assert_eq!(heap.set_ref(inline, 0, child), Err(GcError::InvalidSlot));
        assert_eq!(heap.string(inline), Err(GcError::InvalidSlot));
        assert!(heap.callable(inline).is_none());
        assert!(heap.host_handle(inline).is_none());
        assert!(heap.interface(inline).is_none());
        assert!(heap.tuple_refs(inline).is_none());
        assert!(!heap.is_future(inline));
        heap.visit_edges(inline, &mut |_| panic!("inline enum has no edges"))
            .unwrap();

        let parent = heap.alloc(1, &[inline, child], &[]).unwrap();
        let root = heap.root(parent).unwrap();
        heap.collect_with_weak(&[inline], |marked| {
            assert!(marked.is_marked(child));
            assert!(!marked.is_marked(inline));
        })
        .unwrap();
        let parent = heap.root_slot(&root).unwrap();
        assert_eq!(heap.refs(parent).unwrap(), [inline, child]);
        let mut seen = Vec::new();
        heap.visit_edges(parent, &mut |edges| {
            seen.extend_from_slice(edges);
            Ok(())
        })
        .unwrap();
        assert_eq!(seen, [child]);
        assert_eq!(heap.value_scalars(child, &mut 0).unwrap(), [11, 22]);
        drop(root);
        heap.collect(&[inline]).unwrap();
    }
    assert_eq!(heap.live_bytes(), 0);
}

#[test]
fn weak_processing_precedes_reclamation_and_panics_do_not_leave_marks() {
    let mut heap = GcHeap::new();
    let live = heap.alloc_leaf(1, &[]).unwrap();
    let dead = heap.alloc_leaf(2, &[42; 64]).unwrap();
    // SAFETY: both entries point to this live individually owned object.
    let weak_only = unsafe { heap.alloc(3, &[dead, dead], &[]) }.unwrap();
    // SAFETY: all weak keys survive. A fresh full trace must forget live.
    unsafe {
        heap.minor(&[live, weak_only]).unwrap();
        heap.start_mark(&[live, weak_only], 1).unwrap();
        assert!(heap.phase.marking());
    }
    let mut weak = HashMap::from([(live, 1), (dead, 2), (weak_only, 3)]);
    let before = heap.live_bytes;
    let failure = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: all keys and roots are live; panic happens before reclaiming anything.
        unsafe {
            heap.collect_with_weak(&[dead, weak_only], |marked| {
                assert!(marked.is_marked(dead));
                assert!(marked.is_marked(weak_only));
                assert!(!marked.is_marked(live));
                panic!("interrupted weak processing");
            })
            .unwrap();
        }
    }));
    let error = failure.unwrap_err();
    assert_eq!(
        error.downcast_ref::<&str>(),
        Some(&"interrupted weak processing")
    );
    assert_eq!(heap.live_bytes, before);
    assert!(!heap.phase.marking());

    // SAFETY: every registered key is still live and this callback prunes dead keys.
    unsafe {
        heap.collect_with_weak(&[live], |marked| {
            weak.retain(|&slot, &mut tag| {
                // Would fail if physical reclamation had begun before the callback.
                assert_eq!(marked.layout_tag(slot), Ok(tag));
                marked.is_marked(slot)
            });
        })
        .unwrap();
    }
    assert_eq!(weak, HashMap::from([(live, 1)]));
    assert_eq!(heap.live_bytes, 16);
    assert!(heap.individual.is_empty());
}

#[test]
fn external_roots_validate_owner_release_and_scope_unwind() {
    let mut heap = GcHeap::new();
    let mut other = GcHeap::new();
    let parent = heap.alloc_leaf(1, &[]).unwrap();
    let foreign = other.alloc_leaf(1, &[]).unwrap();
    // SAFETY: each root is installed only in the heap that minted its live slot.
    let (root, independent, foreign_root) = unsafe {
        (
            heap.root(parent).unwrap(),
            heap.root(parent).unwrap(),
            other.root(foreign).unwrap(),
        )
    };
    let clone = root.clone();
    assert_eq!(other.root_slot(&root), Err(GcError::InvalidSlot));
    assert_eq!(heap.root_slot(&foreign_root), Err(GcError::InvalidSlot));
    drop(root);
    // SAFETY: empty VM bank; external leases cover every pointer still needed.
    unsafe { heap.collect(&[]).unwrap() };
    assert_eq!(heap.root_slot(&clone), Ok(parent));
    thread::spawn(move || drop(clone)).join().unwrap();
    // The entire actor heap may then move while retaining live objects.
    let (mut heap, independent) = thread::spawn(move || {
        // SAFETY: the heap is exclusive and the independent lease covers parent.
        unsafe { heap.collect(&[]).unwrap() };
        assert_eq!(heap.root_slot(&independent), Ok(parent));
        (heap, independent)
    })
    .join()
    .unwrap();
    drop(independent);

    heap.with_scope(|scope| {
        // SAFETY: parent is still live before the next GC. It is registered by
        // keep, and new allocations are registered by alloc itself.
        unsafe {
            scope.keep(parent).unwrap();
            scope.alloc(2, &[parent], &[]).unwrap();
            let failure = catch_unwind(AssertUnwindSafe(|| {
                scope.with_scope(|inner| {
                    let nested = inner.alloc(3, &[], &[]).unwrap();
                    inner.collect(&[]).unwrap();
                    assert_eq!(inner.heap.layout_tag(nested), Ok(3));
                    assert_eq!(inner.heap.live_bytes, 48);
                    panic!("leave the inner scope");
                });
            }));
            assert!(failure.is_err());
            scope.collect(&[]).unwrap();
            assert_eq!(scope.heap.live_bytes, 32);
            assert_eq!(scope.heap.layout_tag(parent), Ok(1));
        }
    });
    // SAFETY: no discarded scope slot is used after this safepoint.
    unsafe { heap.collect(&[]).unwrap() };
    assert_eq!(heap.live_bytes, 0);
}

#[test]
fn layout_overflow_is_checked_and_pacing_is_not_a_quota() {
    assert!(matches!(
        ObjectLayout::new(0, usize::MAX),
        Err(GcError::LayoutOverflow)
    ));
    assert!(matches!(
        ObjectLayout::new(usize::MAX, 0),
        Err(GcError::LayoutOverflow)
    ));
    let mut heap = GcHeap::new();
    heap.set_young_budget(16);
    let first = heap.alloc_leaf(1, &[55]).unwrap();
    assert!(heap.collection_due());
    let second = heap.alloc_leaf(2, &[66]).unwrap();
    // SAFETY: retain first, and use second only before this safepoint.
    unsafe {
        assert_eq!(heap.scalars(second), Ok(&[66][..]));
        heap.collect(&[first]).unwrap();
        assert_eq!(heap.scalars(first), Ok(&[55][..]));
    }
    assert_eq!(heap.next_threshold, 32);
    assert!(!heap.collection_due_for(15));
    assert!(heap.collection_due_for(16));
    assert!(heap.collection_due_for(usize::MAX));
}

#[test]
fn pressure_is_relative_to_each_committed_live_set() {
    let mut heap = GcHeap::with_limit(128);
    heap.set_young_budget(32);
    let roots = [(); 7].map(|()| heap.alloc_leaf(1, &[7]).unwrap());
    for (count, first_due) in [(7, 17), (6, 32), (1, 32)] {
        let retained = &roots[..count];
        // SAFETY: each retained prefix is a subset of the last live roots.
        unsafe { heap.collect(&retained).unwrap() };
        assert_eq!(heap.live_bytes(), 16 * count);
        // Hard pressure only on overflow. Young pressure at exact fill.
        assert!(!heap.collection_due_for(first_due - 1));
        assert!(heap.collection_due_for(first_due));
        assert_eq!(
            heap.reservation_ceiling(),
            heap.live_bytes() + first_due - 1
        );
    }

    // A fully surviving interval extends the next one past the hard
    // limit. Both poll paths must still allow exact fit and no more.
    heap.set_young_budget(48);
    let a = heap.alloc_leaf(0, &[1]).unwrap();
    let b = heap.alloc_leaf(0, &[2]).unwrap();
    let retained = [roots[0], a, b];
    // SAFETY: the old leaf and both new leaves are live.
    unsafe { heap.minor(&retained).unwrap() };
    assert_eq!(heap.reservation_ceiling(), 128);
    assert!(!heap.collection_due_for(80));
    assert!(heap.collection_due_for(81));
    for _ in 0..5 {
        heap.alloc_leaf(0, &[3]).unwrap();
    }
    // SAFETY: no new slot survives. The last interval had zero survival.
    unsafe { heap.minor(&retained).unwrap() };
    assert_eq!(heap.live_bytes(), 48);
    assert!(!heap.collection_due_for(47));
    assert!(heap.collection_due_for(48));
    assert_eq!(heap.reservation_ceiling(), 95);
}

#[test]
fn heap_quota_does_not_trigger_collection_without_reclaimable_pressure() {
    let mut zero = GcHeap::with_limit(0);
    assert!(!zero.collection_due());
    assert!(!zero.collection_due_for(16));
    assert_eq!(zero.alloc_leaf(1, &[]), Err(GcError::LimitExceeded));

    let mut heap = GcHeap::with_limit(32);
    heap.alloc_leaf(1, &[]).unwrap();
    assert!(!heap.collection_due_for(16));
    heap.alloc_leaf(1, &[]).unwrap();
    assert!(!heap.collection_due());
    assert!(heap.collection_due_for(16));
    assert!(!heap.collection_due_for(33));
    // SAFETY: neither object is used after this safepoint.
    unsafe { heap.collect(&[]).unwrap() };
    assert!(heap.alloc_leaf(1, &[]).is_ok());
}

#[test]
fn repeated_iterative_tracing_keeps_only_live_typed_edges() {
    const COUNT: usize = 384;
    let mut heap = GcHeap::new();
    for round in 0..4 {
        // SAFETY: every stored edge comes from this heap since its last GC. A
        // root keeps the cycle alive through first collection; after the edge
        // is cut only the explicitly supplied first object is used again.
        unsafe {
            let first = heap.alloc(1, &[GcSlot::NULL], &[]).unwrap();
            let mut last = first;
            for index in 1..COUNT {
                let leaf = heap.alloc_leaf(2, &[index as u64]).unwrap();
                // An address stored as scalar bits is not a traced edge.
                let scalar = address(leaf) as u64;
                last = heap
                    .alloc(round, &[GcSlot::NULL, last], &[scalar, index as u64])
                    .unwrap();
            }
            assert_eq!(heap.set_ref(first, 1, last), Err(GcError::InvalidIndex));
            heap.set_ref(first, 0, last).unwrap();
            heap.collect(&[last, GcSlot::NULL]).unwrap();
            assert_eq!(heap.refs(first), Ok(&[last][..]));
            assert_eq!(heap.scalars(last).unwrap()[1], (COUNT - 1) as u64);
            assert_eq!(heap.live_bytes, 16 + (COUNT - 1) * 48);
            heap.set_ref(first, 0, GcSlot::NULL).unwrap();
            heap.collect(&[first]).unwrap();
            assert_eq!(heap.refs(first), Ok(&[GcSlot::NULL][..]));
            assert_eq!(heap.live_bytes, 16);
            heap.collect(&[]).unwrap();
        }
        assert_eq!(heap.live_bytes, 0);
    }
}
