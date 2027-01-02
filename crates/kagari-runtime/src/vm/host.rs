//! Host proxy ingress, field execution, and managed retention checks.

use std::{any::Any, collections::HashSet, sync::Arc};

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::word::Opcode;
use kagari_exec::ids::FunctionRef;
use kagari_types::ty::{Ty, TyKind};

#[cfg(feature = "debugger")]
use crate::debugger::DebugController;
use crate::{
    code::Revision,
    heap::{GcError, GcHeap, GcSlot},
    host::{
        HostAccess, HostFault, HostHandle, HostRefKind, HostRefValue, HostSchema, HostType,
        store::MethodReceiver,
    },
};

#[cfg(test)]
use crate::code::NamedEntry;
#[cfg(test)]
use std::cell::RefCell;

#[cfg(test)]
thread_local! {
    pub(super) static RETENTION_VISITS: RefCell<Option<Vec<(GcSlot, bool)>>> = const { RefCell::new(None) };
}

use super::{
    Argument, CallFrame, Execution, ExecutionError, Fault, TypedRoot, Value, Vm,
    check_execution_cancel, poll_heap,
    scratch::{Loan, Scratch},
};

const STRING_COPY_BYTES: usize = 4096;

fn sdk_host_schema<T: HostType>(image: &Revision) -> Result<&Arc<HostSchema>, Fault> {
    image
        .host_bindings()
        .and_then(|bindings| bindings.sdk_schema::<T>())
        .ok_or_else(|| HostFault::MissingSchema.into())
}

/// A completed Future keeps its proxy alive, not its registration. Check
/// transfer on every read, including after the slot has been reused.
pub(super) fn validate_sdk_host_result<T: HostType>(
    image: &Revision,
    heap: &GcHeap,
    access: Option<&HostAccess<'_>>,
    root: &TypedRoot,
) -> Result<(), Fault> {
    validate_host_result(heap, access, root, sdk_host_schema::<T>(image)?.ty())
}

fn validate_host_result(
    heap: &GcHeap,
    access: Option<&HostAccess<'_>>,
    root: &TypedRoot,
    expected: &Ty,
) -> Result<(), Fault> {
    let slot = heap.root_slot(root.root())?;
    if root.ty() != expected {
        return Err(HostFault::SchemaMismatch.into());
    }
    // SAFETY: the checked actor-local root stays live throughout this non-collecting read.
    let handle = unsafe { heap.host_handle(slot) }.ok_or(HostFault::StaleHandle)?;
    access
        .ok_or(HostFault::MissingSchema)?
        .validate_transfer(handle, root.ty())?;
    if handle.is_readonly() {
        return Err(HostFault::Readonly.into());
    }
    Ok(())
}

impl Vm {
    pub(crate) fn sdk_host_schema<T: HostType>(&self) -> Result<&Arc<HostSchema>, Fault> {
        sdk_host_schema::<T>(&self.view.revision)
    }

    pub(crate) fn check_host_lineage(&self, lineage: u64) -> Result<(), Fault> {
        if self.view.revision.code.lineage_id() != lineage {
            return Err(Fault::StaleImage);
        }
        Ok(())
    }

    pub(crate) fn check_dynamic_host(&mut self, root: &TypedRoot, ty: &Ty) -> Result<(), Fault> {
        validate_host_result(
            &self.heap,
            self.host.as_mut().map(|host| host.access()).as_ref(),
            root,
            ty,
        )
    }

    pub(crate) fn registered_receiver(
        &mut self,
        handle: HostHandle,
    ) -> Result<MethodReceiver<'_, '_>, HostFault> {
        self.host
            .as_mut()
            .ok_or(HostFault::MissingSchema)?
            .registered_receiver(handle)
    }

    pub(crate) fn insert_host<T: Any + Send>(
        &mut self,
        schema: &Arc<HostSchema>,
        value: T,
    ) -> Result<HostHandle, Fault> {
        Ok(self
            .host
            .as_mut()
            .ok_or(HostFault::MissingSchema)?
            .insert_host(schema, value)?)
    }

    pub(crate) fn registered_host_root(&mut self, handle: HostHandle) -> Result<TypedRoot, Fault> {
        let receiver = self
            .host
            .as_mut()
            .ok_or(HostFault::MissingSchema)?
            .registered_receiver(handle)?;
        root_proxy(&mut self.heap, handle, receiver.ty())
    }

    #[cfg(test)]
    pub(crate) fn host_root(
        &mut self,
        handle: HostHandle,
        expected: &Ty,
    ) -> Result<TypedRoot, Fault> {
        let access = self.host.as_mut().ok_or(HostFault::MissingSchema)?.access();
        access.validate_ingress(handle, expected)?;
        root_proxy(&mut self.heap, handle, expected)
    }

    pub(crate) fn remove_host(&mut self, handle: HostHandle) -> Result<(), Fault> {
        self.host
            .as_mut()
            .ok_or(HostFault::MissingSchema)?
            .access()
            .remove_host(handle)?;
        Ok(())
    }

    /// Lend one external Rust payload to a synchronous entry without exposing
    /// the actor, store, or an unbranded scoped capability to the caller.
    #[cfg(test)]
    pub(crate) fn run_scoped_host<T: Any + Send>(
        &mut self,
        schema: &Arc<HostSchema>,
        value: &mut T,
        entry: &NamedEntry,
        arguments: &[Argument<'_>],
        cancel: &CancellationToken,
    ) -> Result<Value, ExecutionError> {
        let function = self.select_named(entry, cancel)?;
        self.run_selected_host(schema, value, function, arguments, cancel)
    }

    /// Install the temporary loan only after selection and argument conversion.
    pub(crate) fn run_selected_host<T: Any + Send>(
        &mut self,
        schema: &Arc<HostSchema>,
        value: &mut T,
        function: FunctionRef,
        arguments: &[Argument<'_>],
        cancel: &CancellationToken,
    ) -> Result<Value, ExecutionError> {
        let (index, body) = self
            .view
            .revision
            .code
            .direct_target(function)
            .ok_or(Fault::InvalidEntry)?;
        let [first, tail @ ..] = body.signature.params.as_slice() else {
            return Err(Fault::InvalidEntry.into());
        };
        if first != schema.ty() || tail.len() != arguments.len() {
            return Err(Fault::InvalidEntry.into());
        }
        let banks = body.frame_extent(false);
        let mut loan;
        let scratch = if let Some(scratch) = &mut self.dedicated {
            if !scratch.reusable() || !scratch.fits_entry(self.limits.max_stack_bytes, banks) {
                **scratch = Scratch::default();
            }
            scratch
        } else {
            loan = Loan::take(self.limits.max_stack_bytes, banks);
            loan.scratch()
        };
        let store = self
            .host
            .as_mut()
            .ok_or_else(|| Fault::from(HostFault::MissingSchema))?;
        store
            .scope_host(schema, value, |access, handle| {
                let proxy = root_proxy(
                    &mut self.heap,
                    access.admit_scoped(&handle, first).map_err(Fault::from)?,
                    first,
                )?;
                let mut args = Vec::new();
                args.try_reserve_exact(arguments.len() + 1)
                    .map_err(|_| Fault::AllocationFailure)?;
                args.push(Argument::Ref(&proxy));
                args.extend_from_slice(arguments);
                Execution {
                    actor_data: &mut self.actor_data,
                    conversion_limits: self.conversion_limits,
                    image: &self.view.revision,
                    scratch,
                    heap: &mut self.heap,
                    statics: &mut self.statics,
                    limits: self.limits,
                    cancel,
                    host: Some(access),
                    tasks: self.tasks.as_deref_mut(),
                    native: self.native.begin(&self.view),
                    #[cfg(feature = "debugger")]
                    debugger: DebugController::active(&mut self.debugger),
                    observation: self.observation.as_mut(),
                    #[cfg(test)]
                    before_instruction: None,
                }
                .run_prepared(index, body, &args)
            })
            .map_err(Fault::from)?
    }
}

fn root_proxy(heap: &mut GcHeap, handle: HostHandle, expected: &Ty) -> Result<TypedRoot, Fault> {
    let upcoming = heap.upcoming_host_handle_bytes();
    // SAFETY: this exclusive actor entry has no active banks. Arguments and
    // suspended tasks retain registered roots; the capability is Rust-owned.
    unsafe { poll_heap(heap, &[], upcoming) }?;
    let slot = heap.alloc_host_handle(handle)?;
    // SAFETY: the fresh proxy is live and no safepoint has occurred.
    let root = unsafe { heap.root(slot) }?;
    Ok(TypedRoot {
        ty: expected.clone(),
        root,
    })
}

fn snapshot_ref(
    heap: &GcHeap,
    slot: GcSlot,
    kind: HostRefKind,
    cancel: &CancellationToken,
) -> Result<HostRefValue, Fault> {
    // SAFETY: the verified input stays in its frame; this read cannot collect.
    unsafe {
        match kind {
            HostRefKind::Handle => Ok(HostRefValue::Handle(
                heap.host_handle(slot).ok_or(HostFault::StaleHandle)?,
            )),
            HostRefKind::String => {
                let source = heap.string(slot)?;
                let mut text = String::new();
                text.try_reserve_exact(source.len())
                    .map_err(|_| Fault::AllocationFailure)?;
                let mut offset = 0;
                while offset < source.len() {
                    check_execution_cancel(cancel)?;
                    let end = source.floor_char_boundary(offset.saturating_add(STRING_COPY_BYTES));
                    text.push_str(&source[offset..end]);
                    offset = end;
                }
                Ok(HostRefValue::String(text))
            }
        }
    }
}

fn write_fault(error: HostFault) -> Fault {
    match error {
        HostFault::Cancelled => Fault::Cancelled,
        error => error.into(),
    }
}

impl Execution<'_> {
    pub(super) fn alloc_host_proxy(&mut self, handle: HostHandle) -> Result<GcSlot, Fault> {
        let upcoming = self.heap.upcoming_host_handle_bytes();
        // SAFETY: all live managed inputs are in the active banks or registered
        // roots. The validated capability does not borrow the managed heap.
        unsafe { self.poll_heap(upcoming) }?;
        Ok(self.heap.alloc_host_handle(handle)?)
    }

    pub(super) fn host_field(
        &mut self,
        frame: CallFrame,
        op: Opcode,
        receiver: u32,
        value: u32,
        field: u32,
    ) -> Result<(), Fault> {
        self.check_cancel()?;
        let ref_base = frame.ref_base as usize;
        let slot = self.scratch.refs[ref_base + receiver as usize];
        // SAFETY: the exact, initialized receiver is rooted in its frame.
        let handle = unsafe { self.heap.host_handle(slot) }.ok_or(HostFault::StaleHandle)?;
        let field = frame
            .resolve(&self.image.code, &self.scratch.images)
            .function()
            .host_field(field);
        let access = self.host.as_mut().ok_or(HostFault::MissingSchema)?;
        match op {
            Opcode::HostGetFieldScalar => {
                let bits = access.get_scalar(handle, field)?;
                self.check_cancel()?;
                self.scratch.scalars[frame.scalar_base as usize + value as usize] = bits;
            }
            Opcode::HostSetFieldScalar => {
                let bits = self.scratch.scalars[frame.scalar_base as usize + value as usize];
                access
                    .set_scalar(handle, field, bits, self.cancel)
                    .map_err(write_fault)?;
            }
            Opcode::HostGetFieldRef => {
                let result = access.get_ref(handle, field)?;
                self.check_cancel()?;
                let slot = match result {
                    HostRefValue::String(text) => self.snapshot_string(&text)?,
                    HostRefValue::Handle(handle) => {
                        let slot = self.alloc_host_proxy(handle)?;
                        self.check_cancel()?;
                        slot
                    }
                };
                // No safepoint occurs between allocation and publication.
                self.scratch.refs[ref_base + value as usize] = slot;
            }
            Opcode::HostSetFieldRef => {
                let slot = self.scratch.refs[ref_base + value as usize];
                let kind = field.ref_kind().ok_or(HostFault::FieldBindingMismatch)?;
                let input = snapshot_ref(self.heap, slot, kind, self.cancel)?;
                access
                    .set_ref(handle, field, input, self.cancel)
                    .map_err(write_fault)?;
            }
            _ => unreachable!("linked Host access"),
        }
        Ok(())
    }

    pub(super) fn validate_host_entry(&self, slot: GcSlot, expected: &Ty) -> Result<(), Fault> {
        if matches!(expected.kind(), TyKind::Host(_)) {
            // SAFETY: checked entry has resolved a live same-actor root.
            let handle = unsafe { self.heap.host_handle(slot) }.ok_or(HostFault::StaleHandle)?;
            self.host
                .as_ref()
                .ok_or(HostFault::MissingSchema)?
                .validate_ingress(handle, expected)?;
        }
        Ok(())
    }

    /// Inspect the actual reachable values, not just their nominal type. Cells,
    /// closures and interface values can hide a Host capability. The caller owns
    /// all roots until this non-collecting check completes.
    pub(super) fn check_parkable(&self, roots: &[GcSlot], watch_only: bool) -> Result<bool, Fault> {
        let Some(access) = &self.host else {
            return Ok(true);
        };
        if self.no_host_handles() {
            // Preserve the first DFS checkpoint, including for a null input.
            if !roots.is_empty() {
                self.check_cancel()?;
            }
            return Ok(true);
        }
        let mut work = Vec::new();
        let mut seen = HashSet::new();
        work.try_reserve_exact(roots.len())
            .map_err(|_| Fault::AllocationFailure)?;
        work.extend_from_slice(roots);
        while let Some(slot) = work.pop() {
            self.check_cancel()?;
            if slot.is_null() || seen.contains(&slot) {
                continue;
            }
            seen.try_reserve(1).map_err(|_| Fault::AllocationFailure)?;
            seen.insert(slot);
            #[cfg(test)]
            RETENTION_VISITS.with_borrow_mut(|visits| {
                if let Some(visits) = visits {
                    visits.push((slot, watch_only));
                }
            });
            // SAFETY: these are rooted, same-heap objects or leased literals.
            // Neither this check nor Host capability inspection collects.
            if let Some(handle) = unsafe { self.heap.host_handle(slot) } {
                match access.check_retention(handle) {
                    Ok(()) => {}
                    Err(HostFault::ScopedRetention | HostFault::BorrowConflict) if watch_only => {
                        return Ok(false);
                    }
                    Err(error) => return Err(error.into()),
                }
            } else {
                // SAFETY: the same rooted graph stays live and pushing edges
                // to the worklist does not reenter or modify the heap.
                unsafe {
                    self.heap.visit_edges(slot, &mut |edges| {
                        work.try_reserve(edges.len())
                            .map_err(|_| GcError::AllocationFailure)?;
                        work.extend_from_slice(edges);
                        Ok(())
                    })
                }
                .map_err(|error| match error {
                    GcError::AllocationFailure => Fault::AllocationFailure,
                    error => error.into(),
                })?;
            }
        }
        Ok(true)
    }

    /// Issuance is an outer actor operation. Synchronous reentry cannot
    /// introduce the first handle, and revocation never clears this history.
    #[inline]
    pub(super) fn no_host_handles(&self) -> bool {
        self.host
            .as_ref()
            .is_none_or(|host| !host.has_issued_handles())
    }

    /// Tuples are transparent values for ordinary storage. Do not follow the
    /// retention edges of closures, interfaces, native objects, or other owners.
    pub(super) fn reject_host_storage(&self, slots: &[GcSlot]) -> Result<(), Fault> {
        if self.no_host_handles() {
            return Ok(());
        }
        self.heap.reject_host_edges(slots)
    }
}

impl GcHeap {
    pub(super) fn reject_host_edges(&self, slots: &[GcSlot]) -> Result<(), Fault> {
        let mut pending = Vec::new();
        let mut seen = HashSet::new();
        for &slot in slots {
            self.check_storage_value(slot, &mut pending, &mut seen)?;
        }
        while let Some(fields) = pending.pop() {
            for &field in fields {
                self.check_storage_value(field, &mut pending, &mut seen)?;
            }
        }
        Ok(())
    }

    fn check_storage_value<'a>(
        &'a self,
        slot: GcSlot,
        pending: &mut Vec<&'a [GcSlot]>,
        seen: &mut HashSet<GcSlot>,
    ) -> Result<(), Fault> {
        // A sequence of plain field stores may publish a completed Buffer edit.
        // This finite storage check must not introduce a cancellation point.
        // SAFETY: callers supply rooted operands. Following immutable tuple
        // fields does not collect, reenter, or inspect opaque object payloads.
        if slot.is_null() {
            return Ok(());
        }
        if unsafe { self.host_handle(slot) }.is_some() {
            return Err(Fault::HostStorage);
        }
        if let Some(fields) = unsafe { self.tuple_refs(slot) }
            && !fields.is_empty()
            && !seen.contains(&slot)
        {
            seen.try_reserve(1).map_err(|_| Fault::AllocationFailure)?;
            pending
                .try_reserve(1)
                .map_err(|_| Fault::AllocationFailure)?;
            seen.insert(slot);
            pending.push(fields);
        }
        Ok(())
    }
}
