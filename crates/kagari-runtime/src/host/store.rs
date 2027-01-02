pub(crate) mod batch;
pub(crate) mod loans;

use std::{
    any::Any,
    cell::Cell,
    marker::PhantomData,
    mem,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::Arc,
};

use crate::task::discard_panic;

use kagari_base::cancellation::CancellationToken;
use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;
use kagari_types::ty::Ty;

use super::{
    BoundHostField, FieldValue, HostAccess, HostBindings, HostBorrow, HostFault, HostHandle,
    HostKind, HostRefValue, HostSchema, HostStore, Payload, ScopedHost, binding::new_authority,
};

pub(super) struct Slot {
    generation: u32,
    state: SlotState,
}

pub(super) struct ScopedPayload<'scope> {
    handle: HostHandle,
    value: &'scope mut Payload,
}

enum SlotState {
    Vacant(Option<u32>),
    Live(Entry),
    Retired,
}

struct Entry {
    schema: Arc<HostSchema>,
    borrow: Cell<BorrowState>,
    payload: StoredPayload,
}

enum StoredPayload {
    Durable(Box<Payload>),
    Scoped,
}

#[derive(Clone, Copy)]
enum BorrowState {
    Free,
    Shared(u32),
    Unique,
}

struct Reservation<'a> {
    state: &'a Cell<BorrowState>,
    kind: HostBorrow,
}

/// The actor and exact receiver schema were checked after argument conversion.
/// Only the selected accessor can reserve and lend its payload.
pub(crate) struct MethodReceiver<'a, 'scope> {
    handle: HostHandle,
    entry: &'a mut Entry,
    scoped: Option<&'a mut ScopedPayload<'scope>>,
}

struct ScopeSlot<'a> {
    store: &'a mut HostStore,
    slot: u32,
}

impl HostHandle {
    #[cfg(test)]
    pub(crate) fn kind(self) -> HostKind {
        self.kind
    }

    pub(crate) fn is_readonly(self) -> bool {
        self.readonly
    }

    /// Restrict this capability without freezing the object or its other aliases.
    pub(crate) fn readonly(self) -> Self {
        Self {
            readonly: true,
            ..self
        }
    }
}

impl HostStore {
    pub(crate) fn new(bindings: &HostBindings) -> Self {
        Self {
            registry: bindings.registry,
            actor: new_authority(),
            slots: Vec::new(),
            free: None,
        }
    }

    pub(crate) fn access(&mut self) -> HostAccess<'_> {
        HostAccess {
            store: self,
            scoped: None,
        }
    }

    /// Move actor-owned Rust state outside the GC heap. A Host proxy does not
    /// pin the registration; the actor can revoke it independently of the proxy.
    pub(crate) fn insert_host<T: Any + Send>(
        &mut self,
        schema: &Arc<HostSchema>,
        value: T,
    ) -> Result<HostHandle, HostFault> {
        schema.check_registration::<T>(self.registry)?;
        self.insert(schema, StoredPayload::Durable(Box::new(value)))
    }

    /// Lend a Rust value for a single, non-swappable execution scope. Both
    /// capabilities are branded with the invocation lifetime; `R` is outside it.
    /// Only the private guard owns slot cleanup, even if the callback forgets
    /// its view. The slab never contains a pointer to `value`.
    pub(crate) fn scope_host<T: Any + Send, R>(
        &mut self,
        schema: &Arc<HostSchema>,
        value: &mut T,
        run: impl for<'scope> FnOnce(HostAccess<'scope>, ScopedHost<'scope>) -> R,
    ) -> Result<R, HostFault> {
        schema.check_registration::<T>(self.registry)?;
        let handle = self.insert(schema, StoredPayload::Scoped)?;
        let guard = ScopeSlot {
            store: self,
            slot: handle.slot,
        };
        let access = HostAccess {
            store: &mut *guard.store,
            scoped: Some(ScopedPayload { handle, value }),
        };
        Ok(run(
            access,
            ScopedHost {
                handle,
                brand: PhantomData,
            },
        ))
    }

    fn insert(
        &mut self,
        schema: &Arc<HostSchema>,
        payload: StoredPayload,
    ) -> Result<HostHandle, HostFault> {
        let kind = payload.kind();
        let state = SlotState::Live(Entry {
            schema: Arc::clone(schema),
            borrow: Cell::new(BorrowState::Free),
            payload,
        });
        let (slot, generation) = if let Some(index) = self.free {
            let slot = &mut self.slots[index as usize];
            let SlotState::Vacant(next) = slot.state else {
                unreachable!("Host free list")
            };
            self.free = next;
            slot.state = state;
            (index, slot.generation)
        } else {
            let index = u32::try_from(self.slots.len()).map_err(|_| HostFault::SlotCapacity)?;
            self.slots
                .try_reserve(1)
                .map_err(|_| HostFault::SlotCapacity)?;
            self.slots.push(Slot {
                generation: 1,
                state,
            });
            (index, 1)
        };
        Ok(HostHandle {
            registry: self.registry,
            actor: self.actor,
            slot,
            generation,
            kind,
            readonly: false,
        })
    }

    fn check_authority(&self, handle: HostHandle) -> Result<(), HostFault> {
        if self.registry != handle.registry {
            return Err(HostFault::RegistryMismatch);
        }
        if self.actor != handle.actor {
            return Err(HostFault::ActorMismatch);
        }
        Ok(())
    }

    fn entry(&self, handle: HostHandle) -> Result<&Entry, HostFault> {
        self.check_authority(handle)?;
        self.slots
            .get(handle.slot as usize)
            .ok_or(HostFault::StaleHandle)?
            .entry(handle)
    }

    fn entry_mut(&mut self, handle: HostHandle) -> Result<&mut Entry, HostFault> {
        self.check_authority(handle)?;
        self.slots
            .get_mut(handle.slot as usize)
            .ok_or(HostFault::StaleHandle)?
            .entry_mut(handle)
    }

    /// Registration fixes the schema for this generation. Unlike a script
    /// argument, a registered handle can never refer to a scoped loan.
    pub(crate) fn registered_receiver(
        &mut self,
        handle: HostHandle,
    ) -> Result<MethodReceiver<'_, '_>, HostFault> {
        let entry = self.entry_mut(handle)?;
        if handle.kind == HostKind::Scoped {
            return Err(HostFault::StaleHandle);
        }
        Ok(MethodReceiver {
            handle,
            entry,
            scoped: None,
        })
    }

    fn revoke(&mut self, index: u32) {
        let slot = &mut self.slots[index as usize];
        let next = if let Some(generation) = slot.generation.checked_add(1) {
            slot.generation = generation;
            let next = SlotState::Vacant(self.free);
            self.free = Some(index);
            next
        } else {
            SlotState::Retired
        };
        // Invalidate the identity before dropping a potentially unwinding payload.
        drop(mem::replace(&mut slot.state, next));
    }
}

impl Drop for HostStore {
    fn drop(&mut self) {
        // A panicking destructor must not strand later registrations or
        // cause a double panic during actor teardown.
        for slot in self.slots.drain(..) {
            if let Err(panic) = catch_unwind(AssertUnwindSafe(|| drop(slot))) {
                discard_panic(panic);
            }
        }
    }
}

impl<'scope> HostAccess<'scope> {
    /// A new store has no reachable proxies. Slots are never removed, even
    /// after revocation, and only outer actor ingress can issue a first
    /// handle. Native calls and reentry can only use previously issued ones.
    pub(crate) fn has_issued_handles(&self) -> bool {
        !self.store.slots.is_empty()
    }

    /// Check the actor-local, live capability against the exact declared Host Ty.
    /// This does not require write permission: readonly aliases are valid inputs.
    pub(crate) fn validate_ingress(
        &self,
        handle: HostHandle,
        expected: &Ty,
    ) -> Result<(), HostFault> {
        self.checked_entry(handle, expected).map(|_| ())
    }

    fn checked_entry(&self, handle: HostHandle, expected: &Ty) -> Result<&Entry, HostFault> {
        let entry = self.store.entry(handle)?;
        if &entry.schema.ty != expected {
            return Err(HostFault::SchemaMismatch);
        }
        if handle.kind == HostKind::Scoped {
            checked_scope(self.scoped.as_ref(), handle)?;
        }
        Ok(entry)
    }

    /// Check the same shared reservation as a getter, without invoking Rust code.
    #[cfg(feature = "debugger")]
    pub(crate) fn inspect_access(
        &self,
        handle: HostHandle,
        expected: &Ty,
    ) -> Result<(), HostFault> {
        let entry = self.checked_entry(handle, expected)?;
        Reservation::acquire(&entry.borrow, handle, HostBorrow::Shared)?;
        Ok(())
    }

    pub(crate) fn method_receiver(
        &mut self,
        handle: HostHandle,
        expected: &Ty,
    ) -> Result<MethodReceiver<'_, 'scope>, HostFault> {
        let entry = self.store.entry_mut(handle)?;
        if &entry.schema.ty != expected {
            return Err(HostFault::SchemaMismatch);
        }
        Ok(MethodReceiver {
            handle,
            entry,
            scoped: self.scoped.as_mut(),
        })
    }

    /// Transfer requires both a live exact-schema capability and permission to
    /// retain it. Retention alone allows revoked durable handles.
    pub(crate) fn validate_transfer(
        &self,
        handle: HostHandle,
        expected: &Ty,
    ) -> Result<(), HostFault> {
        let entry = self.checked_entry(handle, expected)?;
        if handle.kind == HostKind::Scoped {
            return Err(HostFault::ScopedRetention);
        }
        if entry.is_borrowed() {
            return Err(HostFault::BorrowConflict);
        }
        Ok(())
    }

    pub(crate) fn admit_scoped(
        &self,
        scoped: &ScopedHost<'_>,
        expected: &Ty,
    ) -> Result<HostHandle, HostFault> {
        self.validate_ingress(scoped.handle, expected)?;
        Ok(scoped.handle)
    }

    /// Unlike access, computation retention does not require a durable handle
    /// to still be registered. Revocation cannot turn it into a new capability.
    pub(crate) fn check_retention(&self, handle: HostHandle) -> Result<(), HostFault> {
        self.store.check_authority(handle)?;
        if handle.kind == HostKind::Scoped {
            return Err(HostFault::ScopedRetention);
        }
        if self.store.entry(handle).is_ok_and(Entry::is_borrowed) {
            return Err(HostFault::BorrowConflict);
        }
        Ok(())
    }

    /// Reserve access for the duration of a kernel operation. Even a panic or
    /// callback error releases it, and the callback cannot mutate the store.
    #[cfg(test)]
    pub(crate) fn with_reservation<R>(
        &self,
        handle: HostHandle,
        kind: HostBorrow,
        run: impl FnOnce(&Self) -> Result<R, HostFault>,
    ) -> Result<R, HostFault> {
        let entry = self.store.entry(handle)?;
        if handle.kind == HostKind::Scoped {
            checked_scope(self.scoped.as_ref(), handle)?;
        }
        let _loan = Reservation::acquire(&entry.borrow, handle, kind)?;
        run(self)
    }

    pub(crate) fn remove_host(&mut self, handle: HostHandle) -> Result<(), HostFault> {
        let entry = self.store.entry(handle)?;
        if handle.is_readonly() {
            return Err(HostFault::Readonly);
        }
        if handle.kind == HostKind::Scoped || entry.is_borrowed() {
            return Err(HostFault::BorrowConflict);
        }
        self.store.revoke(handle.slot);
        Ok(())
    }

    /// Execute a linked scalar get. The Rust return type fixes the exact Ty and
    /// the adapter emits canonical bits for that type.
    pub(crate) fn get_scalar(
        &self,
        handle: HostHandle,
        field: &BoundHostField,
    ) -> Result<u64, HostFault> {
        match self.get_field(handle, field)? {
            FieldValue::Scalar(bits) => Ok(bits),
            FieldValue::Ref(_) => Err(HostFault::FieldBindingMismatch),
        }
    }

    pub(crate) fn get_ref(
        &self,
        handle: HostHandle,
        field: &BoundHostField,
    ) -> Result<HostRefValue, HostFault> {
        let FieldValue::Ref(value) = self.get_field(handle, field)? else {
            return Err(HostFault::FieldBindingMismatch);
        };
        // The getter loan is over before the result crosses the boundary. A
        // field can refer to its own receiver, but cannot export a scoped loan.
        self.validate_ref(&value, field)?;
        Ok(value)
    }

    fn get_field(
        &self,
        handle: HostHandle,
        field: &BoundHostField,
    ) -> Result<FieldValue, HostFault> {
        let entry = self.store.entry(handle)?;
        entry.check_binding(field)?;
        entry.with_shared(handle, self.scoped.as_ref(), |value| (field.get)(value))
    }

    pub(crate) fn set_scalar(
        &mut self,
        handle: HostHandle,
        field: &BoundHostField,
        bits: u64,
        cancel: &CancellationToken,
    ) -> Result<(), HostFault> {
        self.set_field(handle, field, FieldValue::Scalar(bits), cancel)
    }

    pub(crate) fn set_ref(
        &mut self,
        handle: HostHandle,
        field: &BoundHostField,
        value: HostRefValue,
        cancel: &CancellationToken,
    ) -> Result<(), HostFault> {
        self.set_field(handle, field, FieldValue::Ref(value), cancel)
    }

    fn validate_ref(&self, value: &HostRefValue, field: &BoundHostField) -> Result<(), HostFault> {
        if let HostRefValue::Handle(handle) = *value {
            self.validate_transfer(handle, field.ty())?;
        }
        Ok(())
    }

    /// Reject conflicts before invoking user code. Preparation borrows shared
    /// state only; dropping the action on cancellation releases its resources.
    fn set_field(
        &mut self,
        handle: HostHandle,
        field: &BoundHostField,
        next: FieldValue,
        cancel: &CancellationToken,
    ) -> Result<(), HostFault> {
        if EXECUTION_CANCELLATION {
            cancel.check().map_err(|_| HostFault::Cancelled)?;
        }
        if let FieldValue::Ref(value) = &next {
            self.validate_ref(value, field)?;
        }
        let entry = self.store.entry(handle)?;
        entry.check_binding(field)?;
        let prepare = field.prepare.as_ref().ok_or(HostFault::Readonly)?;
        entry.borrow.get().acquire(handle, HostBorrow::Unique)?;
        let commit =
            entry.with_shared(handle, self.scoped.as_ref(), |value| prepare(value, next))?;
        if EXECUTION_CANCELLATION {
            cancel.check().map_err(|_| HostFault::Cancelled)?;
        }
        let entry = self.store.entry_mut(handle)?;
        entry.check_binding(field)?;
        entry.with_unique(handle, self.scoped.as_mut(), |value| {
            commit(value);
            Ok(())
        })
    }
}

impl MethodReceiver<'_, '_> {
    pub(crate) fn ty(&self) -> &Ty {
        self.entry.schema.ty()
    }

    pub(crate) fn read<T: Any + Send, R>(
        self,
        run: impl for<'payload> FnOnce(&'payload T) -> R,
    ) -> Result<R, HostFault> {
        self.entry
            .with_shared(self.handle, self.scoped.as_deref(), |value| {
                Ok(run(value
                    .downcast_ref::<T>()
                    .ok_or(HostFault::WrongRustType)?))
            })
    }

    pub(crate) fn write<T: Any + Send, R>(
        self,
        run: impl for<'payload> FnOnce(&'payload mut T) -> R,
    ) -> Result<R, HostFault> {
        self.entry.with_unique(self.handle, self.scoped, |value| {
            Ok(run(value
                .downcast_mut::<T>()
                .ok_or(HostFault::WrongRustType)?))
        })
    }
}

impl Entry {
    fn with_shared<R>(
        &self,
        handle: HostHandle,
        scoped: Option<&ScopedPayload<'_>>,
        run: impl FnOnce(&Payload) -> Result<R, HostFault>,
    ) -> Result<R, HostFault> {
        let _loan = Reservation::acquire(&self.borrow, handle, HostBorrow::Shared)?;
        let value = match &self.payload {
            StoredPayload::Durable(value) => &**value,
            StoredPayload::Scoped => &*checked_scope(scoped, handle)?.value,
        };
        run(value)
    }

    fn with_unique<R>(
        &mut self,
        handle: HostHandle,
        scoped: Option<&mut ScopedPayload<'_>>,
        run: impl FnOnce(&mut Payload) -> Result<R, HostFault>,
    ) -> Result<R, HostFault> {
        let _loan = Reservation::acquire(&self.borrow, handle, HostBorrow::Unique)?;
        let value = match &mut self.payload {
            StoredPayload::Durable(value) => &mut **value,
            StoredPayload::Scoped => {
                let scope = scoped
                    .filter(|scope| scope.matches(handle))
                    .ok_or(HostFault::StaleHandle)?;
                &mut *scope.value
            }
        };
        run(value)
    }
}

fn checked_scope<'a, 'scope>(
    scope: Option<&'a ScopedPayload<'scope>>,
    handle: HostHandle,
) -> Result<&'a ScopedPayload<'scope>, HostFault> {
    scope
        .filter(|scope| scope.matches(handle))
        .ok_or(HostFault::StaleHandle)
}

impl ScopedPayload<'_> {
    fn matches(&self, handle: HostHandle) -> bool {
        handle == self.handle || handle == self.handle.readonly()
    }
}

impl Slot {
    fn entry(&self, handle: HostHandle) -> Result<&Entry, HostFault> {
        match &self.state {
            SlotState::Live(entry)
                if self.generation == handle.generation && entry.payload.kind() == handle.kind =>
            {
                Ok(entry)
            }
            _ => Err(HostFault::StaleHandle),
        }
    }

    fn entry_mut(&mut self, handle: HostHandle) -> Result<&mut Entry, HostFault> {
        self.entry(handle)?;
        let SlotState::Live(entry) = &mut self.state else {
            unreachable!("validated Host slot")
        };
        Ok(entry)
    }
}

impl Entry {
    fn check_binding(&self, field: &BoundHostField) -> Result<(), HostFault> {
        if self.schema.registry != field.schema.registry {
            return Err(HostFault::RegistryMismatch);
        }
        if !Arc::ptr_eq(&self.schema, &field.schema) {
            return Err(HostFault::SchemaMismatch);
        }
        Ok(())
    }

    fn is_borrowed(&self) -> bool {
        !matches!(self.borrow.get(), BorrowState::Free)
    }
}

impl StoredPayload {
    fn kind(&self) -> HostKind {
        match self {
            Self::Durable(_) => HostKind::Durable,
            Self::Scoped => HostKind::Scoped,
        }
    }
}

impl BorrowState {
    fn acquire(self, handle: HostHandle, kind: HostBorrow) -> Result<Self, HostFault> {
        Ok(match (self, kind) {
            (_, HostBorrow::Unique) if handle.is_readonly() => return Err(HostFault::Readonly),
            (Self::Free, HostBorrow::Unique) => Self::Unique,
            (Self::Free, HostBorrow::Shared) => Self::Shared(1),
            (Self::Shared(count), HostBorrow::Shared) => {
                Self::Shared(count.checked_add(1).ok_or(HostFault::BorrowConflict)?)
            }
            _ => return Err(HostFault::BorrowConflict),
        })
    }

    fn release(self, kind: HostBorrow) -> Self {
        match (self, kind) {
            (Self::Shared(1), HostBorrow::Shared) | (Self::Unique, HostBorrow::Unique) => {
                Self::Free
            }
            (Self::Shared(count), HostBorrow::Shared) => Self::Shared(count - 1),
            _ => unreachable!("unbalanced Host operation reservation"),
        }
    }
}

impl<'a> Reservation<'a> {
    fn acquire(
        state: &'a Cell<BorrowState>,
        handle: HostHandle,
        kind: HostBorrow,
    ) -> Result<Self, HostFault> {
        state.set(state.get().acquire(handle, kind)?);
        Ok(Self { state, kind })
    }
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        self.state.set(self.state.get().release(self.kind));
    }
}

impl Drop for ScopeSlot<'_> {
    fn drop(&mut self) {
        self.store.revoke(self.slot);
    }
}

#[cfg(test)]
mod tests {
    use kagari_types::scalar::BuiltinType;

    use crate::host::{HostBindings, HostFault, HostStore, tests::declaration};

    #[test]
    fn the_final_generation_retires_the_slot_without_wrapping() {
        let mut bindings = HostBindings::default();
        let (decl, _) = declaration("Counter", BuiltinType::I32, false);
        let schema = bindings.install_type::<i32>(decl).unwrap();
        let mut store = HostStore::new(&bindings);
        assert!(!store.access().has_issued_handles());
        let first = store.insert_host(&schema, 1).unwrap();
        store.access().remove_host(first).unwrap();
        assert!(store.access().has_issued_handles());
        store.slots[first.slot as usize].generation = u32::MAX;
        let last = store.insert_host(&schema, 2).unwrap();
        assert_eq!(first.slot, last.slot);
        assert_eq!(last.generation, u32::MAX);
        store.access().remove_host(last).unwrap();
        let new = store.insert_host(&schema, 3).unwrap();
        assert_ne!(new.slot, last.slot);
        let access = store.access();
        assert_eq!(
            access.validate_ingress(last, schema.ty()),
            Err(HostFault::StaleHandle)
        );
        assert_eq!(
            access.validate_ingress(first, schema.ty()),
            Err(HostFault::StaleHandle)
        );
        assert_eq!(access.validate_ingress(new, schema.ty()), Ok(()));
    }
}
