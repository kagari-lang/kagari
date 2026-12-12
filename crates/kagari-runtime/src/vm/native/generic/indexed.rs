//! Prefix index operations. References keep the scoped retention protocol.

use crate::{
    heap::storage::native::lanes::{LaneEntry, LaneError, LaneValue},
    native::{
        binding::NativeFault,
        generic::indexed::{IndexOperation, ScalarIndex},
    },
    vm::{Execution, Fault, Returned, call::CallHandoff, valid_scalar},
};

use super::{GenericCtx, GenericOutput, lane_fault, validate_arguments};

impl<'scope> GenericCtx<'scope, '_> {
    pub(crate) fn indexed(
        &mut self,
        operation: IndexOperation,
    ) -> Result<GenericOutput<'scope>, NativeFault> {
        let value = self.arg(0)?;
        let owner = self.bind_storage::<()>(&value, 1)?;
        let bounds = || NativeFault::Failed(operation.bounds_error());
        let index = usize::try_from(self.scalar_arg::<u64>(1)?).map_err(|_| bounds())?;
        let output = match operation {
            IndexOperation::Read(_) => self.lookup(&owner, 0, index)?.ok_or_else(bounds)?,
            IndexOperation::Replace(_) => {
                let value = self.arg(2)?;
                if !self.replace(&owner, 0, index, &value)? {
                    return Err(bounds());
                }
                self.scalar(())?
            }
        };
        Ok(GenericOutput::Value(output))
    }
}

impl Execution<'_> {
    pub(in crate::vm::native) fn invoke_scalar_index<R>(
        &mut self,
        plan: &ScalarIndex,
        bases: [usize; 2],
        handoff: Option<CallHandoff>,
        publish: impl FnOnce(&mut Self, Returned) -> Result<R, Fault>,
    ) -> Result<R, Fault> {
        if let Err(error) = validate_arguments(self, &plan.params, bases) {
            if let Some(handoff) = handoff {
                handoff.restore(self.scratch);
            }
            return Err(error.into_fault());
        }
        let output = self.scalar_index(plan, bases);
        self.finish_native(handoff)?;
        publish(self, output.map_err(NativeFault::into_fault)?)
    }

    fn scalar_index(
        &mut self,
        plan: &ScalarIndex,
        [refs, scalars]: [usize; 2],
    ) -> Result<Returned, NativeFault> {
        self.check_reentry_failure()?;
        let owner = self.scratch.refs[refs];
        let bounds = || NativeFault::Failed(plan.operation.bounds_error());
        let index = usize::try_from(self.scratch.scalars[scalars]).map_err(|_| bounds())?;
        match plan.operation {
            IndexOperation::Read(_) => {
                // SAFETY: the admitted receiver is live in the outgoing window
                // through this non-collecting loan. No guard authority is inherited.
                let value = unsafe {
                    self.heap
                        .read_lane_native::<(), _>(owner, plan.tag, None, |_, views| {
                            if views.kind(0)? != plan.kind {
                                return Err(LaneError::InvalidValue);
                            }
                            views.lookup(0, index)
                        })
                }
                .and_then(|r| r)
                .map_err(lane_fault)?;
                match value {
                    Some(LaneEntry::Scalar(bits)) if valid_scalar(&plan.element, bits) => {
                        Ok(Returned::Scalar(bits))
                    }
                    Some(_) => Err(NativeFault::InvalidScalar),
                    None => Err(bounds()),
                }
            }
            IndexOperation::Replace(_) => {
                let value = LaneValue::Scalar(self.scratch.scalars[scalars + 1]);
                // SAFETY: same live receiver. The checked input is a scalar,
                // so this write cannot install an unrooted edge or invoke the VM.
                let replaced = unsafe {
                    self.heap
                        .edit_lane_native::<(), _>(owner, plan.tag, None, |_, mut views| {
                            if views.kind(0)? != plan.kind {
                                return Err(LaneError::InvalidValue);
                            }
                            views.replace(0, index, value)
                        })
                }
                .and_then(|r| r)
                .map_err(lane_fault)?;
                if !replaced {
                    return Err(bounds());
                }
                Ok(Returned::Unit)
            }
        }
    }
}
