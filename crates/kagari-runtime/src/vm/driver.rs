//! Actor-local scheduling. The cross-thread handles publish only cancellation,
//! readiness or rooted results; they never borrow the VM or run script.

mod endpoint;
pub(crate) mod events;
mod input;
pub(crate) mod join;
mod script;

use std::{
    array,
    collections::HashMap,
    sync::{Arc, Mutex, Weak},
    task::{Wake, Waker},
};

use kagari_base::cancellation::{CancellationSubscription, CancellationToken};
#[cfg(test)]
use kagari_bytecode::word::Opcode;
use kagari_exec::exec_types::ConcreteFunctionIdentity;
use kagari_types::{
    language::binding::future_declaration,
    ty::{Ty, TyKind},
};

use self::{
    endpoint::Endpoint,
    events::TaskEvents,
    join::{
        Branch, JoinGroup, Parent,
        owned::{ColdPair, PairPhase},
    },
    script::ScriptOwner,
};
use super::{
    CallFrame, Execution, ExecutionError, Fault, FaultOrigin, Location, PendingAwait, ResultOwner,
    RunOutcome, TypedRoot, Value, Vm,
    debug::{DebugDispatch, Observer, WatchValue},
    parking::{ParkedChain, ParkedWatch},
    poll_heap,
    scratch::Loan,
    statics::initializer_failure,
    watchdog::{ExecutionCancel, Watch},
};
#[cfg(test)]
use super::{InstructionObserver, scratch::Scratch};
#[cfg(feature = "debugger")]
use crate::debugger::{DebugController, DebugError, DebugRun, ThreadState};
use crate::{
    code::{PreparedFunc, Selection},
    heap::{GcHeap, GcSlot, roots::Root},
    task::{
        FutureWait, Registration, lock,
        ready::{ReadyQueue, TaskId, Ticket},
        scope::ScopeCapability,
    },
};

const MAX_ACTIVE_TASKS: usize = 256;

/// Readiness after a drive; inspect the task itself for its terminal outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DriveStatus {
    /// No active work remains.
    Idle,

    /// More work is ready to drive.
    Runnable,

    /// Work is parked, with nothing currently ready to drive.
    Waiting,
}

#[derive(Default)]
pub(super) struct TaskRuntime {
    ready: ReadyQueue,
    scope_authority: Arc<()>,
    tasks: HashMap<TaskId, Task>,
    joins: HashMap<TaskId, JoinGroup>,
    next_id: TaskId,
    next_scope_id: u64,
    events: TaskEvents,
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
        returned_at: Option<ReturnSite>,
    },
    Script(ScriptOwner),
    Branch(Branch),
}

/// Dropping this scope can request cancellation from any thread. Only its
/// owning actor can explicitly close it and synchronously release active tasks.
pub struct TaskScope {
    actor: Weak<()>,
    closed: CancellationToken,
    id: u64,
}

impl TaskScope {
    fn capability(&self) -> ScopeCapability {
        ScopeCapability {
            actor: self.actor.clone(),
            closed: self.closed.clone(),
            id: self.id,
        }
    }

    /// Number used in detached diagnostics from this actor.
    pub fn id(&self) -> u64 {
        self.id
    }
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

struct CancelTask(Weak<TaskControl>);

impl Wake for CancelTask {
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

// Cancellation can win after Return but before terminal publication.
// Keep the exact location available without materializing a successful trace.
struct ReturnSite {
    lease: Selection,
    frame: CallFrame,
}

impl ReturnSite {
    fn location(&self) -> Location {
        Location::frame(self.lease.resolved(), self.frame)
    }
}

enum Phase {
    Entry(Selection),
    Cold(ColdFuture),
    Endpoint(Endpoint),
    Pair(PairPhase),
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
    runtime: Option<&'a mut TaskRuntime>,
}

impl Drop for Dispatch<'_> {
    fn drop(&mut self) {
        if let Some(phase) = &self.phase {
            phase.retire(self.heap, self.runtime.as_deref_mut());
        }
    }
}

struct ParkedWait {
    // Detach first: external Futures may retire their endpoint when the last
    // registration is gone. A script Task wait never retires its producer.
    _registration: Option<Registration>,
    pending: PendingAwait,
    #[cfg(feature = "debugger")]
    debug: Option<Box<DebugRun>>,
}

enum SliceOutcome {
    Parked(Phase),
    Terminal(TaskOutcome),
}

pub(crate) type TaskOutcome = Result<Value, ExecutionError>;

#[derive(Clone)]
pub(crate) struct TaskHandle(Arc<TaskControl>);

/// The exact callable selected at admission, independent of the script spawn
/// site. Holding this identity does not pin executable code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskOrigin {
    pub image_id: u64,
    pub epoch: u64,
    pub callable: Arc<ConcreteFunctionIdentity>,
}

impl TaskOrigin {
    pub(super) fn from_body(body: &PreparedFunc) -> Self {
        let version = &body.symbols;
        Self {
            image_id: version.image.image_id,
            epoch: version.image.epoch,
            callable: Arc::clone(&version.function),
        }
    }
}

struct TaskControl {
    origin: TaskOrigin,
    token: CancellationToken,
    ticket: Weak<Ticket>,
    publication: Mutex<Terminal<TaskOutcome>>,
    ready: FutureWait,
}

struct Terminal<T> {
    outcome: Option<Arc<T>>,
    cancel_requested: bool,
}

impl<T> Default for Terminal<T> {
    fn default() -> Self {
        Self {
            outcome: None,
            cancel_requested: false,
        }
    }
}

impl<T> Terminal<T> {
    fn request_cancel(&mut self) -> bool {
        if self.outcome.is_some() || self.cancel_requested {
            return false;
        }
        self.cancel_requested = true;
        true
    }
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

    pub(crate) fn admission_origin(&self) -> &TaskOrigin {
        &self.0.origin
    }

    pub(super) fn same_task(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// Cancellation is local to this task. The publication lock orders it
    /// against terminal success even if the dispatch thread has just returned.
    pub(crate) fn cancel(&self) {
        let requested = lock(&self.0.publication).request_cancel();
        if !requested {
            return;
        }
        // The token also reaches owned groups; neither their notifications
        // nor this task's ticket may call a host waker under the lock.
        self.0.token.cancel();
        if let Some(ticket) = self.0.ticket.upgrade() {
            ticket.wake();
        }
    }

    /// Reference results share the original root lease, including across GC
    /// and after the scheduler retires the task. Dropping aliases is not cancel.
    pub(crate) fn outcome(&self) -> Option<Arc<TaskOutcome>> {
        lock(&self.0.publication).outcome.clone()
    }

    #[cfg(test)]
    pub(crate) fn wait(&self) -> FutureWait {
        self.0.ready.clone()
    }

    #[cfg(test)]
    fn check(&self) -> Result<(), Fault> {
        self.0.token.check().map_err(|_| Fault::Cancelled)
    }

    pub(crate) fn forward_cancellation(
        &self,
        cancel: &CancellationToken,
    ) -> CancellationSubscription {
        cancel.subscribe(Waker::from(Arc::new(CancelTask(Arc::downgrade(&self.0)))))
    }

    fn publish(&self, outcome: TaskOutcome) {
        self.publish_at(outcome, None);
    }

    fn publish_at(&self, outcome: TaskOutcome, returned_at: Option<&ReturnSite>) {
        {
            let mut publication = lock(&self.0.publication);
            if publication.outcome.is_some() {
                return;
            }
            let outcome = if outcome.is_ok() && publication.cancel_requested {
                Err(ExecutionError::at(
                    Fault::Cancelled,
                    returned_at.map(ReturnSite::location),
                ))
            } else {
                outcome
            };
            publication.outcome = Some(Arc::new(outcome));
        }
        self.0.ready.signal();
    }
}

impl TaskRuntime {
    fn admit(
        &mut self,
        phase: Phase,
        origin: TaskOrigin,
        scope: Option<&TaskScope>,
    ) -> Result<TaskHandle, Fault> {
        self.admit_with(origin, scope, |_, _, _| Ok(phase))
    }

    fn admit_with(
        &mut self,
        origin: TaskOrigin,
        scope: Option<&TaskScope>,
        prepare_phase: impl FnOnce(&mut Self, &Arc<Ticket>, &CancellationToken) -> Result<Phase, Fault>,
    ) -> Result<TaskHandle, Fault> {
        let ([id], [ticket]) = self.admit_batch::<1>()?;
        let handle = TaskHandle::new(origin, Arc::downgrade(&ticket));
        let scope = scope.map(|scope| ScopeMembership {
            closed: scope.closed.clone(),
            _wake: handle.forward_cancellation(&scope.closed),
        });

        let phase = match prepare_phase(self, &ticket, &handle.0.token) {
            Ok(phase) => phase,
            Err(fault) => {
                ticket.retire();
                return Err(fault);
            }
        };
        self.tasks.insert(
            id,
            Task {
                phase: Some(phase),
                owner: TaskOwner::Host {
                    handle: handle.clone(),
                    scope,
                    returned_at: None,
                },
                ticket,
            },
        );
        Ok(handle)
    }

    fn admit_batch<const N: usize>(&mut self) -> Result<([TaskId; N], [Arc<Ticket>; N]), Fault> {
        if N > MAX_ACTIVE_TASKS - self.ready.active_count() {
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

    fn open_scope(&mut self) -> TaskScope {
        let id = self.next_scope_id;
        self.next_scope_id = id.checked_add(1).expect("scope identity space exhausted");
        TaskScope {
            actor: Arc::downgrade(&self.scope_authority),
            closed: CancellationToken::default(),
            id,
        }
    }

    fn validate_scope(&self, scope: &TaskScope) -> Result<(), Fault> {
        self.validate_scope_actor(&scope.actor)
    }

    fn validate_scope_actor(&self, actor: &Weak<()>) -> Result<(), Fault> {
        if !actor.ptr_eq(&Arc::downgrade(&self.scope_authority)) {
            return Err(Fault::InvalidEntry);
        }
        Ok(())
    }

    fn close_scope(&mut self, scope: &TaskScope, heap: &mut GcHeap) -> Result<(), Fault> {
        self.validate_scope(scope)?;
        scope.closed.cancel();
        let mut members = [0; MAX_ACTIVE_TASKS];
        let mut count = 0;
        for (&id, task) in &self.tasks {
            if task.in_scope(scope) {
                members[count] = id;
                count += 1;
            }
        }
        for id in &members[..count] {
            let mut task = self.tasks.remove(id).expect("scope member still active");
            let location = task.phase.as_ref().and_then(Phase::location);
            task.finish(
                heap,
                self,
                Err(ExecutionError::at(Fault::Cancelled, location)),
            );
        }
        Ok(())
    }

    fn status(&self) -> DriveStatus {
        if self.ready.has_ready() {
            DriveStatus::Runnable
        } else if self.tasks.is_empty() {
            DriveStatus::Idle
        } else {
            DriveStatus::Waiting
        }
    }
}

#[cfg(feature = "debugger")]
impl TaskRuntime {
    // The driver removes the executing ticket before lending us to Execution.
    pub(super) fn debug_tasks(&self) -> impl ExactSizeIterator<Item = (TaskId, ThreadState)> + '_ {
        self.tasks.iter().map(|(&id, task)| {
            let state = match task
                .phase
                .as_ref()
                .expect("scheduler owns an inactive task")
            {
                Phase::Entry(_) | Phase::Cold(_) => ThreadState::Cold,
                Phase::Endpoint(_) => ThreadState::Endpoint,
                Phase::Pair(_) => ThreadState::Pair,
                Phase::Waiting { .. } => ThreadState::Waiting,
            };
            (id, state)
        })
    }

    pub(super) fn debug_chain(&self, id: TaskId) -> Option<&ParkedChain> {
        match self.tasks.get(&id)?.phase.as_ref()? {
            Phase::Waiting { chain, .. } => Some(chain),
            _ => None,
        }
    }

    pub(super) fn debug_stack(
        &mut self,
        id: TaskId,
    ) -> Result<Option<(&ParkedChain, &DebugRun)>, DebugError> {
        let phase = self
            .tasks
            .get_mut(&id)
            .and_then(|task| task.phase.as_mut())
            .ok_or(DebugError::Unavailable)?;
        let Phase::Waiting { chain, wait } = phase else {
            return Ok(None);
        };
        // Listening may have started between drives, after this task parked.
        let run = wait.debug.get_or_insert_default();
        run.sync_frames(chain.requirements().1)?;
        Ok(Some((chain, run)))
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
    /// Queue the selected artifact entry without entering script. Its frame will
    /// use the same scheduler and continuation machinery as a Future resume.
    pub(crate) fn start_entry(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<(TaskHandle, Ty), ExecutionError> {
        if self.view.revision.compiled.requires_aot_entry() {
            cancel.check().map_err(|_| Fault::Cancelled)?;
            return Err(Fault::RequiredAotSchedulerEntry.into());
        }
        let function = self.select_entry(cancel)?;
        let resolved = self
            .view
            .revision
            .code
            .resolve_named_body(function)
            .expect("linked entry slot");
        let entry = resolved.capture();
        let body = entry.body.function();
        let ty = body.signature.result.clone();
        let origin = TaskOrigin::from_body(body);
        let handle = self
            .tasks
            .get_or_insert_with(Box::default)
            .admit(Phase::Entry(entry), origin, None)
            .map_err(|fault| ExecutionError::at(fault, Some(Location::entry(resolved))))?;
        Ok((handle, ty))
    }

    /// Reserve a same-actor cold Future for this task without executing script.
    /// Other aliases cannot claim it while it is queued.
    pub(crate) fn start_task(&mut self, future: &TypedRoot) -> Result<TaskHandle, Fault> {
        self.admit_task(future, None)
    }

    pub(crate) fn open_task_scope(&mut self) -> TaskScope {
        self.tasks.get_or_insert_with(Box::default).open_scope()
    }

    pub(crate) fn start_scoped_task(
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
    pub(crate) fn close_task_scope(&mut self, scope: &TaskScope) -> Result<(), Fault> {
        self.tasks
            .as_mut()
            .ok_or(Fault::InvalidEntry)?
            .close_scope(scope, &mut self.heap)
    }

    /// Observe a saved local without restoring the stack or running bytecode.
    /// Depth zero is the innermost frame. An inactive/foreign handle is unavailable.
    pub(crate) fn watch_parked(
        &mut self,
        handle: &TaskHandle,
        depth: usize,
        name: &str,
    ) -> Result<WatchValue, Fault> {
        let Some(chain) = parked_chain(self.tasks.as_deref(), handle) else {
            return Ok(WatchValue::UNAVAILABLE);
        };
        let pack = match chain.prepare_watch(&mut self.heap, depth, name)? {
            ParkedWatch::Ready(value) => return Ok(value),
            ParkedWatch::Pack(pack) => pack,
        };
        // SAFETY: this exclusive actor entry has no running banks. Parked
        // chains, statics and external values all have registered roots.
        unsafe { poll_heap(&mut self.heap, &[], pack.bytes) }?;
        let chain = parked_chain(self.tasks.as_deref(), handle).expect("poll cannot resume a task");
        pack.finish(chain, &mut self.heap)
    }

    pub(crate) fn parked_location(&self, handle: &TaskHandle, depth: usize) -> Option<Location> {
        parked_chain(self.tasks.as_deref(), handle)?.location(depth)
    }

    fn admit_task(
        &mut self,
        future: &TypedRoot,
        scope: Option<&TaskScope>,
    ) -> Result<TaskHandle, Fault> {
        let slot = self.heap.root_slot(future.root())?;
        if let Some((plan, origin)) = self.heap.pair_future(slot) {
            if future_output(future.ty()) != Some(&plan.output) {
                return Err(Fault::InvalidEntry);
            }
            let pair = ColdPair::new(slot, future.root().clone(), plan.clone());
            return self.tasks.get_or_insert_with(Box::default).admit_with(
                origin.clone(),
                scope,
                |runtime, ticket, cancel| {
                    pair.start_queued(
                        &mut self.heap,
                        runtime,
                        Parent {
                            ticket,
                            cancel,
                            admission: None,
                            scope: scope.map(|scope| &scope.closed),
                            depth: 1,
                        },
                    )
                },
            );
        }
        let (future, origin) = ColdFuture::prepare(&self.heap, future)?;
        let handle = self.tasks.get_or_insert_with(Box::default).admit(
            Phase::Cold(future),
            origin,
            scope,
        )?;
        // SAFETY: the scheduler now owns the prepared root, and the actor ran
        // no intervening operation that could change the Future's admission.
        unsafe { ColdFuture::commit(&mut self.heap, slot) };
        Ok(handle)
    }

    /// Request a host wake if a waiting task becomes runnable. Register after
    /// `Waiting`, before sleeping; readiness is rechecked during registration.
    pub(crate) fn set_task_waker(&mut self, waker: Waker) {
        if let Some(tasks) = &self.tasks {
            tasks.ready.set_waker(waker);
        }
    }

    pub(crate) fn clear_task_waker(&mut self) {
        if let Some(tasks) = &self.tasks {
            tasks.ready.clear_waker();
        }
    }

    pub(crate) fn drive_watched(&mut self, watch: Option<&Watch>) -> Result<DriveStatus, Fault> {
        self.drive(None, watch)
    }

    /// Observe host-owned script roots in this drive only. Observation does not
    /// change the FIFO, run code on wake, or add scheduler suspension points.
    pub(crate) fn drive_observed(
        &mut self,
        observer: &mut Observer<'_>,
        watch: Option<&Watch>,
    ) -> Result<DriveStatus, Fault> {
        self.drive(Some(observer), watch)
    }

    /// Drain the ready FIFO until no task is ready. Each dispatch runs to
    /// completion or a real wait; polls remain cancellation/GC checkpoints,
    /// not scheduler yields.
    fn drive(
        &mut self,
        mut observer: Option<&mut Observer<'_>>,
        watch: Option<&Watch>,
    ) -> Result<DriveStatus, Fault> {
        if watch.is_some_and(Watch::expired) {
            return Err(Fault::Cancelled);
        }
        let Some(tasks) = &self.tasks else {
            return Ok(DriveStatus::Idle);
        };
        let status = tasks.status();
        if status != DriveStatus::Runnable {
            return Ok(status);
        }
        self.adopt()?;
        // Observation disables native execution for the whole drive, including
        // branches without a DebugDispatch and synchronous provider reentry.
        let allow_jit = observer.is_none() && self.view.revision.compiled.is_jit();
        loop {
            if watch.is_some_and(Watch::expired) {
                return Err(Fault::Cancelled);
            }
            let tasks = self.tasks.as_mut().expect("initialized scheduler");
            let Some(id) = tasks.ready.pop() else {
                break;
            };
            let mut task = tasks.tasks.remove(&id).expect("ready task has an owner");

            let slice = match &task.owner {
                TaskOwner::Branch(branch) => branch.address.run(self, &mut task, allow_jit, watch),
                TaskOwner::Host { .. } | TaskOwner::Script(_) => task.run(
                    self,
                    allow_jit,
                    observer.as_deref_mut(),
                    watch,
                    #[cfg(test)]
                    None::<&mut InstructionObserver<'_>>,
                ),
            };
            // Arbitrate before publishing: expiry after execution's last check must
            // not publish success or leave this dispatch's continuation parked.
            let expired = watch.is_some_and(Watch::expired);
            let slice = if expired {
                task.interrupt(slice)
            } else {
                slice
            };
            match slice {
                SliceOutcome::Parked(phase) => {
                    let ticket = task.ticket.clone();
                    task.phase = Some(phase);
                    self.tasks
                        .as_mut()
                        .expect("initialized scheduler")
                        .tasks
                        .insert(id, task);
                    ticket.park();
                }
                SliceOutcome::Terminal(outcome) => match &task.owner {
                    TaskOwner::Host { .. } | TaskOwner::Script(_) => task.finish(
                        &mut self.heap,
                        self.tasks.as_mut().expect("active scheduler"),
                        outcome,
                    ),
                    TaskOwner::Branch(branch) => {
                        let address = branch.address;
                        let runtime = self.tasks.as_mut().expect("initialized scheduler");
                        task.retire(&mut self.heap, runtime);
                        runtime.finish_branch(&mut self.heap, address, outcome);
                    }
                },
            }
            if expired {
                return Err(Fault::Cancelled);
            }
        }
        Ok(self.tasks.as_ref().expect("initialized scheduler").status())
    }
}

impl Task {
    fn run(
        &mut self,
        vm: &mut Vm,
        allow_jit: bool,
        observer: Option<&mut Observer<'_>>,
        watch: Option<&Watch>,
        #[cfg(test)] mut observe: Option<impl FnMut(&mut GcHeap, &mut Scratch, CallFrame, Opcode)>,
    ) -> SliceOutcome {
        let phase = self.phase.take().expect("task dispatched once per turn");
        let cancel = ExecutionCancel::new(self.cancel_token(), watch);
        let phase = match phase {
            Phase::Endpoint(endpoint) => {
                return endpoint.drive(vm, cancel.token(), &self.ticket, allow_jit);
            }
            Phase::Pair(pair) => return pair.drive(vm, &cancel, &self.ticket, self.pair_depth()),
            phase => phase,
        };
        let cancel = cancel.token();
        let mut dispatch = Dispatch {
            phase: Some(phase),
            heap: &mut vm.heap,
            runtime: vm.tasks.as_deref_mut(),
        };
        let phase = dispatch
            .phase
            .as_mut()
            .expect("task dispatched once per turn");
        if cancel.check().is_err() {
            return SliceOutcome::Terminal(Err(ExecutionError {
                fault: Fault::Cancelled,
                location: phase.location(),
            }));
        }
        if let Err(error) = dispatch.heap.check_quarantine() {
            return SliceOutcome::Terminal(Err(ExecutionError::at(error.into(), phase.location())));
        }
        let (banks, frames, images) = match phase.requirements(dispatch.heap) {
            Ok(requirements) => requirements,
            Err(fault) => return SliceOutcome::Terminal(Err(fault.into())),
        };
        let mut loan = Loan::take_chain(vm.limits.max_stack_bytes, banks, frames, images);
        let mut execution = Execution {
            actor_data: &mut vm.actor_data,
            conversion_limits: vm.conversion_limits,
            image: &vm.view.revision,
            scratch: loan.scratch(),
            heap: &mut *dispatch.heap,
            statics: &mut vm.statics,
            host: vm.host.as_mut().map(|host| host.access()),
            tasks: dispatch.runtime.as_deref_mut(),
            native: if allow_jit {
                vm.native.begin(&vm.view)
            } else {
                None
            },
            #[cfg(feature = "debugger")]
            debugger: DebugController::active(&mut vm.debugger),
            observation: vm.observation.as_mut(),
            limits: vm.limits,
            cancel,
            #[cfg(test)]
            before_instruction: observe
                .as_mut()
                .map(|observe| observe as &mut InstructionObserver<'_>),
        };
        #[cfg(feature = "debugger")]
        if let Some(debugger) = &mut execution.debugger {
            debugger.scheduled(self.ticket.id());
            if let Phase::Waiting { wait, .. } = phase
                && let Some(run) = wait.debug.take()
            {
                debugger.restore(*run);
            }
        }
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
        let fresh_frame = matches!(phase, Phase::Entry(_) | Phase::Cold(_));
        drop(dispatch.phase.take());
        let debug = match (&self.owner, observer) {
            (TaskOwner::Host { handle, .. }, Some(observer)) => Some(DebugDispatch {
                root: handle,
                observer,
            }),
            _ => None,
        };
        let owner = match self.owner {
            TaskOwner::Host { .. } => ResultOwner::Rust,
            TaskOwner::Script(_) | TaskOwner::Branch(_) => ResultOwner::Script,
        };
        let next = match execution.drive_task(&mut origin, debug, fresh_frame, owner) {
            Ok(RunOutcome::Complete(value)) => {
                if matches!(self.owner, TaskOwner::Host { .. }) {
                    let frame = *execution.scratch.frames.last().expect("returning frame");
                    let site = ReturnSite {
                        lease: execution.resolved(frame).capture(),
                        frame,
                    };
                    drop(execution);
                    if let TaskOwner::Host { returned_at, .. } = &mut self.owner {
                        *returned_at = Some(site);
                    }
                }
                return SliceOutcome::Terminal(Ok(value));
            }
            Ok(RunOutcome::Waiting(pending)) => self.wait(&mut execution, pending),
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
            Phase::Entry(entry) => {
                execution.enter_body(entry.body.local(), None, Some(entry.clone()), None, &[])
            }
            Phase::Cold(future) => execution.enter_future(future.slot),
            Phase::Endpoint(_) | Phase::Pair(_) => {
                unreachable!("frameless Future uses its control path")
            }
            Phase::Waiting { chain, wait } => {
                chain.restore(execution)?;
                execution.cancel.check().map_err(|_| Fault::Cancelled)?;
                // A late listener may have no saved activations. The restored banks
                // are published even if the await traps before the next instruction.
                #[cfg(feature = "debugger")]
                if let Some(debugger) = &mut execution.debugger {
                    debugger
                        .sync_frames(execution.scratch.frames.len())
                        .map_err(|_| Fault::AllocationFailure)?;
                }
                // Resume at the saved destination without re-running Await.
                execution.resume_await(&wait.pending)
            }
        }
    }

    fn wait(
        &self,
        execution: &mut Execution<'_>,
        mut pending: PendingAwait,
    ) -> Result<Phase, Fault> {
        if let Some(producer) = pending.dependency() {
            execution
                .tasks
                .as_deref()
                .ok_or(Fault::InvalidEntry)?
                .check_dependency(self.ticket.id(), producer)?;
        }
        let chain = ParkedChain::capture(execution, pending.slot)?;
        // Group admission reserves the parent registration before claiming the
        // two inputs; a simple wait instead registers its own latch here.
        pending.admit_pair(
            execution,
            &self.ticket,
            self.cancel_token(),
            self.pair_depth(),
        )?;
        let registration = pending
            .wait()
            .map(|wait| wait.register(&self.ticket))
            .transpose()?;
        Ok(Phase::Waiting {
            chain,
            wait: ParkedWait {
                _registration: registration,
                pending,
                #[cfg(feature = "debugger")]
                debug: execution.debugger.as_deref_mut().map(DebugController::park),
            },
        })
    }

    fn pair_depth(&self) -> usize {
        match &self.owner {
            TaskOwner::Branch(branch) => branch.depth + 1,
            _ => 1,
        }
    }

    fn in_scope(&self, scope: &TaskScope) -> bool {
        let owner = match &self.owner {
            TaskOwner::Host {
                scope: Some(owner), ..
            } => owner,
            TaskOwner::Script(owner) => &owner.scope,
            _ => return false,
        };
        owner.closed == scope.closed
    }

    fn cancel_token(&self) -> &CancellationToken {
        match &self.owner {
            TaskOwner::Host { handle, .. } => &handle.0.token,
            TaskOwner::Script(owner) => owner.cancel_token(),
            TaskOwner::Branch(branch) => &branch.cancel,
        }
    }

    fn interrupt(&mut self, slice: SliceOutcome) -> SliceOutcome {
        let location = match slice {
            SliceOutcome::Parked(phase) => {
                let location = phase.location();
                self.phase = Some(phase);
                location
            }
            SliceOutcome::Terminal(Ok(_)) => match &self.owner {
                TaskOwner::Host { returned_at, .. } => {
                    returned_at.as_ref().map(ReturnSite::location)
                }
                _ => None,
            },
            SliceOutcome::Terminal(Err(_)) => return slice,
        };
        SliceOutcome::Terminal(Err(ExecutionError::at(Fault::Cancelled, location)))
    }

    fn retire(&mut self, heap: &mut GcHeap, runtime: &mut TaskRuntime) {
        if let Some(phase) = self.phase.take() {
            phase.retire(heap, Some(runtime));
        }
        self.ticket.retire();
    }

    fn finish(&mut self, heap: &mut GcHeap, runtime: &mut TaskRuntime, outcome: TaskOutcome) {
        self.retire(heap, runtime);
        match &mut self.owner {
            TaskOwner::Host {
                handle,
                returned_at,
                ..
            } => handle.publish_at(outcome, returned_at.as_ref()),
            TaskOwner::Script(owner) => owner.finish(heap, outcome, &mut runtime.events),
            TaskOwner::Branch(_) => unreachable!("branch completion belongs to its group"),
        }
    }
}

impl Drop for Task {
    fn drop(&mut self) {
        // Explicit close and dispatch own the heap-dependent retirement. Any
        // remaining queue entries here are being dropped with the whole VM.
        let location = match &self.owner {
            TaskOwner::Host { .. } => self.phase.as_ref().and_then(Phase::location),
            _ => None,
        };
        self.phase = None;
        self.ticket.retire();
        if let TaskOwner::Host { handle, .. } = &self.owner {
            handle.publish(Err(ExecutionError::at(Fault::Cancelled, location)));
        }
    }
}

impl ColdFuture {
    fn prepare(heap: &GcHeap, future: &TypedRoot) -> Result<(Self, TaskOrigin), Fault> {
        let output = future_output(future.ty()).ok_or(Fault::InvalidEntry)?;
        let slot = heap.root_slot(future.root())?;
        // SAFETY: the supplied root has just been resolved in this heap.
        let lease = unsafe { heap.script_future(slot) }.ok_or(Fault::InvalidEntry)?;
        let body = lease.body.function();
        if &body.signature.result != output {
            return Err(Fault::InvalidEntry);
        }
        let origin = TaskOrigin::from_body(body);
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

    fn requirements(&self, heap: &GcHeap) -> Result<([usize; 2], usize, usize), Fault> {
        // SAFETY: the queued Future remains rooted in this heap.
        let lease = unsafe { heap.queued_script_future(self.slot) }.ok_or(Fault::FutureClaimed)?;
        let body = lease.body.function();
        Ok((body.frame_extent(false), 1, 1))
    }
}

impl Phase {
    fn requirements(&self, heap: &GcHeap) -> Result<([usize; 2], usize, usize), Fault> {
        match self {
            Self::Entry(entry) => {
                let body = entry.body.function();
                Ok((body.frame_extent(false), 1, 1))
            }
            Self::Cold(future) => future.requirements(heap),
            Self::Endpoint(_) | Self::Pair(_) => unreachable!("no frame reservation"),
            Self::Waiting { chain, .. } => Ok(chain.requirements()),
        }
    }

    fn owned_group(&self) -> Option<TaskId> {
        match self {
            Self::Waiting { wait, .. } => wait.pending.owned_group(),
            Self::Pair(pair) => pair.group(),
            _ => None,
        }
    }

    fn retire(&self, heap: &mut GcHeap, runtime: Option<&mut TaskRuntime>) {
        match self {
            Self::Cold(future) => {
                // SAFETY: this task owns the root and its exclusive reservation.
                unsafe { heap.claim_script_future(future.slot) };
            }
            Self::Pair(pair) => pair.retire(heap, runtime),
            Self::Waiting { .. } => {
                if let (Some(runtime), Some(group)) = (runtime, self.owned_group()) {
                    runtime.cancel_join(heap, group);
                }
            }
            _ => {}
        }
    }

    fn location(&self) -> Option<Location> {
        match self {
            Self::Entry(entry) => Some(Location::entry(entry.resolved())),
            Self::Cold(_) | Self::Endpoint(_) | Self::Pair(_) => None,
            Self::Waiting { chain, .. } => chain.location(0),
        }
    }
}

fn parked_chain<'a>(
    runtime: Option<&'a TaskRuntime>,
    handle: &TaskHandle,
) -> Option<&'a ParkedChain> {
    let task = runtime?.tasks.values().find(|task| {
        matches!(&task.owner, TaskOwner::Host { handle: owner, .. } if owner.same_task(handle))
    })?;
    match task.phase.as_ref()? {
        Phase::Waiting { chain, .. } => Some(chain),
        Phase::Entry(_) | Phase::Cold(_) | Phase::Endpoint(_) | Phase::Pair(_) => None,
    }
}

fn execution_error(
    execution: &mut Execution<'_>,
    fault: Fault,
    origin: FaultOrigin,
    fallback: Option<Location>,
) -> ExecutionError {
    #[cfg(feature = "debugger")]
    execution.debug_trap(&fault, 0);
    let error = ExecutionError::at(fault, execution.location(origin).or(fallback));
    execution.fail_initializers(|| initializer_failure(&error.fault, error.location.clone()));
    error
}

pub(crate) fn future_output(ty: &Ty) -> Option<&Ty> {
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
