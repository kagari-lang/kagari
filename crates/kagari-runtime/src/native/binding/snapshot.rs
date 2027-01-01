//! Sealed field readers for immutable native snapshots.
use std::sync::Arc;

use crate::{
    heap::{GcError, GcHeap, GcSlot},
    native::shared::{Shared, SharedField, SharedType, Snapshot},
    vm::Fault,
};

use super::NativeFault;

type ScalarReader = dyn Fn(&GcHeap, GcSlot, u16) -> Result<u64, GcError> + Send + Sync;

/// Only a typed snapshot field can create this edge-free receiver operation.
/// The payload tag belongs to the linked installation, never the selector.
#[derive(Clone)]
pub(crate) struct SnapshotScalar(Arc<ScalarReader>);

impl SnapshotScalar {
    pub(super) fn field<P: SharedType, T: Snapshot>(
        field: SharedField<P, T>,
        encode: fn(&T) -> u64,
    ) -> Self {
        Self(Arc::new(move |heap, slot, tag| {
            // SAFETY: read requires a live receiver slot. The tag and Rust
            // identity are checked before borrowing the snapshot.
            let owner = unsafe { heap.borrow_native_slot::<Shared<P>>(slot, tag) }?;
            Ok(encode(field.select(owner)))
        }))
    }

    /// # Safety
    /// The receiver must be live in this heap for the entire read.
    pub(crate) unsafe fn read(
        &self,
        heap: &GcHeap,
        slot: GcSlot,
        tags: &[Option<u16>],
    ) -> Result<u64, NativeFault> {
        let [Some(tag)] = tags else {
            return Err(Fault::InvalidEntry.into());
        };
        Ok((self.0)(heap, slot, *tag)?)
    }
}
