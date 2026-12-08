//! Host proxy ingress, scalar field execution, and managed retention checks.

use std::{any::Any, collections::HashSet, sync::Arc};

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::compact::word::Opcode;
use kagari_types::ty::{Ty, TyKind};

use crate::kernel::{
    code::NamedEntry,
    heap::{GcHeap, GcSlot},
    host::{HostFault, HostHandle, HostSchema},
};

use super::{
    Argument, CallFrame, Execution, ExecutionError, Fault, TypedRoot, Value, Vm,
    scratch::{Loan, Scratch},
};

impl Vm {
    pub(in crate::kernel) fn insert_host<T: Any + Send>(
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

    pub(in crate::kernel) fn host_root(
        &mut self,
        handle: HostHandle,
        expected: &Ty,
    ) -> Result<TypedRoot, Fault> {
        let access = self.host.as_mut().ok_or(HostFault::MissingSchema)?.access();
        access.validate_ingress(handle, expected)?;
        root_proxy(&mut self.heap, handle, expected)
    }

    pub(in crate::kernel) fn remove_host(&mut self, handle: HostHandle) -> Result<(), Fault> {
        self.host
            .as_mut()
            .ok_or(HostFault::MissingSchema)?
            .access()
            .remove_host(handle)?;
        Ok(())
    }

    /// Lend one external Rust payload to a synchronous entry without exposing
    /// the actor, store, or an unbranded scoped capability to the caller.
    pub(in crate::kernel) fn run_scoped_host<T: Any + Send>(
        &mut self,
        schema: &Arc<HostSchema>,
        value: &mut T,
        entry: &NamedEntry,
        arguments: &[Argument<'_>],
        cancel: &CancellationToken,
    ) -> Result<Value, ExecutionError> {
        cancel.check().map_err(|_| Fault::Cancelled)?;
        self.adopt()?;
        let function = self
            .active
            .resolve_named(entry)
            .ok_or(Fault::InvalidEntry)?;
        let body = self.active.function(function).ok_or(Fault::InvalidEntry)?;
        let [first, tail @ ..] = body.signature.params.as_slice() else {
            return Err(Fault::InvalidEntry.into());
        };
        if first != schema.ty() || tail.len() != arguments.len() {
            return Err(Fault::InvalidEntry.into());
        }
        let banks = [
            body.total_refs + body.max_out_refs,
            body.total_scalars + body.max_out_scalars,
        ];
        let mut loan;
        let scratch = if let Some(scratch) = &mut self.dedicated {
            if !scratch.reusable() || !scratch.fits_entry(self.limits.bytes, banks) {
                **scratch = Scratch::default();
            }
            scratch
        } else {
            loan = Loan::take(self.limits.bytes, banks);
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
                    image: &self.active,
                    scratch,
                    heap: &mut self.heap,
                    statics: &mut self.statics,
                    limits: self.limits,
                    cancel,
                    host: Some(access),
                    #[cfg(test)]
                    before_instruction: None,
                }
                .run(function, &args)
            })
            .map_err(Fault::from)?
    }
}

fn root_proxy(heap: &mut GcHeap, handle: HostHandle, expected: &Ty) -> Result<TypedRoot, Fault> {
    let slot = heap.alloc_host_handle(handle)?;
    // SAFETY: the fresh proxy is live and no safepoint has occurred.
    let root = unsafe { heap.root(slot) }?;
    Ok(TypedRoot {
        ty: expected.clone(),
        root,
    })
}

impl Execution<'_> {
    pub(super) fn host_field(
        &mut self,
        frame: CallFrame,
        op: Opcode,
        receiver: u32,
        value: u32,
        field: u32,
    ) -> Result<(), Fault> {
        self.poll()?;
        let slot = self.scratch.refs[frame.ref_base as usize + receiver as usize];
        let index = frame.scalar_base as usize + value as usize;
        // SAFETY: the exact, initialized receiver is rooted in its frame.
        let handle = unsafe { self.heap.host_handle(slot) }.ok_or(HostFault::StaleHandle)?;
        let lease = self.frame_lease(frame).clone();
        let field = lease
            .body(frame.body)
            .expect("linked Host body")
            .host_field(field);
        let access = self.host.as_mut().ok_or(HostFault::MissingSchema)?;
        match op {
            Opcode::HostGetFieldScalar => {
                let bits = access.get_scalar(handle, field)?;
                self.cancel.check().map_err(|_| Fault::Cancelled)?;
                self.scratch.scalars[index] = bits;
            }
            Opcode::HostSetFieldScalar => {
                access
                    .set_scalar(handle, field, self.scratch.scalars[index], self.cancel)
                    .map_err(|error| {
                        if error == HostFault::Cancelled {
                            Fault::Cancelled
                        } else {
                            error.into()
                        }
                    })?;
            }
            _ => unreachable!("linked scalar Host access"),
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
        let mut work = Vec::new();
        let mut seen = HashSet::new();
        work.try_reserve_exact(roots.len())
            .map_err(|_| Fault::AllocationFailure)?;
        work.extend_from_slice(roots);
        while let Some(slot) = work.pop() {
            self.cancel.check().map_err(|_| Fault::Cancelled)?;
            if slot.is_null() || seen.contains(&slot) {
                continue;
            }
            seen.try_reserve(1).map_err(|_| Fault::AllocationFailure)?;
            seen.insert(slot);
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
                let refs = unsafe { self.heap.refs(slot) }?;
                work.try_reserve(refs.len())
                    .map_err(|_| Fault::AllocationFailure)?;
                work.extend_from_slice(refs);
            }
        }
        Ok(true)
    }

    /// Ordinary storage does not accept a direct Host capability. This compact
    /// subset does not admit tuple construction; other GC objects retain their
    /// own validated fields/edges and are not direct Host roots.
    pub(super) fn reject_host_storage(&self, slots: &[GcSlot]) -> Result<(), Fault> {
        if self.host.is_some() {
            for &slot in slots {
                // SAFETY: the caller passes live, verified input operands.
                if unsafe { self.heap.host_handle(slot) }.is_some() {
                    return Err(Fault::HostStorage);
                }
            }
        }
        Ok(())
    }
}
