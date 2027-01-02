//! Host proxy ingress, field execution and direct export.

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
        HostAccess, HostFault, HostHandle, HostRefKind, HostRefValue, HostSchema, HostStore,
        HostType, store::MethodReceiver,
    },
};

#[cfg(test)]
use crate::code::NamedEntry;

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

/// Only minting a publicly retainable callback lease inspects the capture graph.
/// A revoked durable proxy is retainable even though it cannot be used.
///
/// # Safety
/// The caller must keep the callback rooted in this heap for the entire walk.
pub(super) unsafe fn check_callback_retention(
    heap: &GcHeap,
    access: Option<&HostAccess<'_>>,
    callback: GcSlot,
    cancel: &CancellationToken,
) -> Result<(), Fault> {
    cancel.check().map_err(|_| Fault::Cancelled)?;
    let Some(access) = access else { return Ok(()) };
    let mut work = Vec::new();
    let mut seen = HashSet::new();
    work.try_reserve(1).map_err(|_| Fault::AllocationFailure)?;
    work.push(callback);
    while let Some(slot) = work.pop() {
        cancel.check().map_err(|_| Fault::Cancelled)?;
        if slot.is_null() || seen.contains(&slot) {
            continue;
        }
        seen.try_reserve(1).map_err(|_| Fault::AllocationFailure)?;
        seen.insert(slot);
        // SAFETY: the root keeps all reachable edges live; this walk never collects.
        if let Some(handle) = unsafe { heap.host_handle(slot) } {
            access.check_retention(handle)?;
        } else {
            // SAFETY: the visitor only copies edges into non-managed scratch.
            unsafe {
                heap.visit_edges(slot, &mut |edges| {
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
    Ok(())
}

impl Vm {
    pub(crate) fn check_callback_export(
        &mut self,
        root: &TypedRoot,
        cancel: &CancellationToken,
    ) -> Result<(), Fault> {
        let slot = self.heap.root_slot(root.root())?;
        let access = self.host.as_mut().map(HostStore::access);
        // SAFETY: the checked actor-local root lives through the non-collecting walk.
        unsafe { check_callback_retention(&self.heap, access.as_ref(), slot, cancel) }
    }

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
        access.validate_transfer(handle, expected)?;
        root_proxy(&mut self.heap, handle, expected)
    }

    /// # Safety
    /// The enclosing actor root must keep this exact field live until registration.
    pub(crate) unsafe fn root_export(
        &mut self,
        slot: GcSlot,
        ty: &Ty,
        exit_poll: Option<&CancellationToken>,
    ) -> Result<TypedRoot, Fault> {
        let access = self.host.as_mut().map(HostStore::access);
        validate_host_export(&self.heap, access.as_ref(), slot, ty)?;
        if let Some(cancel) = exit_poll {
            check_execution_cancel(cancel)?;
        }
        // SAFETY: neither transfer validation nor the poll can collect or invoke user code.
        let root = unsafe { self.heap.root(slot) }?;
        Ok(TypedRoot {
            ty: ty.clone(),
            root,
        })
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

/// Only a directly exposed Host leaf transfers authority. An opaque root
/// neither exposes its descendants nor certifies their future liveness.
fn validate_host_export(
    heap: &GcHeap,
    access: Option<&HostAccess<'_>>,
    slot: GcSlot,
    expected: &Ty,
) -> Result<(), Fault> {
    if matches!(expected.kind(), TyKind::Host(_)) {
        // SAFETY: the exporting frame or enclosing root still owns this edge.
        let handle = unsafe { heap.host_handle(slot) }.ok_or(HostFault::StaleHandle)?;
        access
            .ok_or(HostFault::MissingSchema)?
            .validate_transfer(handle, expected)?;
    }
    Ok(())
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

    pub(super) fn validate_host_export(&self, slot: GcSlot, expected: &Ty) -> Result<(), Fault> {
        validate_host_export(self.heap, self.host.as_ref(), slot, expected)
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
}
