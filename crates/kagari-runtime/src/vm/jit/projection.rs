//! Replay the actual callback ABI and the raw accesses made by take_bit.
//! Miri cannot execute native code. The architecture witness checks that path.
use std::{ptr, sync::Arc};

use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION,
    heap::ArrayKind,
    jit::{AllocationLayout, JitBanks},
};

use super::{
    Invocation, JIT_STATUS_ENGINE_FAULT, JIT_STATUS_OK, JIT_STATUS_TAIL, Stopped, new_buffer,
    release_guards, repeat_ref, repeat_scalar, reserve, text::copy_slice,
};
use crate::{
    code::{
        BodyIndex, Published,
        tests::{calling_product, describe_closure, i32_constant, verify},
    },
    heap::{GcHeap, GcSlot, callables::Callable, storage::NativeTail},
    vm::{RuntimeLimits, Vm},
};

fn with_index(run: impl FnOnce(&mut Invocation<'_, '_>, BodyIndex, AllocationLayout)) {
    let cancel = CancellationToken::default();
    let linked = Published::link(verify(calling_product(i32_constant(7), false)), &cancel).unwrap();
    let mut revision = Arc::try_unwrap(linked.revision).unwrap();
    let entry = revision.entry().unwrap();
    let target = revision.body_index(entry).unwrap();
    let anchor = BodyIndex::new(target.index() ^ 1);
    describe_closure(&mut revision.code, target, 1, [0, 1]);
    describe_closure(&mut revision.code, anchor, 2, [0, 0]);
    let layout = GcHeap::native_layout(NativeTail::Closure(target, 1), [0, 1]).unwrap();
    let mut vm = Vm::dedicated(Arc::new(revision), RuntimeLimits::default());
    vm.with_execution([0, 1], &cancel, |e| {
        e.enter(entry, &[]).unwrap();
        let lease = e.image.code.resolved(anchor).capture();
        // SAFETY: the mock bodies are never invoked. The first registration
        // supplies an empty row and spare binding capacity for tag 1.
        unsafe { e.heap.alloc_callable(Callable::Generated(&lease), &[], &[]) }.unwrap();
        let mut state = Invocation::new(e.jit_banks(), e);
        assert_eq!(state.banks.closure_row_count, 3);
        run(&mut state, target, layout);
    });
}

// SAFETY: the caller supplies one exclusive, uninitialized 16-byte slot,
// the verified single-scalar header and a disjoint root destination.
unsafe fn publish(slot: *mut u8, header: u64, payload: u64, root: &mut GcSlot) {
    assert!(!slot.is_null());
    unsafe {
        slot.cast::<u64>().write(header);
        slot.cast::<u64>().add(1).write(payload);
        ptr::from_mut(root).cast::<*mut u8>().write(slot);
    }
}

// SAFETY: the current loan must have a live same-image tag 1 binding
// and a non-last free slot in its 16-byte class.
unsafe fn claim(
    banks: &JitBanks,
    layout: AllocationLayout,
    image: u64,
    row: u16,
    root: &mut GcSlot,
) {
    assert!(banks.closure_row_count > 1);
    let tag = unsafe { banks.closure_rows.add(1).read() };
    assert_eq!((tag.image, tag.row), (image, row));
    let bitmap = layout.bitmap.unwrap();
    assert_eq!(bitmap.stride, 16);
    let field = |offset: u16| banks.heap.cast::<u8>().wrapping_add(usize::from(offset));
    let free = field(bitmap.free).cast::<u64>();
    let live = field(bitmap.live).cast::<usize>();
    // SAFETY: the offsets and widths come from the allocator's linked
    // layout. No Rust heap access intervenes before root publication.
    unsafe {
        let mask = free.read();
        assert!(mask.count_ones() > 1);
        let after = mask & (mask - 1);
        let next = live.read().checked_add(16).unwrap();
        assert!(next <= banks.ceiling);
        let base = field(bitmap.base).cast::<*mut u8>().read();
        let slot = base.add(mask.trailing_zeros() as usize * 16);
        free.write(after);
        live.write(next);
        publish(slot, layout.header, 42, root);
        assert_eq!(free.read(), after);
    }
}

#[test]
fn reservation_hit_cold_miss_relocation_and_row_repair() {
    with_index(|state, target, layout| {
        let image = state.execution.image.image_id();
        let indexed = state.banks.closure_rows;
        let mut roots = [GcSlot::NULL; 4];
        let cold = GcHeap::native_layout(NativeTail::Variant(0), [0, 63]).unwrap();
        assert_eq!(cold.bitmap.unwrap().stride, 512);
        // SAFETY: active callback parameters belong to this invocation.
        // Each claim is immediately initialized and rooted before transfer.
        unsafe {
            let raw = reserve(ptr::from_mut(state).cast(), layout.request as usize);
            publish(raw, layout.header, 17, &mut roots[0]);
            assert_eq!(state.banks.closure_rows, indexed);
            claim(&state.banks, layout, image, 2, &mut roots[1]);
            assert!(reserve(ptr::from_mut(state).cast(), cold.request as usize).is_null());
            claim(&state.banks, layout, image, 2, &mut roots[2]);
            assert_eq!(state.execution.heap.live_bytes(), 64);
            state.banks.ceiling = 0;
            assert!(reserve(ptr::from_mut(state).cast(), layout.request as usize).is_null());
            assert_eq!(state.banks.ceiling, 0);
            // Trigger real relocation and drop the unrooted tag 2. The
            // last row (tag 1) must be swapped into the first binding.
            assert_eq!(
                state.helper(None, |e, _, _| {
                    assert_eq!(e.heap.live_bytes(), 64);
                    e.heap.relocate_callable_index();
                    e.heap.collect(&roots)?;
                    Ok(JIT_STATUS_TAIL)
                }),
                JIT_STATUS_TAIL
            );
            // Reject the stale index by identity before any dereference.
            assert_ne!(state.banks.closure_rows, indexed);
            claim(&state.banks, layout, image, 1, &mut roots[3]);
            let heap = &mut *state.execution.heap;
            heap.collect(&roots).unwrap();
            assert_eq!(heap.live_bytes(), 64);
            for (i, &root) in roots.iter().enumerate() {
                assert!(!roots[..i].contains(&root));
                let body = heap.generated_target(root, image).unwrap();
                assert_eq!(
                    body.body.id(),
                    state.execution.image.code.resolved(target).body.id()
                );
                assert_eq!(heap.scalars(root).unwrap(), &[if i == 0 { 17 } else { 42 }]);
            }
        }
    });
}

#[test]
fn initial_projection_and_extra_renewal_after_a_shared_index_read() {
    with_index(|state, target, layout| {
        let lease = state.execution.image.code.resolved(target).capture();
        let image = lease.image_id();
        let mut roots = [GcSlot::NULL; 3];
        // SAFETY: the existing binding has the same scalar capture layout.
        // Renew after the historical extra read, before making any writes.
        unsafe {
            roots[0] = state
                .execution
                .heap
                .alloc_callable(Callable::Generated(&lease), &[], &[8])
                .unwrap();
            state.execution.refresh_jit_banks(&mut state.banks);
            claim(&state.banks, layout, image, 2, &mut roots[1]);
            state.execution.heap.renew_leaf(&mut state.banks);
            state.execution.heap.project_callables(&mut state.banks);
            state.execution.heap.renew_leaf(&mut state.banks);
            claim(&state.banks, layout, image, 2, &mut roots[2]);
            let heap = &mut *state.execution.heap;
            heap.collect(&roots).unwrap();
            assert_eq!(heap.live_bytes(), 48);
            assert_eq!(heap.scalars(roots[2]).unwrap(), &[42]);
        }
    });
}

#[test]
fn repeat_buffer_and_guard_return_each_allow_another_claim() {
    with_index(|state, _, layout| {
        let image = state.execution.image.image_id();
        let mut roots = [GcSlot::NULL; 6];
        // SAFETY: no safepoint until all slots and the repeated edge have
        // been initialized. Both array leaves select the 16-byte class.
        unsafe {
            let raw = reserve(ptr::from_mut(state).cast(), layout.request as usize);
            publish(raw, layout.header, 17, &mut roots[0]);
            let array = repeat_ref(ptr::from_mut(state).cast(), raw.cast(), 1);
            assert!(!array.is_null());
            ptr::from_mut(&mut roots[1]).cast::<*mut u8>().write(array);
            claim(&state.banks, layout, image, 2, &mut roots[2]);
            let buffer = new_buffer(ptr::from_mut(state).cast(), ArrayKind::Ref, 1);
            assert!(!buffer.is_null());
            ptr::from_mut(&mut roots[3]).cast::<*mut u8>().write(buffer);
            claim(&state.banks, layout, image, 2, &mut roots[4]);
            assert_eq!(
                release_guards(ptr::from_mut(state).cast(), 0),
                JIT_STATUS_OK
            );
            claim(&state.banks, layout, image, 2, &mut roots[5]);
            let heap = &mut *state.execution.heap;
            heap.collect(&&roots[1..]).unwrap();
            assert_eq!(heap.live_bytes(), 96);
            assert_eq!(heap.array_ref(roots[1], 0), Ok(roots[0]));
            assert_eq!(heap.array_len(roots[3]), Ok(1));
        }
    });
}

#[test]
fn scalar_repeat_renews_the_heap_on_hits_and_clean_misses() {
    with_index(|state, _, layout| {
        let image = state.execution.image.image_id();
        let mut roots = [GcSlot::NULL; 8];
        let seed = (-17i32) as u64;
        // SAFETY: the anchor opened class 16. Claims use the renewed loan,
        // and all successful allocations are rooted before collection.
        unsafe {
            let raw = reserve(ptr::from_mut(state).cast(), layout.request as usize);
            publish(raw, layout.header, 17, &mut roots[7]);
            for (root, (kind, bits, n)) in roots[..5].iter_mut().zip([
                (ArrayKind::Bool, 2, 1),
                (ArrayKind::I8, 128, 0),
                (ArrayKind::I32, seed, (1 << 32) + 2),
                (ArrayKind::I32, seed, 17),   // cold class
                (ArrayKind::I32, seed, 1024), // large allocation
            ]) {
                state.banks.heap = ptr::null_mut();
                assert!(repeat_scalar(ptr::from_mut(state).cast(), kind, bits, n).is_null());
                assert!(!state.banks.heap.is_null());
                claim(&state.banks, layout, image, 2, root);
            }
            state.banks.heap = ptr::null_mut();
            let array = repeat_scalar(ptr::from_mut(state).cast(), ArrayKind::I32, seed, 2);
            assert!(!array.is_null());
            ptr::from_mut(&mut roots[5]).cast::<*mut u8>().write(array);
            assert!(!state.banks.heap.is_null());
            claim(&state.banks, layout, image, 2, &mut roots[6]);
            let heap = &mut *state.execution.heap;
            assert_eq!(heap.live_bytes(), 9 * 16);
            heap.collect(&roots).unwrap();
            assert_eq!(heap.live_bytes(), 8 * 16);
            assert_eq!(heap.array_len(roots[5]), Ok(2));
            for i in 0..2 {
                assert_eq!(heap.array_scalar(roots[5], i), Ok(seed));
            }
        }
    });
}

#[test]
fn slice_hit_and_cold_miss_renew_before_the_next_claim() {
    with_index(|state, _, layout| {
        let image = state.execution.image.image_id();
        let mut roots = [GcSlot::NULL; 4];
        let text = "é🙂";
        // SAFETY: both ranges are valid UTF-8. The closure in class 16
        // makes the six-byte copy a hit, while class 12 is still cold.
        unsafe {
            let raw = reserve(ptr::from_mut(state).cast(), layout.request as usize);
            publish(raw, layout.header, 17, &mut roots[0]);
            assert!(copy_slice(ptr::from_mut(state).cast(), text.as_ptr(), 2).is_null());
            claim(&state.banks, layout, image, 2, &mut roots[1]);
            let raw = copy_slice(ptr::from_mut(state).cast(), text.as_ptr(), text.len());
            assert!(!raw.is_null());
            ptr::from_mut(&mut roots[2]).cast::<*mut u8>().write(raw);
            if EXECUTION_CANCELLATION {
                state.execution.cancel.cancel();
                let cancelled = copy_slice(ptr::from_mut(state).cast(), text.as_ptr(), text.len());
                assert!(cancelled.is_null());
            }
            claim(&state.banks, layout, image, 2, &mut roots[3]);
            let heap = &mut *state.execution.heap;
            assert_eq!(heap.live_bytes(), 80); // Four roots and the unrooted anchor.
            heap.collect(&roots).unwrap();
            assert_eq!(heap.live_bytes(), 64);
            assert_eq!(heap.string(roots[2]).unwrap(), text);
        }
    });
}

#[test]
fn binding_unwind_stops_before_replay_and_leaves_a_traceable_empty_slot() {
    with_index(|state, _, layout| {
        state.execution.heap.panic_on_next_binding();
        state.execution.refresh_jit_banks(&mut state.banks);
        // SAFETY: failure transfers no slot or writable projection to the
        // caller. The second request must be rejected before touching supply.
        unsafe {
            assert!(reserve(ptr::from_mut(state).cast(), layout.request as usize).is_null());
            assert!(matches!(state.stopped, Some(Stopped::Panic(_))));
            assert!(reserve(ptr::from_mut(state).cast(), layout.request as usize).is_null());
            assert_eq!(
                state.helper(None, |_, _, _| panic!("replayed")),
                JIT_STATUS_ENGINE_FAULT
            );
            let heap = &mut *state.execution.heap;
            assert_eq!(heap.live_bytes(), 32);
            heap.collect(&[]).unwrap();
            assert_eq!(heap.live_bytes(), 0);
        }
    });
}
