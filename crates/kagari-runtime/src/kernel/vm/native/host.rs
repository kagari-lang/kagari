use std::any::Any;

use kagari_base::cancellation::CancellationToken;

use crate::kernel::{
    code::NamedEntry,
    heap::roots::Root,
    host::{HostAccess, HostFault, HostHandle, store::loans::HostLoans},
    native::binding::{
        NativeFault, NativeOutput, NativeRef, NativeValue,
        host::{
            Host, HostDeclaration, HostOutput, HostPlan, HostReturnPlan, SharedHost, UniqueHost,
        },
    },
    vm::{Argument, Execution, Fault, Value},
};

use super::NativeCtx;

/// Host Native call window. References are lent for one accessor closure;
/// the logical reservations remain active for the entire callback.
pub struct HostCtx<'view, 'call, 'vm> {
    native: &'view mut NativeCtx<'call, 'vm>,
    loans: HostLoans,
    reentrant: bool,
}

impl<'call> HostCtx<'_, 'call, '_> {
    pub fn cancel(&self) -> &CancellationToken {
        self.native.cancel()
    }

    /// Inspect a shared Host argument during its admitted call window.
    pub fn read<T: HostDeclaration, P: Any + Send, R>(
        &self,
        value: &NativeRef<'call, SharedHost<T, P>>,
        run: impl for<'payload> FnOnce(&'payload P) -> R,
    ) -> Result<R, NativeFault> {
        self.native.execution.check_reentry_failure()?;
        let handle = self.handle_at(value.index())?;
        Ok(self
            .loans
            .read(self.access(), handle, run)
            .map_err(Fault::from)?)
    }

    /// Edits are immediate effects on the Rust-owned payload. Neither a later
    /// callback failure nor a failed return transfer rolls them back.
    pub fn write<T: HostDeclaration, P: Any + Send, R>(
        &mut self,
        value: &NativeRef<'call, UniqueHost<T, P>>,
        run: impl for<'payload> FnOnce(&'payload mut P) -> R,
    ) -> Result<R, NativeFault> {
        self.native.execution.check_reentry_failure()?;
        let handle = self.handle_at(value.index())?;
        let access = self
            .native
            .execution
            .host
            .as_mut()
            .expect("admitted Host context");
        Ok(self.loans.write(access, handle, run).map_err(Fault::from)?)
    }

    /// Forward a capability without extending its lifetime or changing access.
    /// An opaque argument aliasing a borrowed one cannot escape either.
    pub fn forward<T: HostDeclaration>(
        &self,
        value: &NativeRef<'call, Host<T>>,
    ) -> Result<HostOutput<T>, NativeFault> {
        self.native.execution.check_reentry_failure()?;
        let handle = self.handle_at(value.index())?;
        self.access().check_retention(handle).map_err(Fault::from)?;
        Ok(HostOutput::from_handle(handle))
    }

    pub(in crate::kernel) fn reenter_entry(
        &mut self,
        entry: &NamedEntry,
        inputs: &[Argument<'_>],
    ) -> Result<Value, NativeFault> {
        if !self.reentrant {
            return Err(NativeFault::Failed(
                "this Host binding cannot reenter script",
            ));
        }
        self.native.execution.reenter_export(entry, inputs)
    }

    fn handle_at(&self, index: usize) -> Result<HostHandle, Fault> {
        let execution = &self.native.execution;
        let slot = execution.scratch.refs[index];
        // SAFETY: the coordinate is within the checked rooted outgoing window.
        unsafe { execution.heap.host_handle(slot) }.ok_or_else(|| HostFault::StaleHandle.into())
    }

    fn access(&self) -> &HostAccess<'_> {
        self.native
            .execution
            .host
            .as_ref()
            .expect("admitted Host context")
    }
}

impl Drop for HostCtx<'_, '_, '_> {
    fn drop(&mut self) {
        let access = self
            .native
            .execution
            .host
            .as_ref()
            .expect("admitted Host context");
        self.loans.release(access);
    }
}

impl<'call, 'vm> NativeCtx<'call, 'vm> {
    pub(in crate::kernel) fn with_host_call(
        mut self,
        base: usize,
        plan: &HostPlan,
        run: impl FnOnce(&mut HostCtx<'_, 'call, 'vm>) -> Result<NativeOutput, NativeFault>,
    ) -> Result<NativeOutput, NativeFault> {
        if self.execution.host.is_none() {
            return Err(Fault::from(HostFault::MissingSchema).into());
        }
        let mut context = HostCtx {
            native: &mut self,
            loans: HostLoans::new(plan.loans).map_err(|_| Fault::AllocationFailure)?,
            reentrant: plan.reentrant,
        };
        for (index, (expected, kind)) in plan.refs.iter().enumerate() {
            let handle = context.handle_at(base + index)?;
            let access = context
                .native
                .execution
                .host
                .as_ref()
                .expect("admitted Host context");
            context
                .loans
                .admit(access, handle, expected, *kind)
                .map_err(Fault::from)?;
        }
        let output = run(&mut context)?;
        context.native.execution.check_reentry_failure()?;
        // Validate the whole result before releasing reservations or creating
        // any proxy. A tuple cannot hide a foreign, scoped, or borrowed leaf.
        validate_result(context.access(), context.cancel(), &plan.result, &output)?;
        match output {
            NativeOutput::HostTuple(children) => {
                let root = allocate_tuple(context.native.execution, &children)?;
                Ok(NativeOutput::Value(NativeValue::Ref(root)))
            }
            output => Ok(output),
        }
    }
}

fn validate_result(
    access: &HostAccess<'_>,
    cancel: &CancellationToken,
    plan: &HostReturnPlan,
    result: &NativeOutput,
) -> Result<(), Fault> {
    cancel.check().map_err(|_| Fault::Cancelled)?;
    match (plan, result) {
        (HostReturnPlan::Scalar, NativeOutput::Value(NativeValue::Scalar(_))) => Ok(()),
        (HostReturnPlan::Handle(expected), NativeOutput::Host(handle)) => {
            Ok(access.validate_transfer(*handle, expected)?)
        }
        (HostReturnPlan::Tuple(fields), NativeOutput::HostTuple(results))
            if fields.len() == results.len() =>
        {
            fields
                .iter()
                .zip(results)
                .try_for_each(|(field, result)| validate_result(access, cancel, field, result))
        }
        _ => Err(Fault::InvalidAggregateLayout),
    }
}

fn allocate_tuple(execution: &mut Execution<'_>, values: &[NativeOutput]) -> Result<Root, Fault> {
    let ref_count = values
        .iter()
        .filter(|value| !matches!(value, NativeOutput::Value(NativeValue::Scalar(_))))
        .count();
    let scalar_count = values.len() - ref_count;
    let mut roots = Vec::new();
    let mut refs = Vec::new();
    let mut scalars = Vec::new();
    roots
        .try_reserve_exact(ref_count)
        .and_then(|()| refs.try_reserve_exact(ref_count))
        .and_then(|()| scalars.try_reserve_exact(scalar_count))
        .map_err(|_| Fault::AllocationFailure)?;
    for value in values {
        match value {
            NativeOutput::Value(NativeValue::Scalar(bits)) => scalars.push(*bits),
            NativeOutput::Host(handle) => {
                execution.poll()?;
                let slot = execution.heap.alloc_host_handle(*handle)?;
                // SAFETY: the fresh proxy is live and no GC has intervened.
                roots.push(unsafe { execution.heap.root(slot) }?);
            }
            NativeOutput::HostTuple(children) => roots.push(allocate_tuple(execution, children)?),
            _ => return Err(Fault::InvalidAggregateLayout),
        }
    }
    execution.poll_tail([ref_count, scalar_count])?;
    for root in &roots {
        refs.push(execution.heap.root_slot(root)?);
    }
    // SAFETY: every child stays rooted until the completed tuple gets its own
    // root. The ordinary Host storage checks still apply when script stores it.
    let slot = unsafe { execution.heap.alloc_tuple(&refs, &scalars) }?;
    Ok(unsafe { execution.heap.root(slot) }?)
}
