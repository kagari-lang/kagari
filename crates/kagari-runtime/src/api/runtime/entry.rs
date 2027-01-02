//! Artifact entry execution and its dynamically typed, actor-rooted result.

use std::sync::Arc;

use kagari_base::cancellation::{CancellationSubscription, CancellationToken};
use kagari_exec::abi::representation::SlotBank;

use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

use crate::{
    api::value::{Parameter, StringRoot, sealed::ValueType},
    code::reflection::{EntryType, core_result},
    scalar::Scalar,
    vm::{
        ExecutionError, Fault, TypedRoot, Value as Returned, Vm,
        driver::{TaskHandle, TaskOutcome},
    },
};

use super::{
    Runtime,
    dynamic::{StringOutput, Value},
};

impl Runtime {
    /// Run the verified zero-argument entry synchronously. A required AOT
    /// entry never runs in the interpreter.
    /// A returned language value, including `Result::Err`, is not a VM fault.
    pub fn run_entry(&mut self) -> Result<EntryValue, ExecutionError> {
        self.run_entry_with_cancel(&CancellationToken::default())
    }

    /// Run the entry with the supplied cancellation token and any armed watchdog.
    pub fn run_entry_with_cancel(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<EntryValue, ExecutionError> {
        let (ty, value) = self.with_execution_cancel(cancel, Vm::run_entry)?;
        Ok(EntryValue { ty, value })
    }

    /// Admit an interpreted entry without executing it. Drive the actor with
    /// `drive_ready` and inspect the task for completion, not actor idleness.
    /// Required AOT entries must use `run_entry` instead.
    pub fn start_entry(&mut self) -> Result<EntryTask, ExecutionError> {
        self.admit_entry(None)
    }

    /// Admit the entry and forward cancellation for the lifetime of the task handle.
    pub fn start_entry_with_cancel(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<EntryTask, ExecutionError> {
        self.admit_entry(Some(cancel))
    }

    fn admit_entry(
        &mut self,
        cancel: Option<&CancellationToken>,
    ) -> Result<EntryTask, ExecutionError> {
        let (handle, ty) = self
            .vm
            .start_entry(cancel.unwrap_or(&CancellationToken::default()))?;
        Ok(EntryTask {
            _cancel: cancel.map(|token| handle.forward_cancellation(token)),
            handle,
            ty,
        })
    }

    /// Inspect only an outer, canonical Core `Result::Err`. Return its original
    /// payload, without formatting or running code.
    pub fn entry_failure(
        &mut self,
        result: &EntryValue,
    ) -> Result<Option<EntryFailure>, ExecutionError> {
        Ok(result
            .result_payload(&mut self.vm, false)?
            .map(|(ty, value, _)| EntryFailure {
                payload: EntryValue {
                    ty: EntryType {
                        declared: ty.clone(),
                        layout: result.ty.error_layout.clone(),
                        error_layout: None,
                    },
                    value,
                },
            }))
    }

    /// Inspect a completed entry without running it again. Unwrap only an outer
    /// Core `Result`; the flag is true for `Err` and false for `Ok` or a plain
    /// value. Unsupported dynamic types return `None`.
    pub fn entry_dynamic(
        &mut self,
        result: &EntryValue,
        cancel: &CancellationToken,
    ) -> Result<Option<(Value, bool)>, ExecutionError> {
        self.inspect_entry(result, StringOutput::Owned, cancel)
    }

    /// Like `entry_dynamic`, but keep strings as actor-local leases without copying.
    pub fn entry_dynamic_rooted(
        &mut self,
        result: &EntryValue,
        cancel: &CancellationToken,
    ) -> Result<Option<(Value, bool)>, ExecutionError> {
        self.inspect_entry(result, StringOutput::Rooted, cancel)
    }

    fn inspect_entry(
        &mut self,
        result: &EntryValue,
        strings: StringOutput,
        cancel: &CancellationToken,
    ) -> Result<Option<(Value, bool)>, ExecutionError> {
        self.with_execution_cancel(cancel, |vm, cancel| {
            cancel.check().map_err(|_| Fault::Cancelled)?;
            let (ty, value, script_err) = result
                .result_payload(vm, true)?
                .unwrap_or_else(|| (result.ty(), result.value.clone(), false));
            let layout = if script_err {
                &result.ty.error_layout
            } else {
                &result.ty.layout
            };
            Ok(
                Value::from_entry(vm, ty, layout.as_ref(), value, strings, cancel)?
                    .map(|value| (value, script_err)),
            )
        })
    }
}

/// The verifier's exact result type plus its value; raw scalar bits and GC
/// slots do not cross this boundary. Non-string references can remain opaque.
pub struct EntryValue {
    ty: EntryType,
    value: Returned,
}

impl EntryValue {
    fn result_payload(
        &self,
        vm: &mut Vm,
        include_ok: bool,
    ) -> Result<Option<(&Ty, Returned, bool)>, Fault> {
        let Some(nominal) = core_result(self.ty()) else {
            return Ok(None);
        };
        if !nominal.associated_types.is_empty() {
            return Err(Fault::InvalidAggregateLayout);
        }
        let [ok, err] = nominal.arguments.as_slice() else {
            return Err(Fault::InvalidAggregateLayout);
        };
        let Returned::Ref(root) = &self.value else {
            return Err(Fault::InvalidAggregateLayout);
        };
        let heap = &mut vm.heap;
        let slot = heap.root_slot(root.root())?;
        let mut inline = 0;
        // SAFETY: this result is live in this heap through its checked root.
        // The verified Core layout fixes Ok to ordinal 0 and Err to ordinal 1.
        let (ty, script_err, refs, scalars) = unsafe {
            let (ty, script_err) = match heap.layout_tag(slot)? {
                0 if !include_ok => return Ok(None),
                0 => (ok, false),
                1 => (err, true),
                _ => return Err(Fault::InvalidAggregateLayout),
            };
            (
                ty,
                script_err,
                heap.refs(slot)?,
                heap.value_scalars(slot, &mut inline)?,
            )
        };
        let value = match (SlotBank::for_value(ty), refs, scalars) {
            (SlotBank::Scalar, [], [bits]) => match (ty.kind(), *bits) {
                (TyKind::Builtin(BuiltinType::Unit), 0) => Returned::Unit,
                (TyKind::Builtin(BuiltinType::Unit), _) => {
                    return Err(Fault::InvalidAggregateLayout);
                }
                (_, bits) => Returned::Scalar(bits),
            },
            (SlotBank::Ref, [field], []) => {
                let field = *field;
                // SAFETY: the enclosing root still owns this exact Result field
                // and there is no collection before the separate lease is made.
                let root = unsafe { heap.root(field) }?;
                Returned::Ref(TypedRoot {
                    ty: ty.clone(),
                    root,
                })
            }
            _ => return Err(Fault::InvalidAggregateLayout),
        };
        Ok(Some((ty, value, script_err)))
    }

    /// The exact result type from the verified executable.
    pub fn ty(&self) -> &Ty {
        &self.ty.declared
    }

    /// Decode only an exact scalar type; this does not coerce between types.
    pub fn scalar<T: Scalar>(&self) -> Option<T> {
        if self.ty() != &T::ty() {
            return None;
        }
        match self.value {
            Returned::Unit if T::TYPE == BuiltinType::Unit => T::decode(0),
            Returned::Scalar(bits) if T::TYPE != BuiltinType::Unit => T::decode(bits),
            _ => None,
        }
    }

    /// Keep a returned `String` live independently of this entry value.
    pub fn string_root(&self) -> Option<StringRoot> {
        (self.ty() == &StringRoot::ty()).then(|| StringRoot::read(self.value.clone()))
    }
}

/// A returned canonical Core `Result::Err`, not an execution failure.
pub struct EntryFailure {
    /// The original error payload, with its own lease if heap-backed.
    pub payload: EntryValue,
}

/// The sole host owner of an admitted entry. Cancellation (including on drop)
/// requests retirement through the scheduler; it does not drive the actor.
#[must_use]
pub struct EntryTask {
    handle: TaskHandle,
    ty: EntryType,
    _cancel: Option<CancellationSubscription>,
}

impl EntryTask {
    pub(super) fn debug_handle(&self) -> &TaskHandle {
        &self.handle
    }

    /// Request cooperative cancellation without driving the actor.
    pub fn cancel(&self) {
        self.handle.cancel();
    }

    /// Read the terminal outcome, if one has been published.
    pub fn outcome(&self) -> Option<EntryOutcome> {
        Some(EntryOutcome {
            outcome: self.handle.outcome()?,
            ty: self.ty.clone(),
        })
    }
}

impl Drop for EntryTask {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Detached terminal state. Only the originating actor may resolve its roots.
pub struct EntryOutcome {
    outcome: Arc<TaskOutcome>,
    ty: EntryType,
}

impl EntryOutcome {
    /// Obtain the returned value with its own lease, or inspect the execution failure.
    pub fn result(&self) -> Result<EntryValue, &ExecutionError> {
        let value = self.outcome.as_ref().as_ref()?.clone();
        Ok(EntryValue {
            ty: self.ty.clone(),
            value,
        })
    }
}
