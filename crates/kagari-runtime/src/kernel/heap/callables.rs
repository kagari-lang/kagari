use std::{collections::HashMap, sync::Arc};

use kagari_exec::{decode_limits::MAX_FUNCTIONS, ids::FunctionRef};

use crate::kernel::code::{BodyIndex, CodeLease};

use super::{GcError, GcSlot};

/// An actor-local callable capability. Named slots select the active image;
/// a generated closure selects its exact image, including zero-capture bodies.
#[derive(Clone)]
pub(in crate::kernel) enum Callable {
    Named(FunctionRef),
    Generated {
        lease: Arc<CodeLease>,
        body: BodyIndex,
    },
}

// This discriminator is local to callable objects, not a general type tag.
// Verification and typed ingress establish that the receiver is callable.
pub(super) const NAMED_CALLABLE_TAG: u16 = u16::MAX;

/// Decode a callable's inline, non-reference payload.
///
/// # Safety
/// The slot must be null or a live object of verified callable type.
pub(super) unsafe fn read_named(slot: GcSlot) -> Option<Callable> {
    let ptr = slot.0?;
    // SAFETY: the caller keeps the object readable; the tagged allocation
    // is a single scalar leaf, not a reference or an aggregate.
    if unsafe { ptr.tag() } != NAMED_CALLABLE_TAG {
        return None;
    }
    let [slot] = (unsafe { ptr.scalars() }) else {
        return None;
    };
    (*slot < MAX_FUNCTIONS as u64).then(|| Callable::Named(FunctionRef::new(*slot as usize)))
}

/// Weak keys own only generated code leases, not their capture graphs.
#[derive(Default)]
pub(super) struct CallableTable(HashMap<GcSlot, (Arc<CodeLease>, BodyIndex)>);

impl CallableTable {
    pub(super) fn reserve(&mut self) -> Result<(), GcError> {
        self.0
            .try_reserve(1)
            .map_err(|_| GcError::AllocationFailure)
    }

    pub(super) fn insert_new(&mut self, slot: GcSlot, lease: Arc<CodeLease>, body: BodyIndex) {
        let previous = self.0.insert(slot, (lease, body));
        debug_assert!(
            previous.is_none(),
            "sweep must release a prior occupant's callable"
        );
    }

    pub(super) fn get(&self, slot: GcSlot) -> Option<Callable> {
        let (lease, body) = self.0.get(&slot)?;
        Some(Callable::Generated {
            lease: lease.clone(),
            body: *body,
        })
    }

    /// Call only after complete marking and before reclaiming any allocation.
    pub(super) unsafe fn prune_marked(&mut self) {
        // SAFETY: all keys were registered live in this heap and every sweep
        // prunes them before addresses become eligible for reuse.
        self.0
            .retain(|&slot, _| unsafe { slot.0.expect("callable allocation").is_marked() });
    }
}
