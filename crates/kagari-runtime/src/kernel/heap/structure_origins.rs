//! Weak allocation provenance for post-publication script structs.

use std::collections::HashMap;

use super::{GcError, GcHeap, GcSlot};

// This lazy owner costs one pointer in every actor. On macOS arm64 it saves
// 40 bytes in the actor shell at the cost of a separate table allocation only
// for actors that allocate post-publication structs.
#[derive(Default)]
#[expect(
    clippy::box_collection,
    reason = "Keep the per-actor field pointer-sized until there is a post-publication struct"
)]
pub(super) struct StructureOrigins(Option<Box<HashMap<GcSlot, u64>>>);

impl StructureOrigins {
    /// The initial image uses implicit generation zero, so its allocations
    /// never populate this table.
    pub(super) fn generation(&self, slot: GcSlot) -> u64 {
        self.0
            .as_ref()
            .and_then(|origins| origins.get(&slot))
            .copied()
            .unwrap_or_default()
    }

    /// Discard weak entries before their storage can be reused.
    ///
    /// # Safety
    /// The owning heap has marked all live objects and has yet to reclaim any.
    pub(super) unsafe fn prune_marked(&mut self) {
        if let Some(origins) = &mut self.0 {
            // SAFETY: entries were inserted on allocation and every earlier
            // sweep removed its dead keys before recycling their storage.
            origins.retain(|slot, _| unsafe { slot.0.expect("struct allocation").is_marked() });
            if origins.is_empty() {
                self.0 = None;
            }
        }
    }
}

impl GcHeap {
    /// Allocate a script struct and optionally record its supplying image epoch.
    /// This uses ordinary struct storage and never initiates collection.
    ///
    /// # Safety
    /// The supplied edges are live in this heap at the checked allocation site.
    pub(in crate::kernel) unsafe fn alloc_struct(
        &mut self,
        epoch: u64,
        refs: &[GcSlot],
        scalars: &[u64],
    ) -> Result<GcSlot, GcError> {
        if epoch == 0 {
            // SAFETY: the caller supplies verified, live refs.
            return unsafe { self.alloc(0, refs, scalars) };
        }
        self.structure_origins
            .0
            .get_or_insert_with(Box::default)
            .try_reserve(1)
            .map_err(|_| GcError::AllocationFailure)?;
        // SAFETY: the caller supplies verified, live refs.
        let slot = unsafe { self.alloc(0, refs, scalars) }?;
        let previous = self
            .structure_origins
            .0
            .as_mut()
            .expect("reserved struct provenance")
            .insert(slot, epoch);
        debug_assert!(
            previous.is_none(),
            "reused struct storage retained an origin"
        );
        Ok(slot)
    }

    /// Resolve the origin of a live typed script struct in this actor.
    pub(in crate::kernel) fn structure_generation(&self, slot: GcSlot) -> u64 {
        self.structure_origins.generation(slot)
    }
}

#[cfg(test)]
mod tests {
    use super::GcHeap;

    #[test]
    fn structure_origins_survive_marking_and_clear_before_slot_reuse() {
        let mut heap = GcHeap::new();
        // SAFETY: these scalar-only objects have no reference edges.
        let old = unsafe { heap.alloc_struct(1, &[], &[11]) }.unwrap();
        let live = unsafe { heap.alloc_struct(2, &[], &[22]) }.unwrap();
        // SAFETY: live belongs to this heap and is the only retained object.
        unsafe { heap.collect(&[live]) }.unwrap();
        assert_eq!(heap.structure_generation(live), 2);

        // SAFETY: no references, and the preceding sweep released old.
        let reused = unsafe { heap.alloc_struct(0, &[], &[33]) }.unwrap();
        assert_eq!(reused, old);
        assert_eq!(heap.structure_generation(reused), 0);

        // SAFETY: no retained slots.
        unsafe { heap.collect(&[]) }.unwrap();
        assert!(heap.structure_origins.0.is_none());
    }
}
