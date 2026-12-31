//! Actor-side ownership of scope-admitted script Task values.

use std::{
    sync::{Arc, Weak},
    task::{Wake, Waker},
};

use kagari_base::cancellation::CancellationToken;
use kagari_exec::abi::representation::SlotBank;
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

use crate::{
    heap::{GcError, GcHeap, GcSlot, roots::Root},
    task::{
        ready::{TaskId, Ticket},
        scope::{ScopeCapability, SpawnError, scope_type},
        script::{ScriptTask, TaskResult},
    },
    vm::{
        Execution, Fault, Location, TypedRoot, Value, Vm, async_failure::TaskCancellation,
        poll_heap, valid_scalar,
    },
};

use super::{
    MAX_ACTIVE_TASKS, Phase, ScopeMembership, Task, TaskOrigin, TaskOutcome, TaskOwner,
    TaskRuntime, TaskScope,
    events::{TaskEvents, TaskFailureEvent},
    input::FutureInput,
    join::{Parent, owned::ColdPair},
};

struct ScopeWake {
    state: Weak<ScriptTask>,
    ticket: Weak<Ticket>,
}

impl Wake for ScopeWake {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        if let Some(state) = self.state.upgrade() {
            state.request_cancel(TaskCancellation::ScopeClose);
        }
        if let Some(ticket) = self.ticket.upgrade() {
            ticket.wake();
        }
    }
}

impl Vm {
    /// Root the exact scope capability for script ingress without extending
    /// the lifetime of the owner or allowing access from another actor.
    pub(crate) fn task_scope_root(&mut self, scope: &TaskScope) -> Result<TypedRoot, Fault> {
        self.tasks
            .as_ref()
            .ok_or(Fault::InvalidEntry)?
            .validate_scope(scope)?;
        let upcoming = self.heap.upcoming_tail_bytes(0, 0)?;
        // SAFETY: this exclusive actor entry has no running banks. All task,
        // static and externally visible values have registered roots.
        unsafe { poll_heap(&mut self.heap, &[], upcoming) }?;
        let slot = self.heap.alloc_task_scope(scope.capability())?;
        // SAFETY: the capability was freshly allocated in this actor.
        let root = unsafe { self.heap.root(slot) }?;
        Ok(TypedRoot {
            ty: scope_type(),
            root,
        })
    }
}

impl Execution<'_> {
    pub(crate) fn spawn_script_task(
        &mut self,
        [scope, future]: [GcSlot; 2],
        output: &Ty,
    ) -> Result<Result<Root, SpawnError>, Fault> {
        self.check_cancel()?;
        if self.in_static_initializer() {
            return Err(Fault::SuspensionUnavailable);
        }
        let scope = self
            .heap
            .task_scope_capability(scope)
            .ok_or(Fault::InvalidEntry)?
            .clone();
        let runtime = self.tasks.as_deref().ok_or(Fault::InvalidEntry)?;
        runtime.validate_scope_actor(&scope.actor)?;
        // SAFETY: the verified outgoing Future is still rooted in Scratch.
        let future = FutureInput::validate(self.heap, future, output)?;
        if scope.closed.check().is_err() {
            return Ok(Err(SpawnError::ScopeClosed));
        }
        if let FutureInput::Script(slot) | FutureInput::Pair(slot, _) = future {
            // SAFETY: validation authenticated the live Future in this heap.
            self.check_parkable(unsafe { self.heap.refs(slot) }?, false)?;
        }
        let site = self
            .scratch
            .frames
            .last()
            .map(|&frame| Location::frame(self.resolved(frame), frame));
        let runtime = self.tasks.as_deref().expect("validated scope runtime");
        if runtime.ready.is_closed() {
            return Ok(Err(SpawnError::DispatchUnavailable));
        }
        if runtime.ready.active_count() >= MAX_ACTIVE_TASKS {
            return Ok(Err(SpawnError::CapacityExceeded));
        }
        let task_refs = usize::from(SlotBank::for_value(output) == SlotBank::Ref);
        let upcoming = self
            .heap
            .upcoming_tail_bytes(task_refs, 0)?
            .checked_add(self.heap.upcoming_tail_bytes(1, 0)?)
            .ok_or(GcError::LayoutOverflow)?;
        // SAFETY: the complete running banks retain the scope and cold Future.
        // Admit Task + Ok as a bounded batch; admission and publication below
        // must not collect between either allocation and its root registration.
        unsafe { self.poll_heap(upcoming) }?;
        let runtime = self.tasks.as_deref_mut().expect("validated scope runtime");
        runtime.admit_script(
            self.heap,
            future,
            ScriptAdmission {
                scope: &scope,
                output,
                cancel: self.cancel,
                site,
            },
            |heap, task| {
                // SAFETY: the batch is admitted and `admit_script` roots the
                // fresh Task before preparing Ok; no operation here collects.
                let result = unsafe { heap.alloc(0, &[task], &[]) }?;
                // SAFETY: no safepoint since the result allocation.
                Ok(unsafe { heap.root(result) }?)
            },
        )
    }

    pub(crate) fn cancel_script_task(&mut self, task: GcSlot) -> Result<(), Fault> {
        let state = self.heap.script_task(task).ok_or(Fault::InvalidEntry)?;
        if !state.is_terminal() {
            let runtime = self.tasks.as_deref().ok_or(Fault::InvalidEntry)?;
            state.request_cancel(TaskCancellation::Explicit);
            if let Some(producer) = runtime.tasks.get(&state.id) {
                producer.ticket.wake_by_ref();
            }
            // A running task may cancel itself; its post-native poll checks
            // this same token without looking up the removed dispatch record.
        }
        Ok(())
    }
}

pub(super) struct ScriptOwner {
    pub(super) scope: ScopeMembership,
    scope_id: u64,
    origin: Option<TaskOrigin>,
    state: Arc<ScriptTask>,
    root: Root,
}

impl ScriptOwner {
    pub(super) fn cancel_token(&self) -> &CancellationToken {
        &self.state.cancel
    }

    pub(super) fn finish(
        &mut self,
        heap: &mut GcHeap,
        outcome: TaskOutcome,
        events: &mut TaskEvents,
    ) {
        let result = outcome.and_then(|value| {
            // Scope cancellation before the terminal commit wins over success.
            self.scope.closed.check().map_err(|_| Fault::Cancelled)?;
            self.cancel_token().check().map_err(|_| Fault::Cancelled)?;
            Ok(self.store(heap, value)?)
        });
        let fallback = self
            .scope
            .closed
            .check()
            .is_err()
            .then_some(TaskCancellation::ScopeClose);
        if let Some(failure) = self.state.publish(result, fallback) {
            events.push(TaskFailureEvent {
                task: self.state.id,
                scope: self.scope_id,
                origin: self.origin.take(),
                site: self.state.spawn_site.clone(),
                failure,
            });
        }
    }

    fn store(&self, heap: &mut GcHeap, value: Value) -> Result<TaskResult, Fault> {
        let output = &self.state.output;
        let unit = matches!(output.kind(), TyKind::Builtin(BuiltinType::Unit));
        match value {
            Value::Unit if unit => Ok(TaskResult::Unit),
            Value::Scalar(bits) if !unit && valid_scalar(output, bits) => {
                Ok(TaskResult::Scalar(bits))
            }
            Value::Ref(value) if value.ty() == output => {
                let handle = heap.root_slot(&self.root)?;
                let result = heap.root_slot(value.root())?;
                // SAFETY: both leases resolved in this heap. The Task has a
                // single traced slot for its exact reference output; no GC or
                // script can run before terminal publication.
                unsafe { heap.set_ref(handle, 0, result) }?;
                Ok(TaskResult::Ref)
            }
            _ => Err(Fault::InvalidEntry),
        }
    }
}

impl Drop for ScriptOwner {
    fn drop(&mut self) {
        self.state.abandon();
    }
}

struct ScriptAdmission<'a> {
    scope: &'a ScopeCapability,
    output: &'a Ty,
    cancel: &'a CancellationToken,
    site: Option<Location>,
}

impl TaskRuntime {
    fn admit_script<R>(
        &mut self,
        heap: &mut GcHeap,
        future: FutureInput,
        admission: ScriptAdmission<'_>,
        prepare_result: impl FnOnce(&mut GcHeap, GcSlot) -> Result<R, Fault>,
    ) -> Result<Result<R, SpawnError>, Fault> {
        let ScriptAdmission {
            scope,
            output,
            cancel,
            site,
        } = admission;
        if self.ready.is_closed() {
            return Ok(Err(SpawnError::DispatchUnavailable));
        }
        if self.ready.active_count() >= MAX_ACTIVE_TASKS {
            return Ok(Err(SpawnError::CapacityExceeded));
        }
        let origin = future.origin(heap);
        let scope_id = scope.id;
        let state = Arc::new(ScriptTask::new(self.next_id, output.clone(), site));
        let slot = heap.alloc_script_task(state.clone())?;
        // SAFETY: both slots are live in this heap; the Future remains cold.
        let (root, future_root) = unsafe { (heap.root(slot)?, heap.root(future.slot())?) };
        let result = prepare_result(heap, slot)?;
        let Ok(([id], [ticket])) = self.admit_batch::<1>() else {
            return Ok(Err(SpawnError::CapacityExceeded));
        };
        debug_assert_eq!(id, state.id);
        let scope = ScopeMembership {
            closed: scope.closed.clone(),
            _wake: scope.closed.subscribe(Waker::from(Arc::new(ScopeWake {
                state: Arc::downgrade(&state),
                ticket: Arc::downgrade(&ticket),
            }))),
        };
        // The actor cannot dispatch this reserved ticket until it leaves this
        // boundary. Roll it back if either cancellation check loses the race.
        if cancel.check().is_err() {
            ticket.retire();
            return Err(Fault::Cancelled);
        }
        if scope.closed.check().is_err() {
            ticket.retire();
            return Ok(Err(SpawnError::ScopeClosed));
        }
        let phase = match future {
            FutureInput::Pair(slot, plan) => {
                let pair = ColdPair::new(slot, future_root, plan);
                match pair.start_queued(
                    heap,
                    self,
                    Parent {
                        ticket: &ticket,
                        cancel: &state.cancel,
                        admission: Some(cancel),
                        scope: Some(&scope.closed),
                        depth: 1,
                    },
                ) {
                    Ok(phase) => phase,
                    Err(fault) => {
                        ticket.retire();
                        return match fault {
                            Fault::AllocationFailure => Ok(Err(SpawnError::CapacityExceeded)),
                            Fault::Cancelled
                                if cancel.check().is_ok() && scope.closed.check().is_err() =>
                            {
                                Ok(Err(SpawnError::ScopeClosed))
                            }
                            _ => Err(fault),
                        };
                    }
                }
            }
            input => {
                // SAFETY: the queue is reserved and the input remains rooted and cold.
                unsafe { input.commit(heap, future_root) }
            }
        };
        self.tasks.insert(
            id,
            Task {
                phase: Some(phase),
                owner: TaskOwner::Script(ScriptOwner {
                    scope,
                    scope_id,
                    origin,
                    state,
                    root,
                }),
                ticket,
            },
        );

        Ok(Ok(result))
    }

    pub(super) fn check_dependency(&self, waiter: TaskId, producer: TaskId) -> Result<(), Fault> {
        // Walk non-owning Task waits and the owning edges to each live pair
        // branch. The running waiter is temporarily absent from `tasks`.
        if producer != waiter && !self.tasks.contains_key(&producer) {
            return Err(Fault::InvalidEntry);
        }
        let mut seen = [0; MAX_ACTIVE_TASKS];
        seen[0] = producer;
        let (mut read, mut end) = (0, 1);
        while read < end {
            let id = seen[read];
            read += 1;
            if id == waiter {
                return Err(Fault::TaskWaitCycle);
            }
            let Some(phase) = self.tasks.get(&id).and_then(|task| task.phase.as_ref()) else {
                continue;
            };
            let mut visit = |next| {
                if (next == waiter || self.tasks.contains_key(&next))
                    && !seen[..end].contains(&next)
                {
                    seen[end] = next;
                    end += 1;
                }
            };
            if let Phase::Waiting { wait, .. } = phase
                && let Some(next) = wait.pending.dependency()
            {
                visit(next);
            }
            if let Some(group) = phase.owned_group().and_then(|id| self.joins.get(&id)) {
                for branch in group.ids {
                    visit(branch);
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod ingress;
