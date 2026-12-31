use super::{Invocation, remember};
use crate::{
    code::tests::{calling_product, i32_constant, projection::link_projected, verify},
    heap::GcSlot,
    vm::{RuntimeLimits, Vm},
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::heap::{self, ArrayKind};
use std::ptr;

#[test]
fn generated_recorder_contains_metadata_failure_without_store_replay() {
    let cancel = CancellationToken::default();
    let linked = link_projected(verify(calling_product(i32_constant(7), false)), &cancel).unwrap();
    let entry = linked.revision.entry().unwrap();
    let mut vm = Vm::dedicated(linked.revision, RuntimeLimits::default());
    vm.with_execution([0, 1], &cancel, |execution| {
        execution.enter(entry, &[]).unwrap();
        for unwind in [false, true] {
            let h = &mut *execution.heap;
            let parent = h
                .alloc_array(ArrayKind::Ref, 129, |h, n| h.check_allocation(n))
                .unwrap();
            let retained = h.alloc_leaf(0, &[73]).unwrap();
            // SAFETY: the admitted fixture has no managed inputs. A single
            // exclusive machine store updates the last slot and card of
            // this rooted array. Only the array survives as a root.
            unsafe {
                h.collect(&[parent, retained]).unwrap();
                let bytes = h.live_bytes();
                let child = h.alloc_leaf(0, &[42]).unwrap();
                if unwind {
                    h.panic_on_next_dirty_append();
                } else {
                    h.fail_next_dirty_append();
                }
                let mut state = Invocation::new(execution.jit_banks(), execution);
                assert!(state.banks.ceiling > 0);
                let raw = ptr::from_ref(&parent).cast::<*mut u8>().read();
                let slots = raw.add(heap::HEADER as usize).cast::<GcSlot>();
                let cards = slots.add(129).cast::<u8>();
                slots.add(128).write(child);
                cards.add(2).write(1);
                remember(ptr::from_mut(&mut state).cast(), raw);
                assert_eq!(state.banks.ceiling, 0);
                assert!(state.stopped.is_none());
                assert_eq!(*raw & heap::OLD, heap::BARRIER);
                assert_eq!(*cards.add(2), 1);
                let h = &mut *state.execution.heap;
                assert!(h.collection_due());
                assert_eq!(h.array_ref(parent, 128), Ok(child));
                h.collect_due(&[parent], 0).unwrap();
                assert_eq!(h.array_ref(parent, 128), Ok(child));
                assert_eq!(h.scalars(child).unwrap(), [42]);
                assert_eq!(*cards.add(2), 0);
                // A fresh Full also dropped the unrelated old leaf.
                assert_eq!(h.live_bytes(), bytes);
                assert!(state.execution.jit_banks().ceiling > 0);
            }
        }
    });
}
