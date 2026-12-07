use std::{
    collections::{HashMap, hash_map::Entry},
    ops::Range,
    sync::Arc,
};

use kagari_exec::exec_types::ConcreteFunctionIdentity;

use super::{GcError, GcSlot};

/// Diagnostic snapshot only: no heap roots, instructions, or execution image.
#[derive(Debug)]
pub(in crate::kernel) struct ErrorTrace {
    pub(in crate::kernel) frames: Box<[ErrorFrame]>,
    pub(in crate::kernel) omitted_frames: usize,
}

#[derive(Debug)]
pub(in crate::kernel) struct ErrorFrame {
    pub(in crate::kernel) image_id: u64,
    pub(in crate::kernel) epoch: u64,
    pub(in crate::kernel) function: Arc<ConcreteFunctionIdentity>,
    pub(in crate::kernel) pc: usize,
    pub(in crate::kernel) tail_calls_elided: bool,
    pub(in crate::kernel) source: Option<ErrorSource>,
}

#[derive(Debug, Clone)]
pub(in crate::kernel) struct ErrorSource {
    pub(in crate::kernel) uri: Box<str>,
    pub(in crate::kernel) fingerprint: u64,
    pub(in crate::kernel) span: Range<u32>,
}

/// Keys are original, nonmoving slots, never registered roots. The owning heap
/// exclusively controls insertion and prunes the table before every sweep.
#[derive(Default)]
pub(super) struct ErrorOrigins(HashMap<GcSlot, Arc<ErrorTrace>>);

impl ErrorOrigins {
    pub(super) fn reserve(&mut self) -> Result<(), GcError> {
        self.0
            .try_reserve(1)
            .map_err(|_| GcError::AllocationFailure)
    }

    /// Call only with capacity reserved and the new object still live.
    pub(super) fn insert_new(&mut self, slot: GcSlot, trace: Arc<ErrorTrace>) {
        let previous = self.0.insert(slot, trace);
        debug_assert!(
            previous.is_none(),
            "sweep must remove the prior occupant's trace"
        );
    }

    pub(super) fn trace(&self, slot: GcSlot) -> Option<&Arc<ErrorTrace>> {
        self.0.get(&slot)
    }

    pub(super) fn transfer(
        &mut self,
        original: GcSlot,
        replacement: GcSlot,
    ) -> Result<(), GcError> {
        let Some(trace) = self.0.get(&original).cloned() else {
            self.0.remove(&replacement);
            return Ok(());
        };
        match self.0.entry(replacement) {
            Entry::Occupied(mut entry) => {
                entry.insert(trace);
            }
            Entry::Vacant(_) => {
                self.reserve()?;
                self.0.insert(replacement, trace);
            }
        }
        Ok(())
    }

    /// Call after a complete mark and before reclaiming any object in this heap.
    pub(super) unsafe fn prune_marked(&mut self) {
        // SAFETY: only live same-heap objects are registered. No earlier
        // collection could have recycled a key without pruning it here.
        self.0
            .retain(|&slot, _| unsafe { slot.0.expect("error origin object").is_marked() });
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.0.len()
    }
}
