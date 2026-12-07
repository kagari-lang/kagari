use std::{collections::HashMap, sync::Arc};

use kagari_exec::ids::FunctionRef;

use crate::kernel::code::ProgramImage;

use super::{GcError, GcSlot};

/// An actor-local callable capability. Named slots select the active image;
/// a generated closure selects its exact image, including zero-capture bodies.
#[derive(Clone)]
pub(in crate::kernel) enum Callable {
    Named(FunctionRef),
    Generated {
        image: Arc<ProgramImage>,
        function: FunctionRef,
    },
}

/// The flat object carries only its typed tails. This weak-keyed side table
/// leases code without rooting the object, or anything in its capture graph.
#[derive(Default)]
pub(super) struct CallableTable(HashMap<GcSlot, Callable>);

impl CallableTable {
    pub(super) fn reserve(&mut self) -> Result<(), GcError> {
        self.0
            .try_reserve(1)
            .map_err(|_| GcError::AllocationFailure)
    }

    pub(super) fn insert_new(&mut self, slot: GcSlot, target: Callable) {
        let previous = self.0.insert(slot, target);
        debug_assert!(
            previous.is_none(),
            "sweep must release a prior occupant's callable"
        );
    }

    pub(super) fn get(&self, slot: GcSlot) -> Option<&Callable> {
        self.0.get(&slot)
    }

    /// Call only after complete marking and before reclaiming any allocation.
    pub(super) unsafe fn prune_marked(&mut self) {
        // SAFETY: all keys were registered live in this heap and every sweep
        // prunes them before addresses become eligible for reuse.
        self.0
            .retain(|&slot, _| unsafe { slot.0.expect("callable allocation").is_marked() });
    }
}
