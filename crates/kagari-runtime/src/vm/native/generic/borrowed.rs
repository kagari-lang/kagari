//! Provider-facing access to one linked prefix. The receiver never leaves its window.

use std::marker::PhantomData;

use kagari_types::{scalar::BuiltinType, ty::TyKind};

use crate::{
    heap::{
        GcError,
        storage::native::lanes::{LaneEntry, LaneError, LaneKind, LaneValue},
    },
    native::{
        binding::{NativeFault, storage::scalar_kind},
        generic::borrowed::{PreparedBorrow, Projection},
    },
    scalar::Scalar,
    vm::{Execution, Fault, Returned, call::CallHandoff},
};

use super::{
    Brand, GenericCtx, GenericOutput, ValueData, lane_fault, lanes::BoundStorage, type_mismatch,
};

/// A short receiver borrow. No allocation, script invocation or raw heap slot
/// is available. Arguments keep their original zero-based positions.
pub struct BorrowedLane<'a, 'scope, 'vm> {
    access: Access<'a, 'scope, 'vm>,
}

enum Access<'a, 'scope, 'vm> {
    Window {
        execution: &'a mut Execution<'vm>,
        plan: &'a PreparedBorrow,
        bases: [usize; 2],
    },
    Scoped {
        lane: usize,
        cx: &'a mut GenericCtx<'scope, 'vm>,
        owner: BoundStorage<'scope, ()>,
    },
}

/// A checked return value created by this invocation's receiver borrow.
pub struct LaneOutput<'scope>(LaneValue, Brand<'scope>);

impl<'scope> BorrowedLane<'_, 'scope, '_> {
    /// Read the current prefix length. Conflicting access guards still fail.
    #[inline]
    pub fn len(&mut self) -> Result<usize, NativeFault> {
        match &mut self.access {
            Access::Scoped { cx, owner, lane } => cx.len(owner, *lane),
            Access::Window {
                execution,
                plan,
                bases,
            } => {
                let receiver = execution.scratch.refs[bases[0]];
                // SAFETY: the admitted receiver remains live for the complete
                // non-collecting loan. The heap checks the current guard and tag.
                unsafe {
                    execution.heap.read_lane_native::<(), _>(
                        receiver,
                        plan.tag,
                        None,
                        |_, views| views.len(plan.projection.lane),
                    )
                }
                .and_then(|r| r)
                .map_err(lane_fault)
            }
        }
    }

    /// Test the length under the same access rules as [Self::len].
    #[inline]
    pub fn is_empty(&mut self) -> Result<bool, NativeFault> {
        Ok(self.len()? == 0)
    }

    /// Decode an exact scalar argument. Missing positions and type mismatches fail.
    #[inline]
    pub fn scalar_arg<T: Scalar>(&self, index: usize) -> Result<T, NativeFault> {
        match &self.access {
            Access::Scoped { cx, .. } => cx.scalar_arg(index),
            Access::Window {
                execution,
                plan,
                bases,
            } => {
                let offset = index.checked_sub(1).ok_or_else(type_mismatch)?;
                let expected = plan.params.get(offset).ok_or_else(type_mismatch)?;
                if Some(*expected) != scalar_kind(T::TYPE) {
                    return Err(type_mismatch());
                }
                T::decode(execution.scratch.scalars[bases[1] + offset])
                    .ok_or(NativeFault::InvalidScalar)
            }
        }
    }

    /// Return a scalar of the declared result type. No numeric conversion occurs.
    #[inline]
    pub fn scalar<T: Scalar>(&self, value: T) -> Result<LaneOutput<'scope>, NativeFault> {
        let exact = match &self.access {
            Access::Scoped { cx, .. } => {
                matches!(cx.prepared.result.single().ok_or_else(type_mismatch)?.ty.kind(), TyKind::Builtin(actual) if *actual == T::TYPE)
            }
            Access::Window { plan, .. } => Some(plan.result) == scalar_kind(T::TYPE),
        };
        if !exact {
            return Err(type_mismatch());
        }
        let carrier = if T::TYPE == BuiltinType::Unit {
            LaneValue::Unit
        } else {
            LaneValue::Scalar(value.encode())
        };
        Ok(LaneOutput(carrier, PhantomData))
    }

    /// Return a live element of the exact result type. A missing position
    /// returns None. Reference results are protected before publication.
    #[inline]
    pub fn lookup(&mut self, index: usize) -> Result<Option<LaneOutput<'scope>>, NativeFault> {
        match &mut self.access {
            Access::Scoped { cx, owner, lane } => {
                let token = cx.prepared.result.single().ok_or_else(type_mismatch)?.token;
                cx.lookup(owner, *lane, index)?
                    .map(|v| {
                        cx.checked(&v, token)
                            .map(|value| LaneOutput(value, PhantomData))
                    })
                    .transpose()
            }
            Access::Window {
                execution,
                plan,
                bases,
            } => {
                if plan.result != plan.kind {
                    return Err(type_mismatch());
                }
                let receiver = execution.scratch.refs[bases[0]];
                // SAFETY: the live receiver cannot move during this short read.
                let entry = unsafe {
                    execution.heap.read_lane_native::<(), _>(
                        receiver,
                        plan.tag,
                        None,
                        |_, views| {
                            if views.kind(plan.projection.lane)? != plan.kind {
                                return Err(LaneError::InvalidValue);
                            }
                            views.lookup(plan.projection.lane, index)
                        },
                    )
                }
                .and_then(|r| r)
                .map_err(lane_fault)?;
                match entry {
                    Some(LaneEntry::Scalar(bits)) if plan.kind.valid_scalar(bits) => {
                        Ok(Some(LaneOutput(LaneValue::Scalar(bits), PhantomData)))
                    }
                    Some(LaneEntry::Unit) if plan.kind == LaneKind::Unit => {
                        Ok(Some(LaneOutput(LaneValue::Unit, PhantomData)))
                    }
                    Some(_) => Err(NativeFault::InvalidScalar),
                    None => Ok(None),
                }
            }
        }
    }

    /// Replace without changing length or revision, using the exact value of
    /// argument `parameter`. A missing index returns false before Host retention.
    #[inline]
    pub fn replace_from(&mut self, index: usize, parameter: usize) -> Result<bool, NativeFault> {
        match &mut self.access {
            Access::Scoped { cx, owner, lane } => {
                let value = cx.arg(parameter)?;
                cx.replace(owner, *lane, index, &value)
            }
            Access::Window {
                execution,
                plan,
                bases,
            } => {
                let offset = parameter.checked_sub(1).ok_or_else(type_mismatch)?;
                if plan.params.get(offset) != Some(&plan.kind) {
                    return Err(type_mismatch());
                }
                let receiver = execution.scratch.refs[bases[0]];
                let value = LaneValue::Scalar(execution.scratch.scalars[bases[1] + offset]);
                // SAFETY: link excludes reference and unit inputs in this window.
                // Entry checked the scalar before the non-collecting write.
                unsafe {
                    execution.heap.edit_lane_native::<(), _>(
                        receiver,
                        plan.tag,
                        None,
                        |_, mut views| {
                            if views.kind(plan.projection.lane)? != plan.kind {
                                return Err(LaneError::InvalidValue);
                            }
                            views.replace(plan.projection.lane, index, value)
                        },
                    )
                }
                .and_then(|r| r)
                .map_err(lane_fault)
            }
        }
    }
}

impl PreparedBorrow {
    fn admit(&self, execution: &Execution<'_>, [r, s]: [usize; 2]) -> Result<(), NativeFault> {
        if execution.scratch.refs[r].is_null() {
            return Err(GcError::InvalidSlot.into());
        }
        let scalars = &execution.scratch.scalars[s..][..self.params.len()];
        for (&kind, &bits) in self.params.iter().zip(scalars) {
            if !kind.valid_scalar(bits) {
                return Err(NativeFault::InvalidScalar);
            }
        }
        Ok(())
    }
}

impl<'scope> GenericCtx<'scope, '_> {
    pub(crate) fn borrowed(
        &mut self,
        projection: Projection,
    ) -> Result<GenericOutput<'scope>, NativeFault> {
        let value = self.arg(0)?;
        let owner = self.storage_binding::<()>(&value)?;
        let mut lane = BorrowedLane {
            access: Access::Scoped {
                lane: projection.lane,
                cx: self,
                owner,
            },
        };
        let carrier = (projection.call)(&mut lane)?.0;
        let token = self
            .prepared
            .result
            .single()
            .ok_or_else(type_mismatch)?
            .token;
        Ok(GenericOutput::Value(
            self.mint(ValueData { carrier, token }),
        ))
    }
}

impl Execution<'_> {
    pub(in crate::vm::native) fn invoke_borrowed<R>(
        &mut self,
        plan: &PreparedBorrow,
        bases: [usize; 2],
        handoff: Option<CallHandoff>,
        publish: impl FnOnce(&mut Self, Returned) -> Result<R, Fault>,
    ) -> Result<R, Fault> {
        if let Err(error) = plan.admit(self, bases) {
            if let Some(handoff) = handoff {
                handoff.restore(self.scratch);
            }
            return Err(error.into_fault());
        }
        let output = self.check_reentry_failure().and_then(|()| {
            let mut lane = BorrowedLane {
                access: Access::Window {
                    execution: self,
                    plan,
                    bases,
                },
            };
            (plan.projection.call)(&mut lane)
        });
        self.finish_native(handoff)?;
        let returned = match output.map_err(NativeFault::into_fault)?.0 {
            LaneValue::Scalar(bits) => Returned::Scalar(bits),
            LaneValue::Unit => Returned::Unit,
            LaneValue::Ref(_) => return Err(type_mismatch().into_fault()),
        };
        publish(self, returned)
    }
}
