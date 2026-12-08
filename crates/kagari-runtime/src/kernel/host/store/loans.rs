//! Batch reservations for a nonreentrant Host Native call.

use std::{any::Any, collections::TryReserveError};

use kagari_types::ty::Ty;

use crate::kernel::host::{HostAccess, HostBorrow, HostFault, HostHandle};

use super::{StoredPayload, checked_scope};

/// Owns exclusive access to the store until all its reservations are released.
/// Keep slot keys, not references into the slab, so payloads can be safely
/// reborrowed through one closure at a time without changing the slot layout.
pub(in crate::kernel) struct HostLoans<'view, 'scope> {
    access: &'view mut HostAccess<'scope>,
    active: Vec<(HostHandle, HostBorrow)>,
}

impl<'view, 'scope> HostLoans<'view, 'scope> {
    pub(in crate::kernel) fn new(
        access: &'view mut HostAccess<'scope>,
        count: usize,
    ) -> Result<Self, TryReserveError> {
        let mut active = Vec::new();
        active.try_reserve_exact(count)?;
        Ok(Self { access, active })
    }

    pub(in crate::kernel) fn admit(
        &mut self,
        handle: HostHandle,
        expected: &Ty,
        kind: Option<HostBorrow>,
    ) -> Result<(), HostFault> {
        self.access.validate_ingress(handle, expected)?;
        if let Some(kind) = kind {
            // Recording a successful reservation must be infallible.
            assert!(self.active.len() < self.active.capacity());
            let state = &self.access.store.entry(handle)?.borrow;
            state.set(state.get().acquire(handle, kind)?);
            self.active.push((handle, kind));
        }
        Ok(())
    }

    pub(in crate::kernel) fn read<T: Any + Send, R>(
        &self,
        handle: HostHandle,
        run: impl for<'payload> FnOnce(&'payload T) -> R,
    ) -> Result<R, HostFault> {
        self.require(handle, HostBorrow::Shared)?;
        let entry = self.access.store.entry(handle)?;
        let value = match &entry.payload {
            StoredPayload::Durable(value) => &**value,
            StoredPayload::Scoped => &*checked_scope(self.access.scoped.as_ref(), handle)?.value,
        };
        Ok(run(value
            .downcast_ref::<T>()
            .ok_or(HostFault::WrongRustType)?))
    }

    pub(in crate::kernel) fn write<T: Any + Send, R>(
        &mut self,
        handle: HostHandle,
        run: impl for<'payload> FnOnce(&'payload mut T) -> R,
    ) -> Result<R, HostFault> {
        self.require(handle, HostBorrow::Unique)?;
        let entry = self.access.store.entry_mut(handle)?;
        let value = match &mut entry.payload {
            StoredPayload::Durable(value) => &mut **value,
            StoredPayload::Scoped => {
                &mut *self
                    .access
                    .scoped
                    .as_mut()
                    .filter(|scope| scope.matches(handle))
                    .ok_or(HostFault::StaleHandle)?
                    .value
            }
        };
        Ok(run(value
            .downcast_mut::<T>()
            .ok_or(HostFault::WrongRustType)?))
    }

    pub(in crate::kernel) fn check_retention(&self, handle: HostHandle) -> Result<(), HostFault> {
        self.access.check_retention(handle)
    }

    pub(in crate::kernel) fn validate_transfer(
        &self,
        handle: HostHandle,
        expected: &Ty,
    ) -> Result<(), HostFault> {
        self.access.validate_transfer(handle, expected)
    }

    fn require(&self, handle: HostHandle, kind: HostBorrow) -> Result<(), HostFault> {
        if !self.active.contains(&(handle, kind)) {
            return Err(HostFault::BorrowConflict);
        }
        Ok(())
    }
}

impl Drop for HostLoans<'_, '_> {
    fn drop(&mut self) {
        for &(handle, kind) in self.active.iter().rev() {
            let entry = self
                .access
                .store
                .entry(handle)
                .expect("reserved Host capability stays live");
            entry.borrow.set(entry.borrow.get().release(kind));
        }
    }
}
