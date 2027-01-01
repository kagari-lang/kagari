//! Artifact entry execution and its dynamically typed, actor-rooted result.

use std::sync::Arc;

use kagari_base::cancellation::{CancellationSubscription, CancellationToken};
use kagari_exec::abi::representation::SlotBank;

use kagari_types::{
    language::binding::result_declaration,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

use crate::{
    api::value::{Parameter, StringRoot, sealed::ValueType},
    scalar::Scalar,
    vm::{
        ExecutionError, Fault, TypedRoot, Value, Vm,
        driver::{TaskHandle, TaskOutcome},
    },
};

use super::Runtime;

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
        self.read_entry_failure(result).map_err(Into::into)
    }

    fn read_entry_failure(&mut self, result: &EntryValue) -> Result<Option<EntryFailure>, Fault> {
        let TyKind::Enum(nominal) = result.ty().kind() else {
            return Ok(None);
        };
        if nominal.declaration != result_declaration() {
            return Ok(None);
        }
        if !nominal.associated_types.is_empty() {
            return Err(Fault::InvalidAggregateLayout);
        }
        let [_, ty] = nominal.arguments.as_slice() else {
            return Err(Fault::InvalidAggregateLayout);
        };
        let Value::Ref(root) = &result.value else {
            return Err(Fault::InvalidAggregateLayout);
        };
        let heap = &mut self.vm.heap;
        let slot = heap.root_slot(root.root())?;
        let mut inline = 0;
        // SAFETY: this result is live in this heap through its checked root.
        // The verified Core layout fixes Ok to ordinal 0 and Err to ordinal 1.
        let (refs, scalars) = unsafe {
            match heap.layout_tag(slot)? {
                0 => return Ok(None),
                1 => (heap.refs(slot)?, heap.value_scalars(slot, &mut inline)?),
                _ => return Err(Fault::InvalidAggregateLayout),
            }
        };
        let value = match (SlotBank::for_value(ty), refs, scalars) {
            (SlotBank::Scalar, [], [bits]) => match (ty.kind(), *bits) {
                (TyKind::Builtin(BuiltinType::Unit), 0) => Value::Unit,
                (TyKind::Builtin(BuiltinType::Unit), _) => {
                    return Err(Fault::InvalidAggregateLayout);
                }
                (_, bits) => Value::Scalar(bits),
            },
            (SlotBank::Ref, [field], []) => {
                let field = *field;
                // SAFETY: the enclosing root still owns this exact Result field
                // and there is no collection before the separate lease is made.
                let root = unsafe { heap.root(field) }?;
                Value::Ref(TypedRoot {
                    ty: ty.clone(),
                    root,
                })
            }
            _ => return Err(Fault::InvalidAggregateLayout),
        };
        Ok(Some(EntryFailure {
            payload: EntryValue {
                ty: ty.clone(),
                value,
            },
        }))
    }
}

/// The verifier's exact result type plus its value; raw scalar bits and GC
/// slots do not cross this boundary. Non-string references can remain opaque.
pub struct EntryValue {
    ty: Ty,
    value: Value,
}

impl EntryValue {
    /// The exact result type from the verified executable.
    pub fn ty(&self) -> &Ty {
        &self.ty
    }

    /// Decode only an exact scalar type; this does not coerce between types.
    pub fn scalar<T: Scalar>(&self) -> Option<T> {
        if self.ty != T::ty() {
            return None;
        }
        match self.value {
            Value::Unit if T::TYPE == BuiltinType::Unit => T::decode(0),
            Value::Scalar(bits) if T::TYPE != BuiltinType::Unit => T::decode(bits),
            _ => None,
        }
    }

    /// Keep a returned `String` live independently of this entry value.
    pub fn string_root(&self) -> Option<StringRoot> {
        (self.ty == StringRoot::ty()).then(|| StringRoot::read(self.value.clone()))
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
    ty: Ty,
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
    ty: Ty,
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
