use std::{cell::Cell, mem};

use kagari_exec::{
    ids::FunctionRef,
    jit::{JitBanks, JitClosureRow},
};
use rustc_hash::FxBuildHasher;

use crate::code::{BodyIndex, Selection};

#[cfg(any(test, feature = "gc-stress"))]
use super::verify::{Occupied, Owner, Owners, Selected};
use super::{
    GcError, GcHeap, GcSlot,
    collection::Collection,
    weak::{Releases, Retirement, WeakTable},
};

/// An actor-local callable capability. Named slots select the active image;
/// a generated closure selects its exact image, including zero-capture bodies.
/// A lookup can borrow the lease until admission; executing across a safepoint
/// requires ownership if the target is not in the current image.
pub(crate) enum Callable<L> {
    Named(FunctionRef),
    Generated(L),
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
    u32::try_from(*slot)
        .ok()
        .map(|slot| FunctionRef::new(slot as usize))
}

/// A verified receiver slot in the generated closure's own image.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct CallerSlot {
    pub(crate) caller: BodyIndex,
    pub(crate) source: u32,
}

struct Generated {
    lease: Selection,
    checked: Cell<Option<CallerSlot>>,
}

impl Generated {
    fn new(lease: Selection) -> Self {
        Self {
            lease,
            checked: Cell::new(None),
        }
    }
}

struct Binding {
    tag: u16,
    marked: bool,
    target: Generated,
}

/// Each nonzero dispatch tag identifies one body in a pinned lease.
/// Only untagged callables need per-object metadata. The sparse index
/// holds one-based rows for this actor and zero for absent tags.
#[derive(Default)]
pub(super) struct CallableTable {
    untagged: WeakTable<Generated, FxBuildHasher>,
    index: Vec<JitClosureRow>,
    shared: Vec<Binding>,
    #[cfg(test)]
    panic_on_insert: bool,
}

impl GcHeap {
    #[cfg(test)]
    pub(crate) fn relocate_untagged_callables(&mut self) {
        let entries = &mut self.callables.untagged.entries;
        assert!(!entries.is_empty());
        // Keep the old allocation alive until the replacement has its own backing.
        let mut old = mem::take(entries);
        entries.extend(old.drain());
    }

    #[cfg(all(test, target_pointer_width = "64", target_endian = "little"))]
    pub(crate) fn relocate_callable_index(&mut self) {
        assert!(!self.callables.index.is_empty());
        // Allocate while the old backing is still owned. Capacity growth
        // alone would allow an in-place resize.
        self.callables.index = self.callables.index.clone();
    }

    #[cfg(all(test, target_pointer_width = "64", target_endian = "little"))]
    pub(crate) fn panic_on_next_binding(&mut self) {
        self.callables.panic_on_insert = true;
    }

    pub(crate) fn project_callables(&self, banks: &mut JitBanks) {
        banks.closure_rows = self.callables.index.as_ptr();
        banks.closure_row_count = self.callables.index.len();
    }

    /// Read only the target of an active-image generated callable.
    /// Callers still need an exact signature proof for the selected body.
    ///
    /// # Safety
    /// The receiver must be a live callable in this actor.
    #[cfg(test)]
    pub(crate) unsafe fn generated_target(
        &self,
        receiver: GcSlot,
        image: u64,
    ) -> Option<&Selection> {
        // SAFETY: the caller keeps the receiver rooted until publication.
        let entry = unsafe { self.callables.lookup(receiver) }?;
        (entry.lease.image_id() == image).then_some(&entry.lease)
    }

    /// Reuse a successful signature check only within the closure's exact
    /// image. The check depends on the selected body and caller slot only.
    /// Named values always select through the current image.
    ///
    /// # Safety
    /// An object receiver must be live and of verified callable type. The
    /// validator must check this slot's signature in the active image.
    #[inline]
    pub(crate) unsafe fn active_callable(
        &self,
        receiver: GcSlot,
        image: u64,
        site: CallerSlot,
        verify: impl FnOnce(&Selection) -> bool,
    ) -> Option<Callable<&Selection>> {
        // SAFETY: the caller keeps the exact typed receiver live.
        if let Some(slot) = unsafe { read_named(receiver) } {
            return Some(Callable::Named(slot));
        }
        // SAFETY: the verified callable stays live through the signature check.
        let entry = unsafe { self.callables.lookup(receiver) }?;
        if entry.lease.image_id() != image {
            return None;
        }
        if entry.checked.get() != Some(site) {
            if !verify(&entry.lease) {
                return None;
            }
            entry.checked.set(Some(site));
        }
        Some(Callable::Generated(&entry.lease))
    }
}

#[cfg(any(test, feature = "gc-stress"))]
impl CallableTable {
    pub(super) fn check_owners(&self, owners: &mut Owners, occupied: &Occupied, marking: bool) {
        self.untagged.check_keys(occupied);
        for (&slot, target) in &self.untagged.entries {
            let id = Owner::Closure((&target.lease).into());
            assert!(owners.insert(slot, id).is_none());
        }
        for (row, entry) in self
            .index
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.row != 0)
        {
            let binding = &self.shared[usize::from(entry.row) - 1];
            assert_eq!(usize::from(binding.tag), row);
            assert_eq!(entry.image, binding.target.lease.image_id());
        }
        for (row, binding) in self.shared.iter().enumerate() {
            assert_eq!(self.row(binding.tag), Some(row));
            assert!(marking || !binding.marked, "binding mark outside trace");
        }
    }

    pub(super) fn shared_count(&self) -> usize {
        self.shared.len()
    }

    pub(super) fn check_shared(&self, tag: u16) -> Option<Selected> {
        if tag == 0 {
            return None;
        }
        let binding = &self.shared[self.row(tag).expect("lost shared closure binding")];
        Some((&binding.target.lease).into())
    }
}

impl CallableTable {
    fn row(&self, tag: u16) -> Option<usize> {
        usize::from(self.index.get(usize::from(tag))?.row).checked_sub(1)
    }

    /// A tag pins one definition. A second selection of that definition
    /// can coexist using ordinary per-instance metadata until the last
    /// instance from the first selection has been swept.
    pub(super) fn selection(&self, tag: u16) -> Option<u64> {
        let binding = self.index.get(usize::from(tag))?;
        (binding.row != 0).then_some(binding.image)
    }

    /// # Safety
    /// The slot must hold a live callable in this actor.
    unsafe fn lookup(&self, slot: GcSlot) -> Option<&Generated> {
        // SAFETY: the receiver has an initialized object header.
        let tag = unsafe { slot.ptr()?.shared_tag() };
        if tag == 0 {
            return self.untagged.entries.get(&slot);
        }
        Some(&self.shared[self.row(tag)?].target)
    }

    // After reserving a page slot, registration must not need to grow.
    pub(super) fn has_space(&self, tag: u16) -> bool {
        if tag == 0 {
            self.untagged.has_space()
        } else {
            usize::from(tag) < self.index.len() && self.shared.len() < self.shared.capacity()
        }
    }

    // Grow metadata before allocation without pinning a new target.
    pub(super) fn reserve(&mut self, tag: u16) -> Result<(), GcError> {
        if tag == 0 {
            return self.untagged.reserve();
        }
        let len = usize::from(tag) + 1;
        if len > self.index.len() {
            self.index
                .try_reserve(len - self.index.len())
                .map_err(|_| GcError::AllocationFailure)?;
            self.index.resize(len, JitClosureRow::default());
        }
        self.shared
            .try_reserve(1)
            .map_err(|_| GcError::AllocationFailure)
    }

    pub(super) fn insert_new(&mut self, slot: GcSlot, tag: u16, lease: Selection) {
        #[cfg(test)]
        assert!(
            !mem::take(&mut self.panic_on_insert),
            "injected binding failure"
        );
        debug_assert_ne!(tag, NAMED_CALLABLE_TAG);
        debug_assert!(self.row(tag).is_none() && self.has_space(tag));
        let image = lease.image_id();
        let target = Generated::new(lease);
        if tag == 0 {
            self.untagged.insert_new(slot, target);
        } else {
            self.shared.push(Binding {
                tag,
                marked: false,
                target,
            });
            self.index[usize::from(tag)] = JitClosureRow {
                image,
                row: self.shared.len() as u16,
            };
        }
    }

    pub(super) fn clear_marks(&mut self) {
        for binding in &mut self.shared {
            binding.marked = false;
        }
    }

    pub(super) fn mark(&mut self, tag: u16) {
        let index = self.row(tag).expect("live closure owns its binding");
        self.shared[index].marked = true;
    }

    /// # Safety
    /// The slot must be a live callable in this actor.
    pub(super) unsafe fn get(&self, slot: GcSlot) -> Option<Callable<&Selection>> {
        // SAFETY: the caller keeps this verified callable live.
        let Generated { lease, .. } = unsafe { self.lookup(slot) }?;
        Some(Callable::Generated(lease))
    }

    pub(super) fn retire_bound(&self, collection: Collection) -> Result<usize, GcError> {
        let shared = if collection == Collection::Full {
            self.shared.len()
        } else {
            0
        };
        self.untagged
            .bound(collection)
            .checked_add(shared)
            .ok_or(GcError::AllocationFailure)
    }

    // Prune only the marked generation, before any slot can be recycled.
    pub(super) unsafe fn prune(&mut self, collection: Collection, retired: &mut Retirement) {
        unsafe {
            self.untagged
                .prune(collection, |target| retired.leases.push(target.lease))
        };
        if collection == Collection::Minor {
            return;
        }
        // Repair both indices. A row moved down was already visited.
        for row in (0..self.shared.len()).rev() {
            if mem::take(&mut self.shared[row].marked) {
                continue;
            }
            let binding = self.shared.swap_remove(row);
            self.index[usize::from(binding.tag)] = JitClosureRow::default();
            if let Some(moved) = self.shared.get(row) {
                self.index[usize::from(moved.tag)].row = (row + 1) as u16;
            }
            retired.leases.push(binding.target.lease);
        }
    }

    pub(super) fn shutdown(&mut self, drops: &mut Releases) {
        for (_, target) in self.untagged.entries.drain() {
            drops.release(target.lease);
        }
        for binding in self.shared.drain(..) {
            drops.release(binding.target.lease);
        }
    }
}
