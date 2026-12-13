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

use crate::{
    code::{
        BodyIndex, CodeLease, StagedProgram,
        tests::{calling_product, i32_constant, verify},
    },
    heap::page::{DATA_OFFSET, PAGE_BYTES, PageHeader, SLOT_SIZES},
    host::{HostBindings, HostStore},
    task::{PendingFuture, PendingOutcome},
    vm::Value,
};

use super::{
    GcError, GcHeap, GcSlot, InterfaceReceiver, ObjectLayout, PagePool, StringBuilder,
    callables::{Callable, CallerSlot},
    repeat::RepeatValue,
    strings::StringLiteralPool,
};

#[cfg(not(debug_assertions))]
#[test]
#[ignore = "private release-only compact heap stress timing probe"]
fn heap_stress() {
    use std::{
        hint::black_box,
        time::{Duration, Instant},
    };

    const ROUNDS: usize = 100;
    const NODES: usize = 4096;
    let mut heap = GcHeap::new();
    let mut allocation = Duration::ZERO;
    let mut collection = Duration::ZERO;
    for _ in 0..ROUNDS {
        let mut head = GcSlot::NULL;
        let mut survivor = GcSlot::NULL;
        let start = Instant::now();
        for index in 0..NODES {
            // SAFETY: head is a same-heap edge, and allocating cannot collect.
            head = unsafe { heap.alloc(0, &[head], black_box(&[index as u64])) }.unwrap();
            if index == NODES / 2 - 1 {
                survivor = head;
            }
        }
        allocation += start.elapsed();
        let start = Instant::now();
        // SAFETY: a live half-chain survives; all other nodes may be reclaimed.
        unsafe { heap.collect(&[survivor]) }.unwrap();
        collection += start.elapsed();
        assert_eq!(
            unsafe { heap.scalars(survivor) }.unwrap(),
            [(NODES / 2 - 1) as u64]
        );
    }
    let start = Instant::now();
    // SAFETY: no earlier roots are used after this final sweep.
    unsafe { heap.collect(&[]) }.unwrap();
    let cleanup = start.elapsed();
    assert_eq!(heap.live_bytes, 0);
    println!(
        "heap: rounds={ROUNDS} nodes_per_round={NODES} surviving_nodes_per_round={} alloc_ns={} collect_ns={} final_collect_ns={}",
        NODES / 2,
        allocation.as_nanos(),
        collection.as_nanos(),
        cleanup.as_nanos()
    );
}

#[test]
fn page_string_reservation_survives_collection_and_rolls_back() {
    let mut heap = GcHeap::with_limit(16);
    let class = heap.page_string_class(8).unwrap();
    assert_eq!(class.bytes, 16);
    assert!(heap.page_string_class(505).is_none());
    assert!(heap.page_string_class(72).is_none());
    heap.fail_object_allocation = true;
    // SAFETY: the callback keeps the heap untouched.
    let failed = unsafe { heap.build_page_string(class, |_, _| Ok::<_, GcError>(())) };
    assert_eq!(failed, Err(GcError::AllocationFailure));

    let mut released = None;
    // SAFETY: the callback keeps the heap in place. The private reservation
    // is the only occupied slot, so collection does not need other roots.
    let interrupted = unsafe {
        heap.build_page_string(class, |heap, writer| {
            writer.push("κ");
            released = heap.reserved_string;
            heap.collect(&[])?;
            assert_eq!(heap.live_bytes, 0);
            Err(GcError::InvalidSlot)
        })
    };
    assert_eq!(interrupted, Err(GcError::InvalidSlot));
    assert!(heap.reserved_string.is_none());

    // SAFETY: the same empty-root collection contract applies on reuse.
    let slot = unsafe {
        heap.build_page_string(class, |heap, writer| {
            assert_eq!(heap.reserved_string, released);
            writer.push("κ");
            heap.collect(&[])?;
            writer.push("agari!");
            Ok::<_, GcError>(())
        })
    }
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
fn repeated_ref_tail_collects_only_before_filling_and_aborts_without_publication() {
    #[derive(Debug, PartialEq, Eq)]
    enum Abort {
        Cancelled,
        Heap(GcError),
    }

    impl From<GcError> for Abort {
        fn from(error: GcError) -> Self {
            Self::Heap(error)
        }
    }

    let mut heap = GcHeap::new();
    let mut text = StringBuilder::new(2).unwrap();
    text.push("κ");
    let source = heap.finish_string(text).unwrap();
    let baseline = heap.live_bytes;
    let count = 1025;
    let allocation_bytes = 8 + count * size_of::<GcSlot>();
    heap.set_min_gc_threshold(baseline + allocation_bytes);
    let mut polls = 0;
    let mut checks = 0;
    // SAFETY: the single allocation poll retains the source. Filling only
    // checks cancellation; a cancelled builder never joins the object list.
    let result = unsafe {
        heap.repeat_array(
            RepeatValue::Ref(source),
            count as u32,
            |heap, upcoming| {
                polls += 1;
                assert_eq!(heap.live_bytes, baseline);
                assert_eq!(heap.individual.len(), 1);
                assert_eq!(upcoming, allocation_bytes);
                assert!(heap.collection_due_for(upcoming));
                heap.collect(&[source])?;
                Ok(())
            },
            || {
                checks += 1;
                if checks == 3 {
                    Err(Abort::Cancelled)
                } else {
                    Ok(())
                }
            },
        )
    };
    assert_eq!(result, Err(Abort::Cancelled));
    assert_eq!(polls, 1);
    assert_eq!(checks, 3);
    assert_eq!(heap.live_bytes, baseline);
    assert_eq!(heap.individual.len(), 1);

    // SAFETY: the String still lives and the callback protects it while the
    // retry fills. The completed array then becomes its only root path.
    unsafe {
        let array = heap
            .repeat_array(
                RepeatValue::Ref(source),
                count as u32,
                |heap, _| heap.collect(&[source]),
                || Ok::<_, GcError>(()),
            )
            .unwrap();
        heap.collect(&[array]).unwrap();
        assert_eq!(heap.refs(array).unwrap(), vec![source; count]);
        assert_eq!(heap.string(source).unwrap(), "κ");
        heap.collect(&[]).unwrap();
    }
    assert_eq!(heap.live_bytes, 0);
}

#[test]
fn repeat_uses_the_full_page_slot_for_each_carrier() {
    let ref_limit = if size_of::<GcSlot>() == 4 { 126 } else { 63 };
    for (value, limit) in [
        (RepeatValue::Ref(GcSlot::NULL), ref_limit),
        (RepeatValue::Scalar(42), 63),
    ] {
        let mut heap = GcHeap::new();
        for (count, individual) in [(limit, false), (limit + 1, true)] {
            let mut polls = 0;
            // SAFETY: neither carrier contains a non-null reference.
            let array = unsafe {
                heap.repeat_array(
                    value,
                    count,
                    |_, upcoming| {
                        assert_eq!(upcoming != 0, individual);
                        polls += 1;
                        Ok::<_, GcError>(())
                    },
                    || Ok::<_, GcError>(()),
                )
            }
            .unwrap();
            assert_eq!(polls, 1);
            assert_eq!(!heap.individual.is_empty(), individual);
            // SAFETY: the fresh array is live and collected only after the reads.
            unsafe {
                match value {
                    RepeatValue::Ref(slot) => {
                        assert_eq!(heap.refs(array).unwrap(), vec![slot; count as usize])
                    }
                    RepeatValue::Scalar(bits) => {
                        assert_eq!(heap.scalars(array).unwrap(), vec![bits; count as usize])
                    }
                }
                heap.collect(&[]).unwrap();
            }
            assert_eq!(heap.live_bytes, 0);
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
fn exact_page_geometry_and_reuse_of_partial_pages() {
    assert_eq!(size_of::<PageHeader>(), 128);
    assert_eq!(SLOT_SIZES, [16, 32, 48, 64, 128, 256, 512]);
    for (stride, count) in SLOT_SIZES.into_iter().zip([248, 124, 82, 62, 31, 15, 7]) {
        let mut heap = GcHeap::new();
        let scalars = vec![11; (stride - 8) / size_of::<u64>()];
        let slots: Vec<_> = (0..=count)
            .map(|_| heap.alloc_leaf(3, &scalars).unwrap())
            .collect();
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
        assert!(heap.pool.is_none(), "standalone heaps do not create a pool");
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
fn complete_mixed_layout_routes_by_size_and_keeps_typed_tails() {
    let mut heap = GcHeap::new();
    let child = heap.alloc_leaf(7, &[17]).unwrap();
    // SAFETY: child comes from this heap and does not cross a safepoint here.
    let small = unsafe { heap.alloc(8, &[child], &[11; 61]) }.unwrap();
    assert!(heap.individual.is_empty());
    assert_eq!(page_of(address(small)) + DATA_OFFSET, address(small));
    // The raw payload fits in 512 bytes, but the complete mixed layout does not.
    let large = unsafe { heap.alloc(9, &[child], &[12; 63]) }.unwrap();
    assert_eq!(heap.individual.len(), 1);
    // SAFETY: both objects are live; either can trace the child, and the last
    // collection discards all three without further accesses.
    unsafe {
        assert_eq!(heap.refs(small), Ok(&[child][..]));
        assert_eq!(heap.scalars(small), Ok(&[11; 61][..]));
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
fn leased_body() -> (Arc<CodeLease>, BodyIndex) {
    let image = StagedProgram::link(
        verify(calling_product(i32_constant(9), false)),
        &CancellationToken::default(),
    )
    .unwrap()
    .image;
    (
        image.code.clone(),
        image.body_index(image.entry().unwrap()).unwrap(),
    )
}

#[test]
fn a_borrowed_callable_lookup_preserves_the_lease_until_sweep() {
    let mut heap = GcHeap::new();
    let (lease, body) = leased_body();
    let old_code = Arc::downgrade(&lease);
    let slot = heap.alloc_leaf(0, &[]).unwrap();
    heap.callables.reserve().unwrap();
    let image = lease.image_id();
    let site = CallerSlot {
        caller: body,
        source: 0,
    };
    heap.callables.insert_new(slot, lease, body);
    // SAFETY: model successful admission of this live receiver at one
    // verified slot. Failed validation at a second slot must not publish.
    unsafe {
        assert_eq!(
            heap.active_callable(slot, image, site, |_| Some(body)),
            Some(body)
        );
        let other = CallerSlot { source: 1, ..site };
        assert_eq!(heap.active_callable(slot, image, other, |_| None), None);
        assert_eq!(heap.active_callable(slot, image, other, |_| None), None);
        assert_eq!(
            heap.active_callable(slot, image.wrapping_add(1), site, |_| panic!("stale image")),
            None
        );
    }

    // SAFETY: the registered callable is live and rooted by the first sweep.
    unsafe { heap.collect(&[slot]) }.unwrap();
    // SAFETY: the rooted callable survived collection and is still readable.
    assert_eq!(
        unsafe { heap.active_callable(slot, image, site, |_| panic!("lost live proof")) },
        Some(body)
    );
    // SAFETY: the successful lookup above cannot collect.
    let target = unsafe { heap.callable(slot) };
    let Some(Callable::Generated {
        lease,
        body: selected,
    }) = target
    else {
        panic!("rooted callable must keep its code");
    };
    assert_eq!(selected, body);
    assert!(Arc::ptr_eq(lease, &old_code.upgrade().unwrap()));
    // SAFETY: the borrowed lookup has ended; the slot is never read after sweep.
    unsafe { heap.collect(&[]) }.unwrap();
    assert!(old_code.upgrade().is_none());
}

#[test]
fn claiming_a_cold_future_transfers_captures_and_releases_its_lease() {
    let budget = GcHeap::with_limit(4096);
    let child_bytes = budget.upcoming_tail_bytes(0, 1).unwrap();
    let future_bytes = budget.upcoming_future_bytes(1, 1).unwrap();
    let mut heap = GcHeap::with_limit(child_bytes + future_bytes);
    let (lease, body) = leased_body();
    let old_code = Arc::downgrade(&lease);
    let child = heap.alloc_leaf(0, &[23]).unwrap();
    // SAFETY: allocation does not collect and the child is from this heap.
    let future = unsafe { heap.alloc_script_future(lease, body, &[child], &[71]) }.unwrap();
    assert_eq!(heap.live_bytes(), child_bytes + future_bytes);
    let alias = future;
    // SAFETY: the Future and child remain live through the first collection.
    // The simulated VM roots the copied capture before claiming. After the
    // second collection the child is only examined before the final sweep.
    unsafe {
        heap.collect(&[future]).unwrap();
        assert!(heap.is_future(alias));
        let (selected, selected_body) = heap.script_future(future).unwrap();
        assert_eq!(selected_body, body);
        assert!(Arc::ptr_eq(&selected, &old_code.upgrade().unwrap()));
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

        heap.collect(&vm_roots).unwrap();
        assert_eq!(heap.scalars(capture), Ok(&[23][..]));
        heap.collect_with_weak(&[alias], |marked| assert!(!marked.is_marked(capture)))
            .unwrap();
    }
}

#[test]
fn reserving_a_script_future_excludes_aliases_without_discarding_captures() {
    let mut heap = GcHeap::new();
    let (lease, body) = leased_body();
    let old_code = Arc::downgrade(&lease);
    let child = heap.alloc_leaf(0, &[17]).unwrap();
    // SAFETY: child is live in this heap; allocating the Future cannot collect.
    let future = unsafe { heap.alloc_script_future(lease, body, &[child], &[37]) }.unwrap();
    let alias = future;
    // SAFETY: the queued Future remains rooted through both collections. Its
    // captured child is inspected only before cancellation and the final sweep.
    unsafe {
        assert!(heap.queued_script_future(future).is_none());
        assert!(heap.reserve_script_future(future));
        assert!(!heap.reserve_script_future(alias));
        assert!(heap.script_future(alias).is_none());

        heap.collect(&[future]).unwrap();
        let (selected, selected_body) = heap.queued_script_future(future).unwrap();
        assert_eq!(selected_body, body);
        assert!(Arc::ptr_eq(&selected, &old_code.upgrade().unwrap()));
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
    let (lease, body) = leased_body();
    let old_code = Arc::downgrade(&lease);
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
    let cold = unsafe { heap.alloc_script_future(lease, body, &[ordinary], &[1; 64]) }.unwrap();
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
fn parked_refs_trace_beyond_a_single_frames_slot_index_range() {
    let mut heap = GcHeap::new();
    let child = heap.alloc_leaf(0, &[31]).unwrap();
    let mut bank = vec![GcSlot::NULL; usize::from(u16::MAX) + 2];
    *bank.last_mut().unwrap() = child;
    // SAFETY: the bank's only non-null edge is a live same-heap child, kept
    // live across the collection solely by its aggregate.
    unsafe {
        let parked = heap.alloc_parked_refs(&bank).unwrap();
        heap.collect(&[parked]).unwrap();
        let refs = heap.refs(parked).unwrap();
        assert_eq!(refs.len(), bank.len());
        assert_eq!(refs.last(), Some(&child));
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
    let mut literals = StringLiteralPool::default();
    let literal = literals.intern("κ").unwrap();
    let slot = literal.slot();
    let mut heap = GcHeap::new();
    // SAFETY: the literal stays leased, and `collect_with_weak` queries it
    // before sweep. The scalar setter must reject this shared leaf.
    unsafe {
        heap.collect_with_weak(&[slot], |marked| assert!(marked.is_marked(slot)))
            .unwrap();
        assert_eq!(heap.set_scalar(slot, 0, 42), Err(GcError::InvalidSlot));
        assert_eq!(heap.string(slot), Ok("κ"));
        assert_eq!(heap.refs(slot), Ok(&[][..]));
        assert_eq!(heap.host_handle(slot), None);
    }
    assert!(heap.individual.is_empty());
    assert_eq!(heap.live_bytes, 0);
}

#[test]
fn nullable_slots_and_cross_heap_page_pool_reuse() {
    assert_eq!(size_of::<GcSlot>(), size_of::<usize>());
    // SAFETY: the transparent slot word represents null with a zero raw pointer.
    assert_eq!(unsafe { std::mem::zeroed::<GcSlot>() }, GcSlot::NULL);
    assert!(GcSlot::NULL.is_null());
    assert!(!GcSlot::NULL.is_inline());
    assert!(GcSlot::NULL.ptr().is_none());
    let pool = PagePool::default();
    let mut heap = GcHeap::with_page_pool(pool.clone());
    let mut other = GcHeap::with_page_pool(pool);
    let slot = heap.alloc_leaf(1, &[3]).unwrap();
    let old_page = page_of(address(slot));
    // SAFETY: NULL is valid as a root-bank entry and does not dereference anything.
    unsafe {
        assert_eq!(heap.layout_tag(GcSlot::NULL), Err(GcError::InvalidSlot));
        assert_eq!(
            heap.value_scalars(GcSlot::NULL, &mut 0),
            Err(GcError::InvalidSlot)
        );
        heap.collect(&[GcSlot::NULL]).unwrap();
    }
    assert_eq!(heap.live_bytes, 0);
    let new = other.alloc_leaf(2, &[9; 31]).unwrap();
    assert_eq!(page_of(address(new)), old_page);
    // SAFETY: this pointer was minted by the new owner after recycling the page.
    assert_eq!(unsafe { other.scalars(new) }, Ok(&[9; 31][..]));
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
    let weak_only = heap.alloc_leaf(3, &[0; 3]).unwrap();
    let mut weak = HashMap::from([(live, 1), (dead, 2), (weak_only, 3)]);
    let before = heap.live_bytes;
    let failure = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: all keys and roots are live; panic happens before reclaiming anything.
        unsafe {
            heap.collect_with_weak(&[dead, weak_only], |marked| {
                assert!(marked.is_marked(dead));
                assert!(marked.is_marked(weak_only));
                panic!("interrupted weak processing");
            })
            .unwrap();
        }
    }));
    assert!(failure.is_err());
    assert_eq!(heap.live_bytes, before);

    // SAFETY: no sweep has yet completed, and this callback removes every unmarked key.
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
    heap.set_min_gc_threshold(16);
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
