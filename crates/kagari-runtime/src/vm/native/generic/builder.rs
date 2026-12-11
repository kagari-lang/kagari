//! Checked VM entrypoints for the bundled persistent StringBuilder.

use kagari_types::{scalar::BuiltinType, ty::Ty};

use crate::{
    heap::{
        GcError, GcSlot,
        storage::native::lanes::{
            LaneError, LaneKind, LaneLayout, LaneValue,
            bytes::{ByteLane, ByteSource, u8_string_bytes},
        },
    },
    native::{
        binding::{NativeFault, storage::NativeStorageFault},
        payload::NativeData,
    },
    vm::{Fault, check_execution_cancel},
};

use super::{
    GenericCtx, GenericValue, PendingRoot, ValueData, check_payload, lane_fault, poll_allocation,
    type_mismatch,
};

impl<'scope> GenericCtx<'scope, '_> {
    pub(crate) fn builder_with_capacity<T: NativeData>(
        &mut self,
        data: T,
        capacity: u64,
    ) -> Result<GenericValue<'scope>, NativeFault> {
        let capacity = usize::try_from(capacity).map_err(|_| Fault::StringTooLong)?;
        u8_string_bytes(capacity).map_err(|_| Fault::StringTooLong)?;
        let owner = self.alloc(data)?;
        if capacity != 0 {
            let lane = self.lane(&owner, 0)?;
            self.resize::<T>(&owner, &[(lane, capacity)])?;
        }
        Ok(owner)
    }

    pub(crate) fn builder_append_string<T: NativeData>(
        &mut self,
        owner: &GenericValue<'_>,
        value: &GenericValue<'_>,
    ) -> Result<(), NativeFault> {
        let len = self.with_string(value, str::len)?;
        let LaneValue::Ref(index) = self.carrier(value)? else {
            return Err(type_mismatch());
        };
        self.builder_append::<T>(
            owner,
            len,
            ByteSource::String(self.execution.heap.scoped_slot(index)),
        )
    }

    pub(crate) fn builder_append_char<T: NativeData>(
        &mut self,
        owner: &GenericValue<'_>,
        ch: char,
    ) -> Result<(), NativeFault> {
        let mut encoded = [0; 4];
        let text = ch.encode_utf8(&mut encoded);
        self.builder_append::<T>(owner, text.len(), ByteSource::Text(text))
    }

    fn builder_append<T: NativeData>(
        &mut self,
        owner: &GenericValue<'_>,
        len: usize,
        source: ByteSource<'_>,
    ) -> Result<(), NativeFault> {
        let (owner, tag) = self.builder_owner::<T>(owner)?;
        let location = ByteLane {
            owner,
            tag,
            guard: self.scope.guard(owner),
        };
        // SAFETY: the checked owner remains rooted. The estimate borrows no bytes.
        let next = unsafe { self.execution.heap.u8_append_bytes::<T>(&location, len) }
            .map_err(builder_fault)?;
        // This exact backing estimate never uses the unlimited-quota sentinel:
        // zero means the append reuses capacity and must not collect.
        if next != 0 {
            poll_allocation(self.execution, next)?;
        }
        let cancel = self.execution.cancel;
        // SAFETY: the owner and managed source remain rooted across the poll;
        // GcSlots are stable and no text or lane loan survived it.
        unsafe {
            self.execution.heap.append_u8::<T>(&location, source, || {
                check_execution_cancel(cancel).map_err(|_| LaneError::Cancelled)
            })
        }
        .map_err(builder_fault)
    }

    pub(crate) fn builder_snapshot<T: NativeData>(
        &mut self,
        owner: &GenericValue<'_>,
    ) -> Result<GenericValue<'scope>, NativeFault> {
        let token = self
            .prepared
            .result
            .single()
            .filter(|result| result.ty == Ty::builtin(BuiltinType::String))
            .ok_or_else(type_mismatch)?
            .token;
        let lane = self.lane(owner, 0)?;
        let len = self.len::<T>(owner, lane)?;
        let (owner, tag) = self.builder_owner::<T>(owner)?;
        let location = ByteLane {
            owner,
            tag,
            guard: self.scope.guard(owner),
        };
        let mut root = PendingRoot::new(self.execution, true)?;
        let bytes = u8_string_bytes(len).map_err(|_| Fault::StringTooLong)?;
        poll_allocation(root.execution, bytes)?;
        let cancel = root.execution.cancel;
        // SAFETY: the owner remains rooted through admission, and the returned
        // String is transferred to the reserved root without another poll.
        let slot = unsafe {
            root.execution.heap.snapshot_u8::<T>(&location, || {
                check_execution_cancel(cancel).map_err(|_| LaneError::Cancelled)
            })
        }
        .map_err(builder_fault)?;
        root.set(slot);
        let index = root.keep();
        drop(root);
        Ok(self.mint(ValueData {
            token,
            carrier: LaneValue::Ref(index),
            storage: None,
        }))
    }

    fn builder_owner<T: NativeData>(
        &self,
        owner: &GenericValue<'_>,
    ) -> Result<(GcSlot, u16), NativeFault> {
        let LaneValue::Ref(index) = self.carrier(owner)? else {
            return Err(NativeStorageFault::Mismatch.into());
        };
        let storage = owner
            .data
            .storage
            .as_deref()
            .ok_or(NativeStorageFault::Mismatch)?;
        check_payload::<T>(storage)?;
        if storage.layouts.as_ref() != [LaneLayout::Prefix(LaneKind::U8)] {
            return Err(NativeStorageFault::Mismatch.into());
        }
        Ok((self.execution.heap.scoped_slot(index), storage.tag))
    }
}

fn builder_fault(error: LaneError) -> NativeFault {
    match error {
        LaneError::Heap(GcError::LayoutOverflow) => Fault::StringTooLong.into(),
        error => lane_fault(error),
    }
}
