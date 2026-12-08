use std::{any::Any, marker::PhantomData};

use kagari_base::cancellation::CancellationToken;

use crate::kernel::{
    heap::{GcHeap, GcSlot},
    host::{HostFault, HostHandle, store::loans::HostLoans},
    native::binding::{
        NativeFault, NativeOutput, NativeRef,
        host::{Host, HostDeclaration, HostOutput, HostPlan, SharedHost, UniqueHost},
    },
    vm::Fault,
};

use super::NativeCtx;

/// Closed Native call window: references are projected only for the duration
/// of an accessor closure. No VM, writable bank, or raw capability can escape.
pub(in crate::kernel) struct HostCtx<'view, 'call, 'vm> {
    loans: HostLoans<'view, 'vm>,
    heap: &'view GcHeap,
    refs: &'view [GcSlot],
    base: usize,
    cancel: &'view CancellationToken,
    brand: PhantomData<fn(&'call ()) -> &'call ()>,
}

impl<'call> HostCtx<'_, 'call, '_> {
    pub(in crate::kernel) fn cancel(&self) -> &CancellationToken {
        self.cancel
    }

    pub(in crate::kernel) fn read<T: HostDeclaration, P: Any + Send, R>(
        &self,
        value: &NativeRef<'call, SharedHost<T, P>>,
        run: impl for<'payload> FnOnce(&'payload P) -> R,
    ) -> Result<R, NativeFault> {
        let handle = self.arg_handle(value)?;
        Ok(self.loans.read(handle, run).map_err(Fault::from)?)
    }

    /// Edits are immediate effects on the Rust-owned payload. Neither a later
    /// callback failure nor a failed return transfer rolls them back.
    pub(in crate::kernel) fn write<T: HostDeclaration, P: Any + Send, R>(
        &mut self,
        value: &NativeRef<'call, UniqueHost<T, P>>,
        run: impl for<'payload> FnOnce(&'payload mut P) -> R,
    ) -> Result<R, NativeFault> {
        let handle = self.arg_handle(value)?;
        Ok(self.loans.write(handle, run).map_err(Fault::from)?)
    }

    /// Forward a capability without extending its lifetime or changing access.
    /// An opaque argument aliasing a borrowed one cannot escape either.
    pub(in crate::kernel) fn forward<T: HostDeclaration>(
        &self,
        value: &NativeRef<'call, Host<T>>,
    ) -> Result<HostOutput<T>, NativeFault> {
        let handle = self.arg_handle(value)?;
        self.loans.check_retention(handle).map_err(Fault::from)?;
        Ok(HostOutput::registered(handle))
    }

    fn arg_handle<T>(&self, value: &NativeRef<'call, T>) -> Result<HostHandle, Fault> {
        self.handle_at(value.index() - self.base)
    }

    fn handle_at(&self, index: usize) -> Result<HostHandle, Fault> {
        // SAFETY: only the verified, rooted outgoing window is visible and the
        // closed context cannot collect or enter script.
        unsafe { self.heap.host_handle(self.refs[index]) }
            .ok_or_else(|| HostFault::StaleHandle.into())
    }
}

impl<'call, 'vm> NativeCtx<'call, 'vm> {
    pub(in crate::kernel) fn with_host_call(
        self,
        base: usize,
        plan: &HostPlan,
        run: impl FnOnce(&mut HostCtx<'_, 'call, 'vm>) -> Result<NativeOutput, NativeFault>,
    ) -> Result<NativeOutput, NativeFault> {
        let execution = self.execution;
        let access = execution
            .host
            .as_mut()
            .ok_or(HostFault::MissingSchema)
            .map_err(Fault::from)?;
        let mut context = HostCtx {
            loans: HostLoans::new(access, plan.loans).map_err(|_| Fault::AllocationFailure)?,
            heap: execution.heap,
            refs: &execution.scratch.refs[base..base + plan.refs.len()],
            base,
            cancel: execution.cancel,
            brand: PhantomData,
        };
        for (index, (expected, kind)) in plan.refs.iter().enumerate() {
            let handle = context.handle_at(index)?;
            context
                .loans
                .admit(handle, expected, *kind)
                .map_err(Fault::from)?;
        }
        let output = run(&mut context)?;
        if let NativeOutput::Host(handle) = output {
            // A candidate supplied directly by Rust must still reject when it
            // aliases a borrowed argument. Check before releasing reservations.
            context
                .loans
                .validate_transfer(handle, &plan.result)
                .map_err(Fault::from)?;
        }
        Ok(output)
    }
}
