//! Actor-local scheduling. The cross-thread handles publish only cancellation,
//! readiness or rooted results; they never borrow the VM or run script.

pub(in crate::kernel) mod join;

use std::{
    array,
    collections::HashMap,
    sync::{Arc, Mutex, Weak},
    task::{Wake, Waker},
};

use kagari_base::cancellation::{CancellationSubscription, CancellationToken};
#[cfg(test)]
use kagari_bytecode::compact::word::Opcode;
use kagari_exec::exec_types::ConcreteFunctionIdentity;
use kagari_types::{
    language::binding::future_declaration,
    ty::{Ty, TyKind},
};

use self::join::{Branch, JoinGroup};
#[cfg(test)]
use super::{CallFrame, InstructionObserver, scratch::Scratch};
use super::{
    Execution, ExecutionError, Fault, FaultOrigin, Location, PendingAwait, RunOutcome, TypedRoot,
    Value, Vm,
    parking::{ParkedChain, WatchValue},
    scratch::Loan,
    statics::initializer_failure,
};
use crate::kernel::{
    code::CodeLease,
    heap::{GcHeap, GcSlot, roots::Root},
    task::{
        FutureWait, Registration, lock,
        ready::{ReadyQueue, TaskId, Ticket},
    },
};

const MAX_TRANSFERS_PER_SLICE: usize = 32;
const MAX_ACTIVE_TASKS: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::kernel) enum DriveStatus {
    Idle,
    Runnable,
    Waiting,
}

#[derive(Default)]
pub(super) struct TaskRuntime {
    ready: ReadyQueue,
    scope_authority: Arc<()>,
    tasks: HashMap<TaskId, Task>,
    joins: HashMap<TaskId, JoinGroup>,
    selected: Option<TaskId>,
    next_id: TaskId,
}

struct Task {
    phase: Option<Phase>,
    owner: TaskOwner,
    ticket: Arc<Ticket>,
}

enum TaskOwner {
    Host {
        handle: TaskHandle,
        scope: Option<ScopeMembership>,
    },
    Branch(Branch),
}

/// Dropping this scope can request cancellation from any thread. Only its
/// owning actor can explicitly close it and synchronously release active tasks.
pub(in crate::kernel) struct TaskScope {
    actor: Weak<()>,
    closed: CancellationToken,
}

impl Drop for TaskScope {
    fn drop(&mut self) {
        self.closed.cancel();
    }
}

struct ScopeMembership {
    closed: CancellationToken,
    _wake: CancellationSubscription,
}

struct ScopeCancel(Weak<TaskControl>);

impl Wake for ScopeCancel {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        if let Some(control) = self.0.upgrade() {
            TaskHandle(control).cancel();
        }
    }
}

struct ColdFuture {
    slot: GcSlot,
    // Protects the queued Future until its captures have entered Scratch.
    _root: Root,
}

enum Phase {
    Cold(ColdFuture),
    Runnable(ParkedChain),
    Waiting {
        chain: ParkedChain,
        wait: ParkedWait,
    },
}

// A dispatch may unwind before entry transfers the queued captures. Retire the
// reservation before releasing the phase's root, even on that path.
struct Dispatch<'a> {
    phase: Option<Phase>,
    heap: &'a mut GcHeap,
}

impl Drop for Dispatch<'_> {
    fn drop(&mut self) {
        if let Some(phase) = &self.phase {
            phase.retire_queued(self.heap);
        }
    }
}

struct ParkedWait {
    pending: PendingAwait,
    registration: Option<Registration>,
}

impl Drop for ParkedWait {
    fn drop(&mut self) {
        // An abandoned committed wait retires the endpoint only when no peers
        // remain. A completion that already won the race stays cached.
        drop(self.registration.take());
        self.pending.pending.retire();
    }
}

enum SliceOutcome {
    Parked(Phase),
    Terminal(TaskOutcome),
}

pub(in crate::kernel) type TaskOutcome = Result<Value, ExecutionError>;

#[derive(Clone)]
pub(in crate::kernel) struct TaskHandle(Arc<TaskControl>);

/// Host task admission has no script spawn site. This identifies the exact
/// resume body selected when the Future was created without pinning its code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::kernel) struct TaskOrigin {
    pub(in crate::kernel) image_id: u64,
    pub(in crate::kernel) epoch: u64,
    pub(in crate::kernel) callable: Arc<ConcreteFunctionIdentity>,
}

struct TaskControl {
    origin: TaskOrigin,
    token: CancellationToken,
    ticket: Weak<Ticket>,
    publication: Mutex<Option<Arc<TaskOutcome>>>,
    ready: FutureWait,
}

impl TaskHandle {
    fn new(origin: TaskOrigin, ticket: Weak<Ticket>) -> Self {
        Self(Arc::new(TaskControl {
            origin,
            token: CancellationToken::default(),
            ticket,
            publication: Mutex::default(),
            ready: FutureWait::default(),
        }))
    }

    pub(in crate::kernel) fn admission_origin(&self) -> &TaskOrigin {
        &self.0.origin
    }

    /// Cancellation is local to this task. The publication lock orders it
    /// against terminal success even if the dispatch thread has just returned.
    pub(in crate::kernel) fn cancel(&self) {
        {
            let publication = lock(&self.0.publication);
            if publication.is_some() || self.check().is_err() {
                return;
            }
            // The private token has no subscribers. Notify the FIFO ticket
            // only after unlocking: waking it may call a host waker.
            self.0.token.cancel();
        }
        if let Some(ticket) = self.0.ticket.upgrade() {
            ticket.wake();
        }
    }

    /// Reference results share the original root lease, including across GC
    /// and after the scheduler retires the task. Dropping aliases is not cancel.
    pub(in crate::kernel) fn outcome(&self) -> Option<Arc<TaskOutcome>> {
        lock(&self.0.publication).clone()
    }

    pub(in crate::kernel) fn wait(&self) -> FutureWait {
        self.0.ready.clone()
    }

    fn check(&self) -> Result<(), Fault> {
        self.0.token.check().map_err(|_| Fault::Cancelled)
    }

    fn publish(&self, outcome: TaskOutcome) {
        {
            let mut publication = lock(&self.0.publication);
            if publication.is_some() {
                return;
            }
            let outcome = if outcome.is_ok() && self.check().is_err() {
                Err(Fault::Cancelled.into())
            } else {
                outcome
            };
            *publication = Some(Arc::new(outcome));
        }
        self.0.ready.signal();
    }
}

impl TaskRuntime {
    fn admit(
        &mut self,
        future: ColdFuture,
        origin: TaskOrigin,
        scope: Option<&TaskScope>,
    ) -> Result<TaskHandle, Fault> {
        let ([id], [ticket]) = self.admit_batch::<1>()?;
        let handle = TaskHandle::new(origin, Arc::downgrade(&ticket));
        let scope = scope.map(|scope| ScopeMembership {
            closed: scope.closed.clone(),
            _wake: scope
                .closed
                .subscribe(Waker::from(Arc::new(ScopeCancel(Arc::downgrade(
                    &handle.0,
                ))))),
        });

        self.tasks.insert(
            id,
            Task {
                phase: Some(Phase::Cold(future)),
                owner: TaskOwner::Host {
                    handle: handle.clone(),
                    scope,
                },
                ticket,
            },
        );
        Ok(handle)
    }

    fn admit_batch<const N: usize>(&mut self) -> Result<([TaskId; N], [Arc<Ticket>; N]), Fault> {
        if N > MAX_ACTIVE_TASKS - self.tasks.len() {
            return Err(Fault::AllocationFailure);
        }
        let next = self
            .next_id
            .checked_add(N as TaskId)
            .ok_or(Fault::AllocationFailure)?;
        self.tasks
            .try_reserve(N)
            .map_err(|_| Fault::AllocationFailure)?;
        let ids = array::from_fn(|index| self.next_id + index as TaskId);
        let tickets = self.ready.admit_batch(ids)?;
        self.next_id = next;
        Ok((ids, tickets))
    }

    fn open_scope(&self) -> TaskScope {
        TaskScope {
            actor: Arc::downgrade(&self.scope_authority),
            closed: CancellationToken::default(),
        }
    }

    fn validate_scope(&self, scope: &TaskScope) -> Result<(), Fault> {
        if !scope.actor.ptr_eq(&Arc::downgrade(&self.scope_authority)) {
            return Err(Fault::InvalidEntry);
        }
        Ok(())
    }

    fn close_scope(&mut self, scope: &TaskScope, heap: &mut GcHeap) -> Result<(), Fault> {
        self.validate_scope(scope)?;
        scope.closed.cancel();
        self.tasks.retain(|&id, task| {
            if !matches!(&task.owner, TaskOwner::Host { scope: Some(owner), .. }
                if owner.closed == scope.closed)
            {
                return true;
            }
            if self.selected == Some(id) {
                self.selected = None;
            }
            let location = task.phase.as_ref().and_then(Phase::location);
            task.finish(
                heap,
                Err(ExecutionError {
                    fault: Fault::Cancelled,
                    location,
                }),
            );
            false
        });
        Ok(())
    }

    fn select(&mut self, budget: &mut usize) -> Option<TaskId> {
        debug_assert!(*budget > 0);
        if let Some(selected) = self.selected.take() {
            return Some(selected);
        }
        let id = self.ready.pop()?;
        *budget -= 1;
        if *budget == 0 {
            // The switch was paid for, but no script transfer was granted.
            // Save just the ticket; a stream of one-unit drives still progresses.
            self.selected = Some(id);
            return None;
        }
        Some(id)
    }

    fn status(&self) -> DriveStatus {
        if self.selected.is_some() || self.ready.has_ready() {
            DriveStatus::Runnable
        } else if self.tasks.is_empty() {
            DriveStatus::Idle
        } else {
            DriveStatus::Waiting
        }
    }
}

impl Drop for TaskRuntime {
    fn drop(&mut self) {
        self.ready.close();
        // Detach all branch waits before publishing abandonment of their owners.
        self.tasks.clear();
        for (_, group) in self.joins.drain() {
            group.cancel_on_drop();
        }
    }
}

impl Vm {
    /// Reserve a same-actor cold Future for this task without executing script.
    /// Other aliases cannot claim it while it is queued.
    pub(in crate::kernel) fn start_task(
        &mut self,
        future: &TypedRoot,
    ) -> Result<TaskHandle, Fault> {
        self.admit_task(future, None)
    }

    pub(in crate::kernel) fn open_task_scope(&mut self) -> TaskScope {
        self.tasks.get_or_insert_with(Box::default).open_scope()
    }

    pub(in crate::kernel) fn start_scoped_task(
        &mut self,
        scope: &TaskScope,
        future: &TypedRoot,
    ) -> Result<TaskHandle, Fault> {
        self.tasks
            .as_ref()
            .ok_or(Fault::InvalidEntry)?
            .validate_scope(scope)?;
        scope.closed.check().map_err(|_| Fault::Cancelled)?;
        self.admit_task(future, Some(scope))
    }

    /// Cancel only the scope's active tasks, releasing parked state without a
    /// VM dispatch. Closed scopes cannot admit new tasks. Cached outcomes of
    /// already-retired tasks are owned by their handles, not by this scope.
    pub(in crate::kernel) fn close_task_scope(&mut self, scope: &TaskScope) -> Result<(), Fault> {
        self.tasks
            .as_mut()
            .ok_or(Fault::InvalidEntry)?
            .close_scope(scope, &mut self.heap)
    }

    /// Observe a saved local without restoring the stack or running bytecode.
    /// Depth zero is the innermost frame. An inactive/foreign handle is unavailable.
    pub(in crate::kernel) fn watch_parked(
        &mut self,
        handle: &TaskHandle,
        depth: usize,
        name: &str,
    ) -> Result<WatchValue, Fault> {
        let chain = self.tasks.as_ref().and_then(|runtime| {
            let task = runtime.tasks.values().find(|task| {
                matches!(&task.owner, TaskOwner::Host { handle: owner, .. }
                    if Arc::ptr_eq(&owner.0, &handle.0))
            })?;
            match task.phase.as_ref()? {
                Phase::Runnable(chain) | Phase::Waiting { chain, .. } => Some(chain),
                Phase::Cold(_) => None,
            }
        });
        match chain {
            Some(chain) => chain.watch(&mut self.heap, depth, name),
            None => Ok(WatchValue::Unavailable),
        }
    }

    fn admit_task(
        &mut self,
        future: &TypedRoot,
        scope: Option<&TaskScope>,
    ) -> Result<TaskHandle, Fault> {
        let (future, origin) = ColdFuture::prepare(&self.heap, future)?;
        let slot = future.slot;
        let handle = self
            .tasks
            .get_or_insert_with(Box::default)
            .admit(future, origin, scope)?;
        // SAFETY: the scheduler now owns the prepared root, and the actor ran
        // no intervening operation that could change the Future's admission.
        unsafe { ColdFuture::commit(&mut self.heap, slot) };
        Ok(handle)
    }

    /// Request a host wake if a waiting task becomes runnable. Register after
    /// `Waiting`, before sleeping; readiness is rechecked during registration.
    pub(in crate::kernel) fn set_task_waker(&mut self, waker: Waker) {
        if let Some(tasks) = &self.tasks {
            tasks.ready.set_waker(waker);
        }
    }

    /// Charge each dispatch and share the remaining transfer budget with the
    /// interpreter. At most one small grant goes to a task before FIFO rotation.
    /// A dispatch using the last unit reserves that turn for the next drive
    /// without running script. Non-yielding initializers may overrun.
    pub(in crate::kernel) fn drive_bounded(
        &mut self,
        mut budget: usize,
    ) -> Result<DriveStatus, Fault> {
        let Some(tasks) = &self.tasks else {
            return Ok(DriveStatus::Idle);
        };
        let status = tasks.status();
        if budget == 0 || status != DriveStatus::Runnable {
            return Ok(status);
        }
        self.adopt()?;
        while budget != 0 {
            let tasks = self.tasks.as_mut().expect("initialized scheduler");
            let Some(id) = tasks.select(&mut budget) else {
                break;
            };
            let mut task = tasks.tasks.remove(&id).expect("ready task has an owner");

            let grant = budget.min(MAX_TRANSFERS_PER_SLICE);
            let mut transfers = Some(grant);
            let slice = match &task.owner {
                TaskOwner::Branch(branch) => branch.address.run(self, &mut task, &mut transfers),
                TaskOwner::Host { .. } => task.run(
                    self,
                    &mut transfers,
                    #[cfg(test)]
                    None::<&mut InstructionObserver<'_>>,
                ),
            };
            match slice {
                SliceOutcome::Parked(phase) => {
                    let runnable = matches!(phase, Phase::Runnable(_));
                    let ticket = task.ticket.clone();
                    task.phase = Some(phase);
                    self.tasks
                        .as_mut()
                        .expect("initialized scheduler")
                        .tasks
                        .insert(id, task);
                    ticket.park(runnable);
                }
                SliceOutcome::Terminal(outcome) => match &task.owner {
                    TaskOwner::Host { .. } => task.finish(&mut self.heap, outcome),
                    TaskOwner::Branch(branch) => {
                        let address = branch.address;
                        task.retire(&mut self.heap);
                        self.tasks
                            .as_mut()
                            .expect("initialized scheduler")
                            .finish_branch(&mut self.heap, address, outcome);
                    }
                },
            }
            budget -= grant - transfers.expect("bounded execution grant");
        }
        Ok(self.tasks.as_ref().expect("initialized scheduler").status())
    }
}

impl Task {
    fn run(
        &mut self,
        vm: &mut Vm,
        budget: &mut Option<usize>,
        #[cfg(test)] mut observe: Option<impl FnMut(&mut GcHeap, &mut Scratch, CallFrame, Opcode)>,
    ) -> SliceOutcome {
        let mut dispatch = Dispatch {
            phase: self.phase.take(),
            heap: &mut vm.heap,
        };
        let phase = dispatch
            .phase
            .as_ref()
            .expect("task dispatched once per slice");
        if let Err(fault) = self.check() {
            return SliceOutcome::Terminal(Err(ExecutionError {
                fault,
                location: phase.location(),
            }));
        }
        let (banks, frames, images) = match phase.requirements(dispatch.heap, &vm.active.code) {
            Ok(requirements) => requirements,
            Err(fault) => return SliceOutcome::Terminal(Err(fault.into())),
        };
        let mut loan = Loan::take_chain(vm.limits.bytes, banks, frames, images);
        let mut execution = Execution {
            image: &vm.active,
            scratch: loan.scratch(),
            heap: &mut *dispatch.heap,
            statics: &mut vm.statics,
            host: vm.host.as_mut().map(|host| host.access()),
            limits: vm.limits,
            cancel: self.cancel_token(),
            #[cfg(test)]
            before_instruction: observe
                .as_mut()
                .map(|observe| observe as &mut InstructionObserver<'_>),
        };
        let mut origin = FaultOrigin::Instruction;
        if let Err(fault) = self.resume(&mut execution, phase) {
            return SliceOutcome::Terminal(Err(execution_error(
                &mut execution,
                fault,
                origin,
                phase.location(),
            )));
        }
        // Stack edges have a running owner again. In particular, remove the
        // wait subscription before executing any further bytecode.
        drop(dispatch.phase.take());
        let next = match execution.drive_loop(&mut origin, budget) {
            Ok(RunOutcome::Complete(value)) => return SliceOutcome::Terminal(Ok(value)),
            Ok(RunOutcome::Waiting(pending)) => self.wait(&mut execution, pending),
            Ok(RunOutcome::Yielded) => {
                ParkedChain::capture(&mut execution, None).map(Phase::Runnable)
            }
            Err(fault) => {
                return SliceOutcome::Terminal(Err(execution_error(
                    &mut execution,
                    fault,
                    origin,
                    None,
                )));
            }
        };
        match next {
            Ok(phase) => SliceOutcome::Parked(phase),
            Err(fault) => SliceOutcome::Terminal(Err(execution_error(
                &mut execution,
                fault,
                FaultOrigin::Instruction,
                None,
            ))),
        }
    }

    fn resume(&self, execution: &mut Execution<'_>, phase: &Phase) -> Result<(), Fault> {
        match phase {
            Phase::Cold(future) => execution.enter_future(future.slot),
            Phase::Runnable(chain) => {
                chain.restore(execution)?;
                self.check()
            }
            Phase::Waiting { chain, wait } => {
                chain.restore(execution)?;
                self.check()?;
                // Do not re-run Await. The producer stores Rust-owned data
                // before waking us; only this resumed actor materializes it.
                execution.resume_await(&wait.pending)
            }
        }
    }

    fn wait(&self, execution: &mut Execution<'_>, pending: PendingAwait) -> Result<Phase, Fault> {
        let registered = ParkedChain::capture(execution, Some(pending.future)).and_then(|chain| {
            // Registration is the last fallible park operation. A raced signal
            // stays latched until Waiting is installed and Scratch is released.
            Ok((chain, pending.wait.register(&self.ticket)?))
        });
        let (chain, registration) = match registered {
            Ok(value) => value,
            Err(error) => {
                pending.pending.retire();
                return Err(error);
            }
        };
        Ok(Phase::Waiting {
            chain,
            wait: ParkedWait {
                pending,
                registration: Some(registration),
            },
        })
    }

    fn cancel_token(&self) -> &CancellationToken {
        match &self.owner {
            TaskOwner::Host { handle, .. } => &handle.0.token,
            TaskOwner::Branch(branch) => &branch.cancel,
        }
    }

    fn check(&self) -> Result<(), Fault> {
        self.cancel_token().check().map_err(|_| Fault::Cancelled)
    }

    fn retire(&mut self, heap: &mut GcHeap) {
        if let Some(phase) = self.phase.take() {
            phase.retire_queued(heap);
        }
        self.ticket.retire();
    }

    fn finish(&mut self, heap: &mut GcHeap, outcome: TaskOutcome) {
        self.retire(heap);
        let TaskOwner::Host { handle, .. } = &self.owner else {
            unreachable!("branch completion belongs to its group");
        };
        handle.publish(outcome);
    }
}

impl Drop for Task {
    fn drop(&mut self) {
        // Explicit close and dispatch own the heap-dependent retirement. Any
        // remaining queue entries here are being dropped with the whole VM.
        self.phase = None;
        self.ticket.retire();
        if let TaskOwner::Host { handle, .. } = &self.owner {
            handle.publish(Err(Fault::Cancelled.into()));
        }
    }
}

impl ColdFuture {
    fn prepare(heap: &GcHeap, future: &TypedRoot) -> Result<(Self, TaskOrigin), Fault> {
        let output = future_output(future.ty()).ok_or(Fault::InvalidEntry)?;
        let slot = heap.root_slot(future.root())?;
        // SAFETY: the supplied root has just been resolved in this heap.
        let (lease, body) = unsafe { heap.script_future(slot) }.ok_or(Fault::InvalidEntry)?;
        let body = lease.body(body).ok_or(Fault::InvalidEntry)?;
        if &body.signature.result != output {
            return Err(Fault::InvalidEntry);
        }
        let origin = TaskOrigin {
            image_id: lease.image_id(),
            epoch: lease.epoch(),
            callable: body.identity.clone(),
        };
        Ok((
            Self {
                slot,
                _root: future.root().clone(),
            },
            origin,
        ))
    }

    /// The caller owns a prepared root and has not allowed an intervening claim.
    unsafe fn commit(heap: &mut GcHeap, slot: GcSlot) {
        // SAFETY: the caller established the state and liveness of this operand.
        assert!(
            unsafe { heap.reserve_script_future(slot) },
            "prepared Future changed before commit"
        );
    }

    fn requirements(
        &self,
        heap: &GcHeap,
        current: &Arc<CodeLease>,
    ) -> Result<([usize; 2], usize, usize), Fault> {
        // SAFETY: the queued Future remains rooted in this heap.
        let (lease, body) =
            unsafe { heap.queued_script_future(self.slot) }.ok_or(Fault::FutureClaimed)?;
        let body = lease.body(body).expect("validated cold body");
        let banks = [
            body.total_refs + body.max_out_refs,
            body.total_scalars + body.max_out_scalars,
        ];
        Ok((banks, 1, usize::from(!Arc::ptr_eq(current, &lease))))
    }
}

impl Phase {
    fn requirements(
        &self,
        heap: &GcHeap,
        current: &Arc<CodeLease>,
    ) -> Result<([usize; 2], usize, usize), Fault> {
        match self {
            Self::Cold(future) => future.requirements(heap, current),
            Self::Runnable(chain) | Self::Waiting { chain, .. } => Ok(chain.requirements(current)),
        }
    }

    fn retire_queued(&self, heap: &mut GcHeap) {
        if let Self::Cold(future) = self {
            // SAFETY: this task still owns the same-heap root and its exclusive
            // reservation. On failed entry, an already-committed claim is a no-op.
            unsafe { heap.claim_script_future(future.slot) };
        }
    }

    fn location(&self) -> Option<Location> {
        match self {
            Self::Cold(_) => None,
            Self::Runnable(chain) | Self::Waiting { chain, .. } => Some(chain.location()),
        }
    }
}

fn execution_error(
    execution: &mut Execution<'_>,
    fault: Fault,
    origin: FaultOrigin,
    fallback: Option<Location>,
) -> ExecutionError {
    let location = execution.location(origin).or(fallback);
    execution.fail_initializers(|| initializer_failure(&fault, location.clone()));
    ExecutionError { fault, location }
}

fn future_output(ty: &Ty) -> Option<&Ty> {
    match ty.kind() {
        TyKind::NativeObject(nominal)
            if nominal.declaration == future_declaration()
                && nominal.associated_types.is_empty() =>
        {
            let [output] = nominal.arguments.as_slice() else {
                return None;
            };
            Some(output)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests;
