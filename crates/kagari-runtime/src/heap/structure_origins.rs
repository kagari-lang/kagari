//! Immutable allocation epochs in struct headers. Only overflow needs a
//! weak side table. A struct never uses its tag to select a variant.

use kagari_exec::layout::storage::Product;
use std::{collections::HashMap, slice};

#[cfg(any(test, feature = "gc-stress"))]
use super::verify::{Owner, Owners};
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

#[cfg(any(test, feature = "gc-stress"))]
impl StructureOrigins {
    pub(super) fn check_owners(&self, owners: &mut Owners) {
        if let Some(origins) = &self.0 {
            for (&slot, &epoch) in origins.iter() {
                assert!(owners.insert(slot, Owner::Origin(epoch)).is_none());
            }
        }
    }
}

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
        let layout = ObjectLayout::structure(refs.len(), scalars.len())?;
        self.allocate_struct(epoch, |heap, tag| {
            // SAFETY: the layout matches the caller's verified live edges.
            unsafe { heap.allocate_tails(layout, tag, refs, scalars) }
        })
    }

    fn allocate_struct(
        &mut self,
        epoch: u64,
        allocate: impl FnOnce(&mut Self, u16) -> Result<GcSlot, GcError>,
    ) -> Result<GcSlot, GcError> {
        let tag = inline_epoch(epoch).unwrap_or(OVERFLOW);
        if tag == OVERFLOW {
            self.structure_origins
                .0
                .get_or_insert_with(Box::default)
                .try_reserve(1)
                .map_err(|_| GcError::AllocationFailure)?;
        }
        let slot = allocate(self, tag)?;
        if tag == OVERFLOW {
            let origins = self.structure_origins.0.as_mut().expect("reserved origins");
            let previous = origins.insert(slot, epoch);
            debug_assert!(previous.is_none(), "reused struct retained an origin");
        }
        Ok(slot)
    }

    /// Copy an inline field directly from a stable owner into new backing.
    ///
    /// # Safety
    /// The exact source struct is rooted. No allocation below can collect.
    pub(crate) unsafe fn alloc_struct_field(
        &mut self,
        epoch: u64,
        receiver: GcSlot,
        offset: usize,
        words: usize,
    ) -> Result<GcSlot, GcError> {
        let ptr = receiver.ptr().ok_or(GcError::InvalidSlot)?;
        // SAFETY: the loan covers the non-collecting copy into disjoint storage.
        let field = unsafe { ptr.scalars() }
            .get(offset..)
            .and_then(|tail| tail.get(..words))
            .ok_or(GcError::InvalidIndex)?;
        unsafe { self.alloc_struct(epoch, &[], field) }
    }

    /// Decode directly into the new scalar tail after the allocation poll.
    ///
    /// # Safety
    /// The caller roots an exact product array and checks bounds and vacancy
    /// before polling. Keep the result live until publication.
    pub(crate) unsafe fn alloc_array_product(
        &mut self,
        epoch: u64,
        slot: GcSlot,
        index: usize,
        plan: &Product,
    ) -> Result<GcSlot, GcError> {
        let layout = ObjectLayout::structure(0, plan.words())?;
        self.allocate_struct(epoch, |heap, tag| {
            let (ptr, large) = heap.reserve_object_storage(layout.complete())?;
            // SAFETY: this exclusive reservation has no edges. Even an
            // interrupted conversion leaves complete, sweepable storage.
            unsafe {
                let start = ptr.initialize_prefix(layout, tag, &[], large);
                start.write_bytes(0, plan.words());
                let words = slice::from_raw_parts_mut(start, plan.words());
                heap.array_product(slot, index, plan, words)?;
            }
            Ok(GcSlot::from_ptr(ptr))
        })
    }

    /// Transfer a complete managed product without temporary staging.
    ///
    /// # Safety
    /// The exact source is a live immutable scalar record. The callback
    /// must not collect, modify this allocation or expose its loan.
    pub(crate) unsafe fn with_product<R>(
        &mut self,
        slot: GcSlot,
        words: usize,
        f: impl FnOnce(&mut GcHeap, &[u64]) -> Result<R, GcError>,
    ) -> Result<R, GcError> {
        let ptr = slot.ptr().ok_or(GcError::InvalidSlot)?;
        // SAFETY: the borrowed tail survives the disjoint, non-collecting transfer.
        let scalars = unsafe { ptr.scalars() };
        if scalars.len() != words {
            return Err(GcError::InvalidSlot);
        }
        f(self, scalars)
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
