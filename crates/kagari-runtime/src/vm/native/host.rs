use std::{any::Any, iter};

use kagari_base::cancellation::CancellationToken;
use smallvec::SmallVec;

use crate::{
    code::NamedEntry,
    heap::roots::Root,
    host::{
        HostAccess, HostBorrow, HostFault, HostHandle,
        store::{
            MethodReceiver,
            batch::{ARITY, Loan, Request},
            loans::HostLoans,
        },
    },
    native::binding::{
        NativeFault, NativeOutput, NativeRef, NativeValue,
        host::{
            Host, HostDeclaration, HostOutput, HostPlan, HostReturnPlan, SharedHost, UniqueHost,
        },
    },
    vm::{ActorData, Argument, Execution, Fault, Value, check_execution_cancel},
};

use super::{InputWindow, NativeCtx};

/// Host Native call window. References are lent for one accessor closure;
/// the logical reservations remain active for the entire callback.
pub struct HostCtx<'view, 'call, 'vm> {
    native: &'view mut NativeCtx<'call, 'vm>,
    loans: HostLoans,
    reentrant: bool,
}

impl<'call> HostCtx<'_, 'call, '_> {
    /// Borrow this actor's Rust data under the same rules as [`NativeCtx::actor_data`].
    pub fn actor_data<T: Any + Send>(&self) -> Result<&T, NativeFault> {
        self.native.actor_data()
    }

    /// Edit this actor's Rust data. End the borrow before reentry or Host
    /// payload access. Existing Host reservations remain in effect.
    ///
    /// ```compile_fail,E0499
    /// use kagari_runtime::compact::{HostCtx, NativeFault, TypedFunc};
    ///
    /// fn nested(cx: &mut HostCtx<'_, '_, '_>, f: TypedFunc<(), ()>) -> Result<(), NativeFault> {
    ///     let count = cx.actor_data_mut::<i32>()?;
    ///     cx.reenter(f, ())?;
    ///     *count += 1;
    ///     Ok(())
    /// }
    /// ```
    pub fn actor_data_mut<T: Any + Send>(&mut self) -> Result<&mut T, NativeFault> {
        self.native.actor_data_mut()
    }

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
        let handle = self.native.host_handle_at(value.index())?;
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
        let handle = self.native.host_handle_at(value.index())?;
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
        let handle = self.native.host_handle_at(value.index())?;
        let expected = self.native.argument_type(value)?;
        self.access()
            .validate_transfer(handle, expected)
            .map_err(Fault::from)?;

        Ok(HostOutput::from_handle(handle))
    }

    pub(crate) fn reenter_entry(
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
    /// Borrow the current actor's Rust data. Missing data or a different
    /// concrete type fails the lookup. A prior terminal failure takes precedence.
    /// Workers must take owned inputs. The context loan cannot escape.
    ///
    /// ```compile_fail,E0521
    /// use kagari_runtime::compact::NativeCtx;
    ///
    /// fn start(cx: &NativeCtx<'_, '_>) {
    ///     let count = cx.actor_data::<i32>().unwrap();
    ///     std::thread::spawn(move || *count);
    /// }
    /// ```
    pub fn actor_data<T: Any + Send>(&self) -> Result<&T, NativeFault> {
        self.execution.check_reentry_failure()?;
        self.execution.actor_data.get()
    }

    /// Edit this actor's Rust data for the duration of the context borrow.
    /// Lookup errors match [`Self::actor_data`]. Edits survive traps and cancellation.
    pub fn actor_data_mut<T: Any + Send>(&mut self) -> Result<&mut T, NativeFault> {
        self.execution.check_reentry_failure()?;
        self.execution.actor_data.get_mut()
    }

    fn host_handle_at(&self, index: usize) -> Result<HostHandle, Fault> {
        let slot = self.execution.scratch.refs[index];
        // SAFETY: the coordinate is within the checked rooted outgoing window.
        unsafe { self.execution.heap.host_handle(slot) }
            .ok_or_else(|| HostFault::StaleHandle.into())
    }

    /// Resolve indices only after the final owned conversion. The caller
    /// has already checked cancellation and writable array aliases. An empty
    /// slice means there are no Host parameters, even in a nonempty signature.
    pub(crate) fn with_borrowed_inputs<R>(
        &mut self,
        args: &[Option<(usize, HostBorrow)>],
        run: impl for<'a> FnOnce(
            &'a CancellationToken,
            &'a mut ActorData,
            InputWindow<'a>,
            &mut dyn Iterator<Item = Loan<'a>>,
        ) -> Result<R, NativeFault>,
    ) -> Result<R, NativeFault> {
        // At most one request per parameter; never spill the inline buffer.
        if args.len() > ARITY {
            return Err(Fault::Host(HostFault::BorrowConflict).into());
        }
        let mut requests = SmallVec::<[Request<'_>; ARITY]>::new();
        for (index, arg) in args.iter().enumerate() {
            if let Some((slot, kind)) = *arg {
                let handle = self.host_handle_at(slot)?;
                let ty = self
                    .linked
                    .signature
                    .params
                    .get(index)
                    .ok_or(Fault::InvalidEntry)?;
                requests.push((handle, ty, kind));
            }
        }
        // SAFETY: the linked argument bank stays rooted and exclusive for
        // the entire call. The host store is disjoint from the managed heap.
        let inputs =
            unsafe { InputWindow::plain(self.execution.heap, &self.execution.scratch.refs) };
        if requests.is_empty() {
            return run(
                self.execution.cancel,
                self.execution.actor_data,
                inputs,
                &mut iter::empty(),
            );
        }
        let access = self
            .execution
            .host
            .as_mut()
            .ok_or(Fault::from(HostFault::MissingSchema))?;
        let mut batch = access.reserve_batch(&requests).map_err(Fault::from)?;
        run(
            self.execution.cancel,
            self.execution.actor_data,
            inputs,
            &mut batch.views(),
        )
    }

    /// Resolve the receiver after all potentially reentrant conversions.
    /// Only the receiver and immutable string views enter the invocation.
    pub(crate) fn host_receiver(
        &mut self,
        base: usize,
    ) -> Result<(MethodReceiver<'_, 'vm>, InputWindow<'_>), NativeFault> {
        self.check_cancel()?;
        let handle = self.host_handle_at(base)?;
        let expected = self
            .linked
            .signature
            .params
            .first()
            .ok_or(Fault::InvalidEntry)?;
        let receiver = self
            .execution
            .host
            .as_mut()
            .ok_or(Fault::from(HostFault::MissingSchema))?
            .method_receiver(handle, expected)
            .map_err(Fault::from)?;
        let strings = InputWindow {
            heap: self.execution.heap,
            refs: &self.execution.scratch.refs,
        };
        Ok((receiver, strings))
    }

    pub(crate) fn with_host_call(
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
            let handle = context.native.host_handle_at(base + index)?;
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
    check_execution_cancel(cancel)?;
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
                let slot = execution.alloc_host_proxy(*handle)?;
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
    // SAFETY: every child stays rooted until the completed tuple gets its own root.
    let slot = unsafe { execution.heap.alloc_tuple(&refs, &scalars) }?;
    Ok(unsafe { execution.heap.root(slot) }?)
}
