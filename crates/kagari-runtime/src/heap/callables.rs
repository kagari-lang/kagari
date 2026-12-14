use std::sync::Arc;

use kagari_exec::{decode_limits::MAX_FUNCTIONS, ids::FunctionRef};
use rustc_hash::FxHashMap;

use crate::code::{BodyIndex, CodeLease};

use super::{GcError, GcHeap, GcSlot};

/// An actor-local callable capability. Named slots select the active image;
/// a generated closure selects its exact image, including zero-capture bodies.
/// A lookup can borrow the lease until admission; executing across a safepoint
/// requires ownership if the target is not in the current image.
pub(crate) enum Callable<L> {
    Named(FunctionRef),
    Generated { lease: L, body: BodyIndex },
}

// This discriminator is local to callable objects, not a general type tag.
// Verification and typed ingress establish that the receiver is callable.
pub(super) const NAMED_CALLABLE_TAG: u16 = u16::MAX;

/// Decode a callable's inline, non-reference payload.
///
/// # Safety
/// An object slot must be live and of verified callable type.
pub(super) unsafe fn read_named(slot: GcSlot) -> Option<FunctionRef> {
    let ptr = slot.ptr()?;
    // SAFETY: the caller keeps the object readable; the tagged allocation
    // is a single scalar leaf, not a reference or an aggregate.
    if unsafe { ptr.tag() } != NAMED_CALLABLE_TAG {
        return None;
    }
    let [slot] = (unsafe { ptr.scalars() }) else {
        return None;
    };
    (*slot < MAX_FUNCTIONS as u64).then(|| FunctionRef::new(*slot as usize))
}

/// A verified receiver slot in the generated closure's own image.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct CallerSlot {
    pub(crate) caller: BodyIndex,
    pub(crate) source: u32,
}

struct Generated {
    lease: Arc<CodeLease>,
    body: BodyIndex,
    checked: Option<CallerSlot>,
}

/// Only the allocator can mint these weak keys. Each entry keeps the
/// exact generated code lease alive until sweep.
#[derive(Default)]
pub(super) struct CallableTable(FxHashMap<GcSlot, Generated>);

impl GcHeap {
    /// Read only the target of an active-image generated callable.
    /// Callers still need an exact signature proof for the selected body.
    pub(crate) fn generated_target(&self, receiver: GcSlot, image: u64) -> Option<BodyIndex> {
        let entry = self.callables.0.get(&receiver)?;
        (entry.lease.image_id() == image).then_some(entry.body)
    }

    /// Reuse a successful signature check only within the closure's exact
    /// image. The receiver's weak entry expires before address reuse.
    /// Named values always select through the current image.
    ///
    /// # Safety
    /// An object receiver must be live and of verified callable type. The
    /// validator must check this slot's signature in the active image.
    #[inline]
    pub(crate) unsafe fn active_callable(
        &mut self,
        receiver: GcSlot,
        image: u64,
        site: CallerSlot,
        verify: impl FnOnce(Callable<&Arc<CodeLease>>) -> Option<BodyIndex>,
    ) -> Option<BodyIndex> {
        // SAFETY: the caller keeps the exact typed receiver live.
        if let Some(slot) = unsafe { read_named(receiver) } {
            return verify(Callable::Named(slot));
        }
        let entry = self.callables.0.get_mut(&receiver)?;
        if entry.lease.image_id() != image {
            return None;
        }
        if entry.checked != Some(site) {
            verify(Callable::Generated {
                lease: &entry.lease,
                body: entry.body,
            })?;
            entry.checked = Some(site);
        }
        Some(entry.body)
    }
}

impl CallableTable {
    /// A native hit may not grow this table after reserving a page slot.
    pub(super) fn has_space(&self) -> bool {
        self.0.len() < self.0.capacity()
    }

    pub(super) fn reserve(&mut self) -> Result<(), GcError> {
        self.0
            .try_reserve(1)
            .map_err(|_| GcError::AllocationFailure)
    }

    pub(super) fn insert_new(&mut self, slot: GcSlot, lease: Arc<CodeLease>, body: BodyIndex) {
        let previous = self.0.insert(
            slot,
            Generated {
                lease,
                body,
                checked: None,
            },
        );
        debug_assert!(
            previous.is_none(),
            "sweep must release a prior occupant's callable"
        );
    }

    pub(super) fn get(&self, slot: GcSlot) -> Option<Callable<&Arc<CodeLease>>> {
        let Generated { lease, body, .. } = self.0.get(&slot)?;
        Some(Callable::Generated { lease, body: *body })
    }

    /// Call only after complete marking and before reclaiming any allocation.
    pub(super) unsafe fn prune_marked(&mut self) {
        // SAFETY: all keys were registered live in this heap and every sweep
        // prunes them before addresses become eligible for reuse.
        self.0
            .retain(|&slot, _| unsafe { slot.ptr().expect("callable allocation").is_marked() });
    }
}
