//! Typed argument staging and scoped handoff for synchronous callbacks.

use std::{slice, sync::Arc};

use kagari_bytecode::program::SlotBank;

use crate::{
    heap::{GcError, GcSlot, storage::native::lanes::LaneValue},
    native::{
        binding::{NativeFault, PreparedCallback},
        generic::PreparedCallbackSignature,
    },
    vm::{EntryArguments, ExecutionError, Fault, Returned, Scratch, reentry::ScopedReturn},
};

use super::{GenericCtx, GenericValue, PendingRoot, ValueData, capture, type_mismatch};

#[derive(Clone, Copy)]
enum Callback {
    Selected(PreparedCallback),
    Closure(GcSlot),
}

/// A rooted function value and its exact linked signature, reusable within
/// the owner scope and its children. It does not freeze a named target.
pub struct GenericCallback<'scope> {
    callable: GenericValue<'scope>,
    signature: &'scope PreparedCallbackSignature,
}

impl GenericCallback<'_> {
    /// Invoke with exact argument types in source order. References are rooted
    /// in `cx`, so a loop can use a fresh temporary scope per invocation.
    /// Named functions select the current body, while closures retain their
    /// original body and captures. A trap fails the enclosing Native call.
    pub fn call<'scope>(
        &self,
        cx: &mut GenericCtx<'scope, '_>,
        args: &[&GenericValue<'_>],
    ) -> Result<GenericValue<'scope>, NativeFault> {
        let LaneValue::Ref(index) = cx.carrier(&self.callable)? else {
            return Err(Fault::InvalidCallable.into());
        };
        let receiver = cx.execution.heap.scoped_slot(index);
        cx.invoke_callback(Callback::Closure(receiver), self.signature, args)
    }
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
        if let PreparedCallback::Script(body) = target
            && let Some(entry) = self.execution.scalar_entry(body)
        {
            self.execution.check_reentry_failure()?;
            let mut bits = [0; 2];
            if args.len() != signature.params.len() || args.len() > bits.len() {
                return Err(NativeFault::Failed("wrong generic Native callback arity"));
            }
            let bits = &mut bits[..args.len()];
            for ((dst, arg), param) in bits.iter_mut().zip(args).zip(&signature.params) {
                *dst = match self.checked_value(arg, param)? {
                    LaneValue::Unit => 0,
                    LaneValue::Scalar(value) => value,
                    LaneValue::Ref(_) => return Err(type_mismatch()),
                };
            }
            let result = entry
                .call(
                    self.execution.scratch,
                    self.execution.limits,
                    self.execution.heap.check_quarantine(),
                    bits,
                )
                .map_err(|error| self.execution.scratch.callback_failure(error))?;
            // Both proven operations produce canonical non-Unit scalars.
            return Ok(self.mint(ValueData {
                token: signature.result.token,
                carrier: LaneValue::Scalar(result),
            }));
        }
        self.invoke_callback(Callback::Selected(target), signature, args)
    }

    /// Bind a function argument once before using it in a loop.
    pub fn callback_arg(&mut self, index: usize) -> Result<GenericCallback<'scope>, NativeFault> {
        let callable = self.arg(index)?;
        self.callback(&callable)
    }

    /// Bind an active function value with the exact signature prepared
    /// for this invocation. Its original root remains in the owning scope.
    pub fn callback(
        &self,
        value: &GenericValue<'_>,
    ) -> Result<GenericCallback<'scope>, NativeFault> {
        let callable = self.reborrow(value)?;
        let signature = self
            .prepared
            .closures
            .get(&callable.data.token)
            .ok_or(Fault::InvalidCallable)?;
        Ok(GenericCallback {
            callable,
            signature,
        })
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
        let ref_count = signature.reference_count;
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
        let reserve = signature.result.bank() == SlotBank::Ref;
        let mut root = PendingRoot::new(self.execution, reserve)?;
        let returned = target
            .run(&mut root, signature, args)
            .map_err(|error| root.execution.scratch.callback_failure(error))?;
        root.execution.check_reentry_failure()?;
        let data = match returned {
            ScopedReturn::Ref => {
                // Both entrances published into this exact reservation before
                // retiring their roots. Adopt only after the last fallible check.
                let index = root.index.ok_or(Fault::InvalidCallable)?;
                let slot = root.execution.heap.scoped_slot(index);
                root.execution
                    .check_parkable(slice::from_ref(&slot), false)?;
                ValueData {
                    carrier: LaneValue::Ref(root.keep()),
                    token: signature.result.token,
                }
            }
            ScopedReturn::Scalar(bits) => {
                capture(&mut root, &signature.result, Returned::Scalar(bits))?
            }
            ScopedReturn::Unit => capture(&mut root, &signature.result, Returned::Unit)?,
        };
        drop(root);
        Ok(self.mint(data))
    }
}

impl Scratch {
    // A provider cannot turn a script trap into success by discarding it.
    pub(super) fn callback_failure(&mut self, error: ExecutionError) -> NativeFault {
        let error = Arc::new(error);
        self.reentry_failure
            .get_or_insert_with(|| Arc::clone(&error));
        NativeFault::Execution(error)
    }
}

impl Callback {
    fn run(
        self,
        root: &mut PendingRoot<'_, '_>,
        signature: &PreparedCallbackSignature,
        args: EntryArguments<'_>,
    ) -> Result<ScopedReturn, ExecutionError> {
        let dst = root.index;
        match self {
            Self::Selected(PreparedCallback::Native(slot)) => root
                .execution
                .call_native_selected_with(slot, args, |execution, _, returned| {
                    // SAFETY: the result remains live through materialization,
                    // and dst is the caller's pending root below this invocation.
                    unsafe { execution.publish_scoped(returned, dst) }
                })
                .map_err(ExecutionError::from),
            Self::Selected(PreparedCallback::Script(target)) => {
                root.execution.reenter_scoped(target, args, dst)
            }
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
                }
            }
        }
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
