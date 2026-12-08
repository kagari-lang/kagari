//! Structured composition of two verified Futures. Branches
//! share the normal FIFO and transfer budget, but have no host Task handles.

mod fallible;
pub(in crate::kernel) mod owned;

use std::{
    sync::{Arc, Mutex, Weak},
    task::{Wake, Waker},
};

use kagari_base::cancellation::{CancellationSubscription, CancellationToken};

use crate::kernel::{
    heap::{GcHeap, GcSlot, roots::Root},
    task::{
        FutureWait, Registration, lock,
        pair::{PairMode, PairPlan},
        ready::{TaskId, Ticket},
    },
    vm::{ExecutionError, Fault, TypedRoot, Value, Vm, watchdog::Watch},
};

#[cfg(test)]
use crate::kernel::vm::InstructionObserver;

use self::fallible::TryJoin;
#[cfg(test)]
use super::future_output;
use super::{
    SliceOutcome, Task, TaskOutcome, TaskOwner, TaskRuntime, Terminal, input::FutureInput,
};

const MAX_PAIR_DEPTH: usize = 32;

/// Construction retains the operands without claiming or executing either.
/// Admission consumes this composition even if one operand cannot be claimed.
#[cfg(test)]
pub(in crate::kernel) struct ColdJoin([TypedRoot; 2]);

#[cfg(test)]
impl ColdJoin {
    pub(in crate::kernel) fn new(inputs: [&TypedRoot; 2]) -> Self {
        Self(inputs.map(|input| TypedRoot {
            ty: input.ty().clone(),
            root: input.root().clone(),
        }))
    }
}

pub(in crate::kernel) type JoinOutcome = Result<JoinValue, ExecutionError>;

pub(in crate::kernel) enum JoinValue {
    Pair([Value; 2]),
    Result(TypedRoot),
}

enum Policy {
    Join,
    TryJoin(TryJoin),
}

/// The private parent of the pair. Dropping it requests cancellation; cleanup
/// happens on the next actor drive, or when the actor is destroyed.
pub(in crate::kernel) struct JoinHandle(Arc<JoinControl>, TaskId);

struct JoinControl {
    cancel: CancellationToken,
    tickets: [Weak<Ticket>; 2],
    publication: Mutex<Terminal<JoinOutcome>>,
    ready: FutureWait,
}

impl JoinHandle {
    pub(in crate::kernel) fn cancel(&self) {
        self.0.request_cancel();
    }

    #[cfg(test)]
    pub(in crate::kernel) fn outcome(&self) -> Option<Arc<JoinOutcome>> {
        lock(&self.0.publication).outcome.clone()
    }
}

impl Drop for JoinHandle {
    fn drop(&mut self) {
        self.cancel();
    }
}

struct CancelJoin(Weak<JoinControl>);

impl Wake for CancelJoin {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        if let Some(control) = self.0.upgrade() {
            control.request_cancel();
        }
    }
}

impl JoinControl {
    fn request_cancel(&self) {
        let requested = lock(&self.publication).request_cancel();
        if !requested {
            return;
        }
        self.cancel.cancel();
        for ticket in self.tickets.iter().filter_map(Weak::upgrade) {
            ticket.wake();
        }
    }

    fn publish(&self, result: JoinOutcome) {
        {
            let mut publication = lock(&self.publication);
            debug_assert!(
                publication.outcome.is_none(),
                "group publishes only on removal"
            );
            let result = if result.is_ok() && publication.cancel_requested {
                Err(Fault::Cancelled.into())
            } else {
                result
            };
            publication.outcome = Some(Arc::new(result));
        }
        self.ready.signal();
    }
}

pub(super) struct JoinGroup {
    control: Arc<JoinControl>,
    pub(super) ids: [TaskId; 2],
    outputs: [Option<Value>; 2],
    policy: Policy,
    parent_cancel: Option<CancellationSubscription>,
}

pub(super) struct Branch {
    pub(super) address: BranchAddress,
    pub(super) cancel: CancellationToken,
    pub(super) depth: usize,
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
            let tasks = self.vm.tasks.as_mut().expect("active group");
            self.task.retire(&mut self.vm.heap, tasks);
            tasks.cancel_join(&mut self.vm.heap, group);
        }
    }
}

impl BranchAddress {
    pub(super) fn run(
        self,
        vm: &mut Vm,
        task: &mut Task,
        budget: &mut Option<usize>,
        watch: Option<&Watch>,
    ) -> SliceOutcome {
        let mut dispatch = BranchDispatch {
            vm,
            task,
            on_unwind: Some(self.group),
        };
        let slice = dispatch.task.run(
            dispatch.vm,
            budget,
            None,
            watch,
            #[cfg(test)]
            None::<&mut InstructionObserver<'_>>,
        );
        dispatch.on_unwind = None;
        slice
    }
}

#[cfg(test)]
impl Vm {
    /// Activate the private composition. Both operands must be
    /// same-actor, distinct and cold. Admission never executes either branch.
    pub(in crate::kernel) fn start_join(&mut self, join: ColdJoin) -> Result<JoinHandle, Fault> {
        self.start_pair(join, false)
    }

    /// Drive the same private pair, interpreting only canonical Core Results.
    pub(in crate::kernel) fn start_try_join(
        &mut self,
        join: ColdJoin,
    ) -> Result<JoinHandle, Fault> {
        self.start_pair(join, true)
    }

    fn start_pair(&mut self, join: ColdJoin, fallible: bool) -> Result<JoinHandle, Fault> {
        let [left, right] = &join.0;
        let outputs = [
            future_output(left.ty()).ok_or(Fault::InvalidEntry)?,
            future_output(right.ty()).ok_or(Fault::InvalidEntry)?,
        ];
        let mode = if fallible {
            PairMode::TryJoin
        } else {
            PairMode::Join
        };
        let plan = PairPlan::new(outputs, mode).ok_or(Fault::InvalidEntry)?;
        let slots = [
            self.heap.root_slot(left.root())?,
            self.heap.root_slot(right.root())?,
        ];
        let pair =
            PreparedPair::new(&mut self.heap, slots, &plan).map_err(|fault| match fault {
                Fault::FutureClaimed => Fault::InvalidEntry,
                _ => fault,
            })?;
        let (handle, _) =
            self.tasks
                .get_or_insert_with(Box::default)
                .admit_join(&mut self.heap, pair, None)?;
        Ok(handle)
    }
}

struct PreparedPair {
    inputs: [(FutureInput, Root); 2],
    policy: Policy,
}

impl PreparedPair {
    fn new(heap: &mut GcHeap, slots: [GcSlot; 2], plan: &PairPlan) -> Result<Self, Fault> {
        let [left, right] = slots;
        if left == right {
            return Err(Fault::InvalidEntry);
        }
        let mut prepare = |slot, output| {
            let input = FutureInput::validate(heap, slot, output)?;
            // SAFETY: the caller's pair or direct roots hold both inputs.
            Ok::<_, Fault>((input, unsafe { heap.root(slot) }?))
        };
        Ok(Self {
            inputs: [
                prepare(left, &plan.inputs[0])?,
                prepare(right, &plan.inputs[1])?,
            ],
            policy: match plan.mode {
                PairMode::Join => Policy::Join,
                PairMode::TryJoin => Policy::TryJoin(TryJoin::from_plan(plan)),
            },
        })
    }
}

pub(super) struct Parent<'a> {
    pub(super) ticket: &'a Arc<Ticket>,
    pub(super) cancel: &'a CancellationToken,
    // A spawning caller can abort admission but does not own the new execution.
    pub(super) admission: Option<&'a CancellationToken>,
    pub(super) scope: Option<&'a CancellationToken>,
    pub(super) depth: usize,
}

impl TaskRuntime {
    fn admit_join(
        &mut self,
        heap: &mut GcHeap,
        pair: PreparedPair,
        parent: Option<Parent<'_>>,
    ) -> Result<(JoinHandle, Option<Registration>), Fault> {
        let depth = parent.as_ref().map_or(1, |parent| parent.depth);
        if depth > MAX_PAIR_DEPTH {
            return Err(Fault::StackOverflow);
        }
        let ready = FutureWait::default();
        let registration = parent
            .as_ref()
            .map(|parent| ready.register(parent.ticket))
            .transpose()?;
        self.joins
            .try_reserve(1)
            .map_err(|_| Fault::AllocationFailure)?;
        let (ids, tickets) = self.admit_batch::<2>()?;
        let group = ids[0];
        let control = Arc::new(JoinControl {
            cancel: CancellationToken::default(),
            tickets: tickets.each_ref().map(Arc::downgrade),
            publication: Mutex::default(),
            ready,
        });
        // A running branch must observe parent cancellation at its own
        // safepoint, even while the driver cannot dispatch the parent.
        let parent_cancel = parent.as_ref().map(|parent| {
            parent
                .cancel
                .subscribe(Waker::from(Arc::new(CancelJoin(Arc::downgrade(&control)))))
        });
        if let Some(parent) = parent
            && [Some(parent.cancel), parent.admission, parent.scope]
                .into_iter()
                .flatten()
                .any(|token| token.check().is_err())
        {
            for ticket in tickets {
                ticket.retire();
            }
            return Err(Fault::Cancelled);
        }
        self.joins.insert(
            group,
            JoinGroup {
                control: control.clone(),
                ids,
                outputs: [None, None],
                policy: pair.policy,
                parent_cancel,
            },
        );
        for (index, ((input, root), ticket)) in pair.inputs.into_iter().zip(tickets).enumerate() {
            // SAFETY: both operands are distinct and rooted. Every fallible
            // reservation succeeded, and the actor cannot dispatch between claims.
            let phase = unsafe { input.commit(heap, root) };
            self.tasks.insert(
                ids[index],
                Task {
                    phase: Some(phase),
                    owner: TaskOwner::Branch(Branch {
                        address: BranchAddress { group, index },
                        cancel: control.cancel.clone(),
                        depth,
                    }),
                    ticket,
                },
            );
        }
        Ok((JoinHandle(control, group), registration))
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
        if let Some(outcome) = group.accept(heap, address.index, outcome) {
            self.close_join(heap, address.group, outcome);
        }
    }

    pub(super) fn cancel_join(&mut self, heap: &mut GcHeap, group: TaskId) {
        if self.joins.contains_key(&group) {
            self.close_join(heap, group, Err(Fault::Cancelled.into()));
        }
    }

    fn close_join(&mut self, heap: &mut GcHeap, group: TaskId, outcome: JoinOutcome) {
        let JoinGroup {
            control,
            ids,
            outputs,
            parent_cancel,
            ..
        } = self.joins.remove(&group).expect("live group closes once");
        for id in ids {
            if let Some(mut task) = self.tasks.remove(&id) {
                if self.selected == Some(id) {
                    self.selected = None;
                }
                task.retire(heap, self);
            }
        }
        // Parked roots, pending subscriptions and unused prior outputs are gone
        // before a cancelling or failed parent can observe its terminal state.
        drop(outputs);
        drop(parent_cancel);
        control.publish(outcome);
    }
}

impl JoinGroup {
    fn accept(
        &mut self,
        heap: &mut GcHeap,
        index: usize,
        outcome: TaskOutcome,
    ) -> Option<JoinOutcome> {
        let value = match outcome {
            Ok(value) => value,
            Err(error) => return Some(Err(error)),
        };
        if self.control.cancel.check().is_err() {
            return Some(Err(Fault::Cancelled.into()));
        }
        debug_assert!(self.outputs[index].is_none());
        self.outputs[index] = Some(value);
        match &self.policy {
            Policy::Join if self.outputs.iter().all(Option::is_some) => Some(Ok(JoinValue::Pair(
                self.outputs
                    .each_mut()
                    .map(|value| value.take().expect("both results ready")),
            ))),
            Policy::Join => None,
            Policy::TryJoin(policy) => match policy.observe(heap, &self.outputs, index) {
                Ok(output) => output.map(|root| Ok(JoinValue::Result(root))),
                Err(fault) => Some(Err(fault.into())),
            },
        }
    }

    pub(super) fn cancel_on_drop(self) {
        drop(self.outputs);
        drop(self.parent_cancel);
        self.control.publish(Err(Fault::Cancelled.into()));
    }
}
