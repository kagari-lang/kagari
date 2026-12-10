//! Typed argument staging and scoped handoff for synchronous callbacks.

use std::{slice, sync::Arc};

use kagari_bytecode::program::SlotBank;

use crate::{
    heap::{GcError, GcSlot, storage::native::lanes::LaneValue},
    native::{
        binding::{NativeFault, PreparedCallback},
        generic::PreparedCallbackSignature,
    },
    vm::{EntryArguments, ExecutionError, Fault, Returned, reentry::ScopedReturn},
};

use super::{GenericCtx, GenericValue, PendingRoot, capture};

#[derive(Clone, Copy)]
enum Callback {
    Selected(PreparedCallback),
    Closure(GcSlot),
}

impl<'scope, 'vm> GenericCtx<'scope, 'vm> {
    /// Call the script or Native target selected by a linked callable requirement.
    /// Arguments must match its exact signature in source order. Reference results
    /// are rooted in this scope; legacy Native adapters may lease their own roots.
    /// A trap from the target also fails the enclosing Native call.
    pub fn invoke_selected(
        &mut self,
        index: usize,
        args: &[&GenericValue<'_>],
    ) -> Result<GenericValue<'scope>, NativeFault> {
        let target = *self.selected.get(index).ok_or(Fault::InvalidCallable)?;
        let signature = self
            .prepared
            .callbacks
            .get(index)
            .ok_or(Fault::InvalidCallable)?;
        self.invoke_callback(Callback::Selected(target), signature, args)
    }

    /// Invoke a live function value with its exact prepared signature.
    /// Named functions select the current body; generated closures retain their
    /// original body and captures. Arguments are in source order and must have
    /// the exact types; there are no conversions. A reference result is rooted
    /// in this scope without an external lease. Use `with_temp_scope` to bound
    /// reference roots in a loop. A script trap fails the enclosing Native call.
    pub fn invoke_closure(
        &mut self,
        callable: &GenericValue<'_>,
        args: &[&GenericValue<'_>],
    ) -> Result<GenericValue<'scope>, NativeFault> {
        let LaneValue::Ref(index) = self.carrier(callable)? else {
            return Err(Fault::InvalidCallable.into());
        };
        let signature = self
            .prepared
            .closures
            .get(&callable.data.token)
            .ok_or(Fault::InvalidCallable)?;
        let receiver = self.execution.heap.scoped_slot(index);
        self.invoke_callback(Callback::Closure(receiver), signature, args)
    }

    fn invoke_callback(
        &mut self,
        target: Callback,
        signature: &PreparedCallbackSignature,
        args: &[&GenericValue<'_>],
    ) -> Result<GenericValue<'scope>, NativeFault> {
        self.execution.check_reentry_failure()?;
        if args.len() != signature.params.len() {
            return Err(NativeFault::Failed("wrong generic Native callback arity"));
        }
        let ref_count = signature
            .params
            .iter()
            .filter(|param| SlotBank::for_value(&param.ty) == SlotBank::Ref)
            .count();
        let mut refs = StagedBank::new(ref_count, GcSlot::NULL)?;
        let mut scalars = StagedBank::new(args.len() - ref_count, 0)?;
        let (mut r, mut s) = (
            refs.as_mut_slice().iter_mut(),
            scalars.as_mut_slice().iter_mut(),
        );
        for (value, expected) in args.iter().zip(&signature.params) {
            match self.checked_value(value, expected)? {
                LaneValue::Unit => *s.next().expect("checked scalar bank size") = 0,
                LaneValue::Scalar(bits) => *s.next().expect("checked scalar bank size") = bits,
                LaneValue::Ref(index) => {
                    let slot = self.execution.heap.scoped_slot(index);
                    self.execution.validate_host_entry(slot, &expected.ty)?;
                    *r.next().expect("checked reference bank size") = slot;
                }
            }
        }
        let args = EntryArguments::Selected {
            refs: refs.as_mut_slice(),
            scalars: scalars.as_mut_slice(),
        };
        let reserve = SlotBank::for_value(&signature.result.ty) == SlotBank::Ref
            || matches!(target, Callback::Selected(PreparedCallback::Script(_)));
        let mut root = PendingRoot::new(self.execution, reserve)?;
        let returned = target.run(&mut root, signature, args).map_err(|error| {
            let error = Arc::new(error);
            // Rust providers cannot turn a script trap into success by discarding it.
            let failure = &mut root.execution.scratch.reentry_failure;
            if failure.is_none() {
                *failure = Some(Arc::clone(&error));
            }
            NativeFault::Execution(error)
        })?;
        root.execution.check_reentry_failure()?;
        if let Returned::Ref(slot) = returned {
            root.execution
                .check_parkable(slice::from_ref(&slot), false)?;
        }
        let data = capture(&mut root, &signature.result, returned)?;
        drop(root);
        Ok(self.mint(data))
    }
}

impl Callback {
    fn run(
        self,
        root: &mut PendingRoot<'_, '_>,
        signature: &PreparedCallbackSignature,
        args: EntryArguments<'_>,
    ) -> Result<Returned, ExecutionError> {
        let dst = root.index;
        let returned = match self {
            Self::Selected(PreparedCallback::Native(slot)) => {
                return root
                    .execution
                    .call_native_selected_with(slot, args, |execution, _, returned| {
                        if let Returned::Ref(slot) = returned {
                            let dst = dst.ok_or(Fault::InvalidCallable)?;
                            // SAFETY: materialization keeps the result live until publication.
                            unsafe { execution.heap.scoped_set(dst, slot) };
                        }
                        Ok(returned)
                    })
                    .map_err(ExecutionError::from);
            }
            Self::Selected(PreparedCallback::Script(target)) => root.execution.reenter_scoped(
                target,
                args,
                dst.expect("selected script result slot reserved"),
            )?,
            Self::Closure(receiver) => {
                // SAFETY: the checked receiver and arguments are rooted in the
                // enclosing scope. Admission also checks the body's exact signature.
                unsafe {
                    root.execution.reenter_scoped_closure(
                        receiver,
                        args,
                        |actual| {
                            actual.result == signature.result.ty
                                && actual
                                    .params
                                    .iter()
                                    .eq(signature.params.iter().map(|value| &value.ty))
                        },
                        dst,
                    )
                }?
            }
        };
        Ok(match returned {
            ScopedReturn::Unit => Returned::Unit,
            ScopedReturn::Scalar(bits) => Returned::Scalar(bits),
            ScopedReturn::Ref => Returned::Ref(
                root.execution
                    .heap
                    .scoped_slot(dst.expect("reference result slot reserved")),
            ),
        })
    }
}

const INLINE_ARGS: usize = 4;

enum StagedBank<T> {
    Inline {
        values: [T; INLINE_ARGS],
        len: usize,
    },
    Large(Vec<T>),
}

impl<T: Copy> StagedBank<T> {
    fn new(len: usize, fill: T) -> Result<Self, GcError> {
        if len <= INLINE_ARGS {
            return Ok(Self::Inline {
                values: [fill; INLINE_ARGS],
                len,
            });
        }
        let mut values = Vec::new();
        values
            .try_reserve_exact(len)
            .map_err(|_| GcError::AllocationFailure)?;
        values.resize(len, fill);
        Ok(Self::Large(values))
    }

    fn as_mut_slice(&mut self) -> &mut [T] {
        match self {
            Self::Inline { values, len } => &mut values[..*len],
            Self::Large(values) => values,
        }
    }
}
