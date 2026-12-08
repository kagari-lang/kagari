//! Private structured composition of two verified script Futures. Branches
//! share the normal FIFO and transfer budget, but have no host Task handles.

use std::{
    sync::{Arc, Mutex, Weak},
    task::Wake,
};

use kagari_base::cancellation::CancellationToken;

use crate::kernel::{
    heap::GcHeap,
    task::{
        lock,
        ready::{TaskId, Ticket},
    },
    vm::{ExecutionError, Fault, TypedRoot, Value, Vm},
};

#[cfg(test)]
use crate::kernel::vm::InstructionObserver;

use super::{ColdFuture, Phase, SliceOutcome, Task, TaskOutcome, TaskOwner, TaskRuntime};

/// Construction retains the operands without claiming or executing either.
/// Admission consumes this composition even if one operand cannot be claimed.
pub(in crate::kernel) struct ColdJoin([TypedRoot; 2]);

impl ColdJoin {
    pub(in crate::kernel) fn new(inputs: [&TypedRoot; 2]) -> Self {
        Self(inputs.map(|input| TypedRoot {
            ty: input.ty().clone(),
            root: input.root().clone(),
        }))
    }
}

pub(in crate::kernel) type JoinOutcome = Result<[Value; 2], ExecutionError>;

/// The private parent of the pair. Dropping it requests cancellation; cleanup
/// happens on the next actor drive, or when the actor is destroyed.
pub(in crate::kernel) struct JoinHandle(Arc<JoinControl>);

struct JoinControl {
    cancel: CancellationToken,
    tickets: [Weak<Ticket>; 2],
    outcome: Mutex<Option<Arc<JoinOutcome>>>,
}

impl JoinHandle {
    pub(in crate::kernel) fn cancel(&self) {
        {
            let outcome = lock(&self.0.outcome);
            if outcome.is_some() || self.0.cancel.check().is_err() {
                return;
            }
            self.0.cancel.cancel();
        }
        // Only signal scheduling, and never call a host waker under the lock.
        for ticket in self.0.tickets.iter().filter_map(Weak::upgrade) {
            ticket.wake();
        }
    }

    pub(in crate::kernel) fn outcome(&self) -> Option<Arc<JoinOutcome>> {
        lock(&self.0.outcome).clone()
    }
}

impl Drop for JoinHandle {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl JoinControl {
    fn publish(&self, result: JoinOutcome) {
        let mut outcome = lock(&self.outcome);
        debug_assert!(outcome.is_none(), "group publishes only on removal");
        let result = if result.is_ok() && self.cancel.check().is_err() {
            Err(Fault::Cancelled.into())
        } else {
            result
        };
        *outcome = Some(Arc::new(result));
    }
}

pub(super) struct JoinGroup {
    control: Arc<JoinControl>,
    ids: [TaskId; 2],
    outputs: [Option<Value>; 2],
}

pub(super) struct Branch {
    pub(super) address: BranchAddress,
    pub(super) cancel: CancellationToken,
}

#[derive(Clone, Copy)]
pub(super) struct BranchAddress {
    group: TaskId,
    index: usize,
}

// If a Rust unwind leaves the normal dispatch path, Task::run has already
// retired the running continuation. The group must not leave its sibling live.
struct BranchDispatch<'a> {
    vm: &'a mut Vm,
    task: &'a mut Task,
    on_unwind: Option<TaskId>,
}

impl Drop for BranchDispatch<'_> {
    fn drop(&mut self) {
        if let Some(group) = self.on_unwind {
            self.task.retire(&mut self.vm.heap);
            self.vm.tasks.as_mut().expect("active group").close_join(
                &mut self.vm.heap,
                group,
                Err(Fault::Cancelled.into()),
            );
        }
    }
}

impl BranchAddress {
    pub(super) fn run(
        self,
        vm: &mut Vm,
        task: &mut Task,
        budget: &mut Option<usize>,
    ) -> SliceOutcome {
        let mut dispatch = BranchDispatch {
            vm,
            task,
            on_unwind: Some(self.group),
        };
        let slice = dispatch.task.run(
            dispatch.vm,
            budget,
            #[cfg(test)]
            None::<&mut InstructionObserver<'_>>,
        );
        dispatch.on_unwind = None;
        slice
    }
}

impl Vm {
    /// Activate the private composition. Both script-backed operands must be
    /// same-actor, distinct and cold. Admission never executes either branch.
    pub(in crate::kernel) fn start_join(&mut self, join: ColdJoin) -> Result<JoinHandle, Fault> {
        let [left, right] = &join.0;
        let (left, _) = ColdFuture::prepare(&self.heap, left)?;
        let (right, _) = ColdFuture::prepare(&self.heap, right)?;
        if left.slot == right.slot {
            return Err(Fault::InvalidEntry);
        }
        let slots = [left.slot, right.slot];
        let handle = self
            .tasks
            .get_or_insert_with(Box::default)
            .admit_join([left, right])?;
        // SAFETY: both distinct operands were checked and now have scheduler
        // roots. All fallible reservations are complete. No actor operation
        // can observe the first transition before the second commits.
        for slot in slots {
            unsafe { ColdFuture::commit(&mut self.heap, slot) };
        }
        Ok(handle)
    }
}

impl TaskRuntime {
    fn admit_join(&mut self, futures: [ColdFuture; 2]) -> Result<JoinHandle, Fault> {
        self.joins
            .try_reserve(1)
            .map_err(|_| Fault::AllocationFailure)?;
        let (ids, tickets) = self.admit_batch::<2>()?;
        let group = ids[0];
        let control = Arc::new(JoinControl {
            cancel: CancellationToken::default(),
            tickets: tickets.each_ref().map(Arc::downgrade),
            outcome: Mutex::default(),
        });
        self.joins.insert(
            group,
            JoinGroup {
                control: control.clone(),
                ids,
                outputs: [None, None],
            },
        );
        for (index, (future, ticket)) in futures.into_iter().zip(tickets).enumerate() {
            self.tasks.insert(
                ids[index],
                Task {
                    phase: Some(Phase::Cold(future)),
                    owner: TaskOwner::Branch(Branch {
                        address: BranchAddress { group, index },
                        cancel: control.cancel.clone(),
                    }),
                    ticket,
                },
            );
        }
        Ok(JoinHandle(control))
    }

    pub(super) fn finish_branch(
        &mut self,
        heap: &mut GcHeap,
        address: BranchAddress,
        outcome: TaskOutcome,
    ) {
        let group = self
            .joins
            .get_mut(&address.group)
            .expect("branch belongs to live group");
        if let Some(outcome) = group.accept(address.index, outcome) {
            self.close_join(heap, address.group, outcome);
        }
    }

    fn close_join(&mut self, heap: &mut GcHeap, group: TaskId, outcome: JoinOutcome) {
        let JoinGroup {
            control,
            ids,
            outputs,
        } = self.joins.remove(&group).expect("live group closes once");
        for id in ids {
            if let Some(mut task) = self.tasks.remove(&id) {
                if self.selected == Some(id) {
                    self.selected = None;
                }
                task.retire(heap);
            }
        }
        // Parked roots, pending subscriptions and unused prior outputs are gone
        // before a cancelling or failed parent can observe its terminal state.
        drop(outputs);
        control.publish(outcome);
    }
}

impl JoinGroup {
    fn accept(&mut self, index: usize, outcome: TaskOutcome) -> Option<JoinOutcome> {
        let value = match outcome {
            Ok(value) => value,
            Err(error) => return Some(Err(error)),
        };
        if self.control.cancel.check().is_err() {
            return Some(Err(Fault::Cancelled.into()));
        }
        debug_assert!(self.outputs[index].is_none());
        self.outputs[index] = Some(value);
        if self.outputs.iter().all(Option::is_some) {
            Some(Ok(self
                .outputs
                .each_mut()
                .map(|value| value.take().expect("both results ready"))))
        } else {
            None
        }
    }

    pub(super) fn cancel_on_drop(self) {
        drop(self.outputs);
        self.control.publish(Err(Fault::Cancelled.into()));
    }
}
