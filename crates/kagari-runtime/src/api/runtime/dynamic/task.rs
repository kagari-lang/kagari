//! Dynamic Future factories use the same actor driver as typed submissions.

use std::{fmt, sync::Arc};

use kagari_base::cancellation::CancellationToken;

use crate::{
    code::reflection::ReflectedStruct,
    heap::roots::Root,
    vm::{
        ExecutionError, Fault, Value as Returned,
        driver::{TaskHandle, TaskOutput},
    },
};

use super::{Func, Runtime, StringOutput, ValType, Value};

/// An admitted invocation. Dropping the handle does not cancel the task.
pub struct DynamicTask {
    handle: TaskHandle,
    // The Future's existing lease proves ownership even before publication or
    // for scalar results. Claiming the Future releases its captures and body.
    owner: Root,
    result: ValType,
    layout: Option<Arc<ReflectedStruct>>,
}

impl fmt::Debug for DynamicTask {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DynamicTask")
            .field("result", &self.result)
            .finish_non_exhaustive()
    }
}

impl DynamicTask {
    /// Check for terminal success or failure without driving the actor.
    pub fn is_ready(&self) -> bool {
        self.handle.outcome().is_some()
    }

    /// Request cooperative cancellation. Drive the actor to retire the task.
    pub fn cancel(&self) {
        self.handle.cancel();
    }
}

impl Runtime {
    /// Run the factory once and admit its cold Future. The token covers only
    /// factory execution and admission; use [`DynamicTask::cancel`] thereafter.
    pub fn submit_dynamic_with_cancel(
        &mut self,
        function: &Func,
        args: &[Value],
        cancel: &CancellationToken,
    ) -> Result<DynamicTask, ExecutionError> {
        if !function.is_async() {
            return Err(Fault::InvalidHandle.into());
        }
        self.with_execution_cancel(cancel, |vm, cancel| {
            let Returned::Ref(future) = function.invoke(vm, args, cancel)? else {
                return Err(Fault::InvalidEntry.into());
            };
            cancel.check().map_err(|_| Fault::Cancelled)?;
            Ok(DynamicTask {
                handle: vm.admit_task(&future, None, TaskOutput::Actor)?,
                owner: future.root,
                result: function.result.clone(),
                layout: function.layout.clone(),
            })
        })
    }

    /// Read a cached result on its owning actor, or `None` while pending.
    /// Each read revalidates Host authority and keeps references, including strings, rooted.
    pub fn read_dynamic_task(
        &mut self,
        task: &DynamicTask,
    ) -> Result<Option<Value>, ExecutionError> {
        self.vm.heap.root_slot(&task.owner).map_err(Fault::from)?;
        let Some(outcome) = task.handle.outcome() else {
            return Ok(None);
        };
        let value = outcome.as_ref().clone()?;
        self.with_execution_cancel(&CancellationToken::default(), |vm, cancel| {
            vm.admit(cancel)?;
            Ok(Some(Value::decode(
                vm,
                &task.result,
                task.layout.as_ref(),
                value,
                StringOutput::Rooted,
                cancel,
            )?))
        })
    }
}
