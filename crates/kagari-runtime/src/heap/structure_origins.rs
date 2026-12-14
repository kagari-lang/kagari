//! Immutable allocation epochs in struct headers. Only overflow needs a
//! weak side table. A struct never uses its tag to select a variant.

use std::collections::HashMap;

use super::{GcError, GcHeap, GcSlot, ObjectLayout};

const OVERFLOW: u16 = u16::MAX;

pub(super) fn inline_epoch(epoch: u64) -> Option<u16> {
    u16::try_from(epoch).ok().filter(|tag| *tag != OVERFLOW)
}

#[derive(Default)]
#[expect(
    clippy::box_collection,
    reason = "Keep the per-actor field pointer-sized until the first overflowing epoch"
)]
pub(super) struct StructureOrigins(Option<Box<HashMap<GcSlot, u64>>>);

impl StructureOrigins {
    /// Discard weak entries before their storage can be reused.
    ///
    /// # Safety
    /// The owning heap has marked all live objects and has yet to reclaim any.
    pub(super) unsafe fn prune_marked(&mut self) {
        if let Some(origins) = &mut self.0 {
            // SAFETY: entries were inserted on allocation and every earlier
            // sweep removed its dead keys before recycling their storage.
            origins.retain(|slot, _| unsafe { slot.ptr().expect("struct allocation").is_marked() });
            if origins.is_empty() {
                self.0 = None;
            }
        }
    }
}

impl GcHeap {
    /// Allocate a script struct in its supplying image's generation.
    ///
    /// # Safety
    /// The supplied edges must satisfy `alloc`'s edge contract.
    pub(crate) unsafe fn alloc_struct(
        &mut self,
        epoch: u64,
        refs: &[GcSlot],
        scalars: &[u64],
    ) -> Result<GcSlot, GcError> {
        let tag = inline_epoch(epoch).unwrap_or(OVERFLOW);
        if tag == OVERFLOW {
            self.structure_origins
                .0
                .get_or_insert_with(Box::default)
                .try_reserve(1)
                .map_err(|_| GcError::AllocationFailure)?;
        }
        let layout = ObjectLayout::structure(refs.len(), scalars.len())?;
        // SAFETY: the layout matches the caller's verified live edges.
        let slot = unsafe { self.allocate_tails(layout, tag, refs, scalars) }?;
        if tag == OVERFLOW {
            let origins = self.structure_origins.0.as_mut().expect("reserved origins");
            let previous = origins.insert(slot, epoch);
            debug_assert!(previous.is_none(), "reused struct retained an origin");
        }
        Ok(slot)
    }

    /// # Safety
    /// The allocation must be live in this actor throughout the lookup.
    pub(crate) unsafe fn structure_generation(&self, slot: GcSlot) -> Result<u64, GcError> {
        // SAFETY: the caller keeps the checked object live.
        let tag = unsafe { self.struct_tag(slot) }.ok_or(GcError::InvalidSlot)?;
        if tag != OVERFLOW {
            return Ok(u64::from(tag));
        }
        self.structure_origins
            .0
            .as_ref()
            .and_then(|origins| origins.get(&slot))
            .copied()
            .ok_or(GcError::InvalidSlot)
    }
}

#[cfg(test)]
mod tests {
    use super::{GcHeap, OVERFLOW};

    #[test]
    fn structure_origins_survive_marking_and_clear_before_slot_reuse() {
        let mut heap = GcHeap::new();
        let limit = u64::from(OVERFLOW);
        // SAFETY: no reference edges. All generation reads precede collection
        // or name an explicit survivor of that collection.
        unsafe {
            let old = heap.alloc_struct(limit, &[], &[11]).unwrap();
            let small = heap.alloc_struct(limit - 1, &[], &[12]).unwrap();
            let large = heap.alloc_struct(u64::MAX, &[], &[22]).unwrap();
            assert_eq!(heap.structure_generation(old), Ok(limit));
            heap.collect(&[small, large]).unwrap();
            assert_eq!(heap.structure_generation(small), Ok(limit - 1));
            assert_eq!(heap.structure_generation(large), Ok(u64::MAX));

            let reused = heap.alloc_struct(limit + 1, &[], &[33]).unwrap();
            assert_eq!(reused, old);
            assert_eq!(heap.structure_generation(reused), Ok(limit + 1));

            heap.collect(&[small]).unwrap();
        }
        assert!(heap.structure_origins.0.is_none());
    }
}
