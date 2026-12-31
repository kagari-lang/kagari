//! Drive a transferred external Future as one task without a script frame.

use std::sync::Arc;

use kagari_base::cancellation::CancellationToken;
use kagari_types::{scalar::BuiltinType, ty::Ty};

use crate::{
    native::binding::NativeFault,
    task::{PendingFuture, PendingOutcome, Registration, ready::Ticket},
    vm::{Fault, TypedRoot, Value, Vm},
};

use super::{Phase, SliceOutcome, TaskOutcome};

pub(super) struct Endpoint {
    registration: Option<Registration>,
    pending: PendingFuture,
}

impl Endpoint {
    pub(super) fn new(pending: PendingFuture) -> Self {
        Self {
            registration: None,
            pending,
        }
    }

    pub(super) fn drive(
        mut self,
        vm: &mut Vm,
        cancel: &CancellationToken,
        ticket: &Arc<Ticket>,
        allow_jit: bool,
    ) -> SliceOutcome {
        if cancel.check().is_err() {
            return SliceOutcome::Terminal(Err(Fault::Cancelled.into()));
        }
        match self.pending.poll_outcome(cancel) {
            Ok(Some(outcome)) => {
                return SliceOutcome::Terminal(materialize(
                    vm,
                    cancel,
                    &self.pending,
                    outcome,
                    allow_jit,
                    #[cfg(feature = "debugger")]
                    ticket,
                ));
            }
            Ok(None) => {}
            Err(fault) => return SliceOutcome::Terminal(Err(fault.into())),
        }
        if self.registration.is_none() {
            match self.pending.wait().register(ticket) {
                Ok(registration) => self.registration = Some(registration),
                Err(fault) => return SliceOutcome::Terminal(Err(fault.into())),
            }
        }
        SliceOutcome::Parked(Phase::Endpoint(self))
    }
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        drop(self.registration.take());
        self.pending.retire();
    }
}

fn materialize(
    vm: &mut Vm,
    cancel: &CancellationToken,
    pending: &PendingFuture,
    outcome: PendingOutcome,
    allow_jit: bool,
    #[cfg(feature = "debugger")] ticket: &Ticket,
) -> TaskOutcome {
    match outcome {
        PendingOutcome::Unit => Ok(Value::Unit),
        PendingOutcome::Scalar(bits) => Ok(Value::Scalar(bits)),
        PendingOutcome::Cancelled => Err(Fault::Cancelled.into()),
        PendingOutcome::HostFailure(error) => {
            Err(Fault::from(NativeFault::Host(error.as_ref().clone())).into())
        }
        PendingOutcome::Owned(reply) => vm.with_execution([0, 0], cancel, |execution| {
            // Collection conversion can call script. Preserve the driver's
            // interpreter-only policy for observed drives and AOT images.
            #[cfg(feature = "debugger")]
            if let Some(debugger) = &mut execution.debugger {
                debugger.scheduled(ticket.id());
            }
            if !allow_jit {
                execution.native = None;
            }
            Ok(Value::Ref(
                execution.materialize_pending_owned(pending, reply)?,
            ))
        }),
        PendingOutcome::String(text) => vm.with_execution([0, 0], cancel, |execution| {
            let slot = execution.snapshot_string(&text)?;
            // SAFETY: the new String belongs to the actor; no collection intervenes.
            let root = unsafe { execution.heap.root(slot) }.map_err(Fault::from)?;
            Ok(Value::Ref(TypedRoot {
                ty: Ty::builtin(BuiltinType::String),
                root,
            }))
        }),
    }
}
