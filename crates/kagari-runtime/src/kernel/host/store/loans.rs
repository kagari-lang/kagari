//! Logical payload reservations for a Host Native call.

use std::{any::Any, collections::TryReserveError};

use kagari_types::ty::Ty;

use crate::kernel::host::{HostAccess, HostBorrow, HostFault, HostHandle};

use super::{StoredPayload, checked_scope};

/// One call's reservation keys, independent of any Rust loan of the store.
/// The owning Host context releases the reservations on drop.
pub(in crate::kernel) struct HostLoans {
    active: Vec<(HostHandle, HostBorrow)>,
}

impl HostLoans {
    pub(in crate::kernel) fn new(count: usize) -> Result<Self, TryReserveError> {
        let mut active = Vec::new();
        active.try_reserve_exact(count)?;
        Ok(Self { active })
    }

    pub(in crate::kernel) fn admit(
        &mut self,
        access: &HostAccess<'_>,
        handle: HostHandle,
        expected: &Ty,
        kind: Option<HostBorrow>,
    ) -> Result<(), HostFault> {
        access.validate_ingress(handle, expected)?;
        if let Some(kind) = kind {
            // Recording a successful reservation must be infallible.
            assert!(self.active.len() < self.active.capacity());
            let state = &access.store.entry(handle)?.borrow;
            state.set(state.get().acquire(handle, kind)?);
            self.active.push((handle, kind));
        }
        Ok(())
    }

    pub(in crate::kernel) fn read<T: Any + Send, R>(
        &self,
        access: &HostAccess<'_>,
        handle: HostHandle,
        run: impl for<'payload> FnOnce(&'payload T) -> R,
    ) -> Result<R, HostFault> {
        self.require(handle, HostBorrow::Shared)?;
        let entry = access.store.entry(handle)?;
        let value = match &entry.payload {
            StoredPayload::Durable(value) => &**value,
            StoredPayload::Scoped => &*checked_scope(access.scoped.as_ref(), handle)?.value,
        };
        Ok(run(value
            .downcast_ref::<T>()
            .ok_or(HostFault::WrongRustType)?))
    }

    pub(in crate::kernel) fn write<T: Any + Send, R>(
        &self,
        access: &mut HostAccess<'_>,
        handle: HostHandle,
        run: impl for<'payload> FnOnce(&'payload mut T) -> R,
    ) -> Result<R, HostFault> {
        self.require(handle, HostBorrow::Unique)?;
        let entry = access.store.entry_mut(handle)?;
        let value = match &mut entry.payload {
            StoredPayload::Durable(value) => &mut **value,
            StoredPayload::Scoped => {
                &mut *access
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

    pub(in crate::kernel) fn release(&mut self, access: &HostAccess<'_>) {
        for (handle, kind) in self.active.drain(..).rev() {
            let entry = access
                .store
                .entry(handle)
                .expect("reserved Host capability stays live");
            entry.borrow.set(entry.borrow.get().release(kind));
        }
    }

    fn require(&self, handle: HostHandle, kind: HostBorrow) -> Result<(), HostFault> {
        if !self.active.contains(&(handle, kind)) {
            return Err(HostFault::BorrowConflict);
        }
        Ok(())
    }
}
