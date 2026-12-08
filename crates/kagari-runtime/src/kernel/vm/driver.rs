//! Actor-local scheduling. The cross-thread handles publish only cancellation,
//! readiness or rooted results; they never borrow the VM or run script.

use std::{
    collections::HashMap,
    rc::{Rc, Weak},
    sync::{Arc, Mutex},
    task::Waker,
};

use kagari_base::cancellation::{CancellationSubscription, CancellationToken};
use kagari_exec::exec_types::ConcreteFunctionIdentity;
use kagari_types::{
    language::binding::future_declaration,
    ty::{Ty, TyKind},
};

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
    scope_authority: Rc<()>,
    tasks: HashMap<TaskId, Task>,

    selected: Option<TaskId>,
    next_id: TaskId,
}

struct Task {
    phase: Option<Phase>,
    handle: TaskHandle,
    ticket: Arc<Ticket>,
    _cancel_wake: CancellationSubscription,
    scope: Option<ScopeMembership>,
}

/// Actor-local owner. Dropping it schedules cancellation without borrowing the
/// VM; explicit close also releases its active tasks before returning.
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
    publication: Mutex<Option<Arc<TaskOutcome>>>,
    ready: FutureWait,
}

impl TaskHandle {
    fn new(origin: TaskOrigin) -> Self {
        Self(Arc::new(TaskControl {
            origin,
            token: CancellationToken::default(),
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
        let publication = lock(&self.0.publication);
        if publication.is_none() {
            // The token is private: its only subscriber is the FIFO ticket,
            // which never calls back into publication or executes script.
            self.0.token.cancel();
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
        if self.tasks.len() >= MAX_ACTIVE_TASKS {
            return Err(Fault::AllocationFailure);
        }
        let id = self.next_id;
        let next = id.checked_add(1).ok_or(Fault::AllocationFailure)?;
        self.tasks
            .try_reserve(1)
            .map_err(|_| Fault::AllocationFailure)?;
        let ticket = self.ready.admit(id)?;
        let handle = TaskHandle::new(origin);
        let cancel_wake = handle.0.token.subscribe(Waker::from(ticket.clone()));
        let scope = scope.map(|scope| ScopeMembership {
            closed: scope.closed.clone(),
            _wake: scope.closed.subscribe(Waker::from(ticket.clone())),
        });

        self.tasks.insert(
            id,
            Task {
                phase: Some(Phase::Cold(future)),
                handle: handle.clone(),
                ticket,
                _cancel_wake: cancel_wake,
                scope,
            },
        );
        self.next_id = next;
        Ok(handle)
    }

    fn open_scope(&self) -> TaskScope {
        TaskScope {
            actor: Rc::downgrade(&self.scope_authority),
            closed: CancellationToken::default(),
        }
    }

    fn validate_scope(&self, scope: &TaskScope) -> Result<(), Fault> {
        if !scope.actor.ptr_eq(&Rc::downgrade(&self.scope_authority)) {
            return Err(Fault::InvalidEntry);
        }
        Ok(())
    }

    fn close_scope(&mut self, scope: &TaskScope, heap: &mut GcHeap) -> Result<(), Fault> {
        self.validate_scope(scope)?;
        scope.closed.cancel();
        self.tasks.retain(|&id, task| {
            if !task
                .scope
                .as_ref()
                .is_some_and(|owner| owner.closed == scope.closed)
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
            let task = runtime
                .tasks
                .values()
                .find(|task| Arc::ptr_eq(&task.handle.0, &handle.0))?;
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
        let output = future_output(future.ty()).ok_or(Fault::InvalidEntry)?;
        let slot = self.heap.root_slot(future.root())?;
        // SAFETY: the supplied root has just been resolved in this heap.
        let (lease, body) = unsafe { self.heap.script_future(slot) }.ok_or(Fault::InvalidEntry)?;
        let body = lease.body(body).ok_or(Fault::InvalidEntry)?;
        if &body.signature.result != output {
            return Err(Fault::InvalidEntry);
        }
        let origin = TaskOrigin {
            image_id: lease.image_id(),
            epoch: lease.epoch(),
            callable: body.identity.clone(),
        };
        let handle = self.tasks.get_or_insert_with(Box::default).admit(
            ColdFuture {
                slot,
                _root: future.root().clone(),
            },
            origin,
            scope,
        )?;
        // SAFETY: the scheduler now owns a root. The earlier cold lookup and
        // this commit are in one actor turn, with no callback or claim between.
        assert!(
            unsafe { self.heap.reserve_script_future(slot) },
            "checked cold Future changed during task admission"
        );
        Ok(handle)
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
            match task.run(self, &mut transfers) {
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
                SliceOutcome::Terminal(outcome) => task.finish(&mut self.heap, outcome),
            }
            budget -= grant - transfers.expect("bounded execution grant");
        }
        Ok(self.tasks.as_ref().expect("initialized scheduler").status())
    }
}

impl Task {
    fn run(&mut self, vm: &mut Vm, budget: &mut Option<usize>) -> SliceOutcome {
        let mut dispatch = Dispatch {
            phase: self.phase.take(),
            heap: &mut vm.heap,
        };
        let phase = dispatch
            .phase
            .as_ref()
            .expect("task dispatched once per slice");
        if let Err(fault) = self.check_cancelled() {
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
            cancel: &self.handle.0.token,
            #[cfg(test)]
            before_instruction: None,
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
                self.check_cancelled()
            }
            Phase::Waiting { chain, wait } => {
                chain.restore(execution)?;
                self.check_cancelled()?;
                // Do not re-run Await. Publication before the wake (or an
                // already-ready registration) makes the cached result readable.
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

    fn check_cancelled(&self) -> Result<(), Fault> {
        self.handle.check()?;
        if let Some(scope) = &self.scope {
            scope.closed.check().map_err(|_| Fault::Cancelled)?;
        }
        Ok(())
    }

    fn finish(&mut self, heap: &mut GcHeap, outcome: TaskOutcome) {
        if let Some(phase) = self.phase.take() {
            phase.retire_queued(heap);
        }
        self.ticket.retire();
        let outcome = outcome.and_then(|value| {
            self.check_cancelled()?;
            Ok(value)
        });
        self.handle.publish(outcome);
    }
}

impl Drop for Task {
    fn drop(&mut self) {
        // Explicit close and dispatch own the heap-dependent retirement. Any
        // remaining queue entries here are being dropped with the whole VM.
        self.phase = None;
        self.ticket.retire();
        self.handle.publish(Err(Fault::Cancelled.into()));
    }
}

impl ColdFuture {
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
mod tests {
    use std::sync::Arc;

    use kagari_base::cancellation::CancellationToken;
    use kagari_bytecode::{
        compact::{
            program::{DebugLocal, SlotBank, SlotType, TypedConstant},
            word::{Opcode, Operands},
        },
        instruction::ConstantOperand,
    };
    use kagari_types::{
        language::binding::future_declaration,
        scalar::BuiltinType,
        ty::{NominalTy, Ty},
    };

    use crate::kernel::{
        code::{
            StagedProgram,
            tests::{add_body, calling_product, emit, empty_product, i32_constant, verify},
        },
        heap::GcHeap,
        vm::{
            Execution, Fault, FaultOrigin, Limits, RunOutcome, TypedRoot, Value, Vm,
            parking::{ParkedChain, WatchValue},
            scratch::Scratch,
        },
    };

    use super::{
        ColdFuture, DriveStatus, MAX_ACTIVE_TASKS, Phase, ReadyQueue, TaskHandle, TaskOrigin,
        TaskRuntime,
    };

    fn cold_key(heap: &mut GcHeap) -> ColdFuture {
        let slot = heap.alloc_leaf(0, &[]).unwrap();
        // SAFETY: the fresh key belongs to this heap and cannot yet be collected.
        let root = unsafe { heap.root(slot) }.unwrap();
        // These tests exercise the scheduler only, not script Future ingress.
        ColdFuture { slot, _root: root }
    }

    fn test_origin() -> TaskOrigin {
        let mut product = empty_product("test-task-origin");
        let body = add_body(&mut product, "task", Ty::builtin(BuiltinType::Unit));
        TaskOrigin {
            image_id: 0,
            epoch: 0,
            callable: Arc::new(product.functions.swap_remove(body).identity),
        }
    }

    fn reservation_vm() -> Vm {
        let cancel = CancellationToken::default();
        let staged =
            StagedProgram::link(verify(calling_product(i32_constant(0), false)), &cancel).unwrap();
        Vm::dedicated(staged.image, Limits::default())
    }

    fn reservation_future(vm: &mut Vm) -> TypedRoot {
        // These witnesses exercise admission and cancellation before dispatch;
        // use a verified Unit body with no captures to supply the heap entry.
        let body = vm.active.body_index(vm.active.entry().unwrap()).unwrap();
        let ty = Ty::native_object(NominalTy {
            declaration: future_declaration(),
            arguments: vec![Ty::builtin(BuiltinType::Unit)],
            associated_types: Default::default(),
        });
        // SAFETY: the exact body takes neither ref nor scalar captures, and
        // neither allocation nor root registration can collect here.
        let root = unsafe {
            let slot = vm
                .heap
                .alloc_script_future(vm.active.code.clone(), body, &[], &[])
                .unwrap();
            vm.heap.root(slot).unwrap()
        };
        TypedRoot { ty, root }
    }

    #[test]
    fn a_one_unit_drive_banks_the_switch_without_starving_the_selected_task() {
        let mut runtime = TaskRuntime::default();
        let first = runtime.ready.admit(1).unwrap();
        let second = runtime.ready.admit(2).unwrap();
        let mut budget = 1;
        assert_eq!(runtime.select(&mut budget), None);
        assert_eq!(budget, 0);
        assert_eq!(runtime.status(), DriveStatus::Runnable);

        budget = 1;
        assert_eq!(runtime.select(&mut budget), Some(1));
        assert_eq!(budget, 1);
        first.park(true);
        budget = 2;
        assert_eq!(runtime.select(&mut budget), Some(2));
        assert_eq!(budget, 1);
        second.retire();
    }

    #[test]
    fn closing_scope_clears_selected_and_queued_work_but_keeps_siblings_and_cached_aliases() {
        let cancel = CancellationToken::default();
        let staged = StagedProgram::link(verify(empty_product("scope-close")), &cancel).unwrap();
        let mut vm = Vm::dedicated(staged.image, Limits::default());
        let owner = vm.open_task_scope();
        let sibling = vm.open_task_scope();
        let runtime = vm.tasks.as_mut().unwrap();
        let heap = &mut vm.heap;
        let origin = test_origin();
        let completed = runtime
            .admit(cold_key(heap), origin.clone(), Some(&owner))
            .unwrap();
        let completed_id = runtime.ready.pop().unwrap();
        let mut retired = runtime.tasks.remove(&completed_id).unwrap();
        retired.finish(heap, Ok(Value::Scalar(17)));
        let alias = completed.clone();
        let original = completed.outcome().unwrap();
        drop(completed);

        let selected = runtime
            .admit(cold_key(heap), origin.clone(), Some(&owner))
            .unwrap();
        let survivor = runtime
            .admit(cold_key(heap), origin.clone(), Some(&sibling))
            .unwrap();
        let queued = runtime.admit(cold_key(heap), origin, Some(&owner)).unwrap();
        assert!(runtime.select(&mut 1).is_none());
        assert!(runtime.selected.is_some());
        let mut foreign = TaskRuntime::default();
        assert!(matches!(
            foreign.close_scope(&owner, heap),
            Err(Fault::InvalidEntry)
        ));
        assert!(selected.outcome().is_none());

        vm.close_task_scope(&owner).unwrap();
        let runtime = vm.tasks.as_mut().unwrap();
        assert!(runtime.selected.is_none());
        assert_eq!(runtime.tasks.len(), 1);
        for task in [selected, queued] {
            assert!(
                matches!(task.outcome().unwrap().as_ref(), Err(error) if matches!(error.fault, Fault::Cancelled))
            );
        }
        assert!(survivor.outcome().is_none());
        assert!(Arc::ptr_eq(&alias.outcome().unwrap(), &original));
        vm.close_task_scope(&owner).unwrap();
        let (pending, _completion) = vm.pending_future(Ty::builtin(BuiltinType::Unit)).unwrap();
        assert!(matches!(
            vm.start_scoped_task(&owner, &pending),
            Err(Fault::Cancelled)
        ));
        let runtime = vm.tasks.as_mut().unwrap();
        assert_eq!(runtime.status(), DriveStatus::Runnable);
        let id = runtime.ready.pop().unwrap();
        runtime.tasks[&id].ticket.park(false);
        assert_eq!(runtime.status(), DriveStatus::Waiting);
        drop(sibling);
        assert_eq!(runtime.ready.pop(), Some(id));
        assert!(matches!(
            runtime.tasks[&id].check_cancelled(),
            Err(Fault::Cancelled)
        ));
        assert!(
            runtime.ready.pop().is_none(),
            "closed tasks left stale tickets"
        );
    }

    #[test]
    fn active_task_cap_leaves_rejected_future_cold_and_scope_close_releases_capacity() {
        let mut vm = reservation_vm();
        let owner = vm.open_task_scope();
        let owned = reservation_future(&mut vm);
        let owned_slot = vm.heap.root_slot(owned.root()).unwrap();
        vm.start_scoped_task(&owner, &owned).unwrap();
        for _ in 1..MAX_ACTIVE_TASKS {
            let future = reservation_future(&mut vm);
            vm.start_task(&future).unwrap();
        }
        let retry = reservation_future(&mut vm);
        assert!(matches!(
            vm.start_task(&retry),
            Err(Fault::AllocationFailure)
        ));
        let retry_slot = vm.heap.root_slot(retry.root()).unwrap();
        // SAFETY: both slots have live same-heap roots throughout the check.
        unsafe {
            assert!(vm.heap.script_future(retry_slot).is_some());
            assert!(vm.heap.queued_script_future(owned_slot).is_some());
        }
        vm.close_task_scope(&owner).unwrap();
        vm.start_task(&retry).unwrap();
        // SAFETY: the alias still owns the Future object, but not its metadata.
        unsafe {
            assert!(vm.heap.script_future(owned_slot).is_none());
            assert!(vm.heap.queued_script_future(owned_slot).is_none());
        }
    }

    #[test]
    fn cancellation_before_entry_discards_the_reservation_but_keeps_the_origin() {
        let mut vm = reservation_vm();
        let future = reservation_future(&mut vm);
        let slot = vm.heap.root_slot(future.root()).unwrap();
        // SAFETY: the Future is live through the typed root.
        let (lease, body) = unsafe { vm.heap.script_future(slot) }.unwrap();
        let owners = Arc::strong_count(&lease);
        let task = vm.start_task(&future).unwrap();
        assert_eq!(Arc::strong_count(&lease), owners);
        assert_eq!(task.admission_origin().image_id, lease.image_id());
        assert_eq!(task.admission_origin().epoch, lease.epoch());
        assert_eq!(
            task.admission_origin().callable,
            lease.body(body).unwrap().identity
        );
        assert!(matches!(vm.start_task(&future), Err(Fault::InvalidEntry)));
        task.cancel();
        assert_eq!(vm.drive_bounded(2).unwrap(), DriveStatus::Idle);
        assert!(
            matches!(task.outcome().unwrap().as_ref(), Err(error) if matches!(error.fault, Fault::Cancelled))
        );
        // SAFETY: the retained alias is live but must not be claimable again.
        unsafe {
            assert!(vm.heap.script_future(slot).is_none());
            assert!(vm.heap.queued_script_future(slot).is_none());
        }
        assert_eq!(
            task.admission_origin().callable,
            lease.body(body).unwrap().identity
        );
        assert_eq!(Arc::strong_count(&lease), owners - 1);
    }

    #[test]
    fn parked_watch_reads_saved_pc_and_returns_an_independent_reference_root() {
        let cancel = CancellationToken::default();
        let mut product = empty_product("parked-watch");
        let entry = add_body(&mut product, "main", Ty::builtin(BuiltinType::Unit));
        let body = &mut product.functions[entry];
        product.exports.entry = Some(body.identity.declaration.clone());
        product.modules[0].constants.push(TypedConstant {
            ty: BuiltinType::String,
            value: ConstantOperand::Str("saved".into()),
        });
        body.scalars
            .push(SlotType::Value(Ty::builtin(BuiltinType::I32)));
        body.refs
            .push(SlotType::Value(Ty::builtin(BuiltinType::String)));
        emit(body, Opcode::LoadImmI, Operands::Imm { dst: 0, imm: 37 });
        emit(
            body,
            Opcode::LoadStringWide,
            Operands::Index { reg: 0, index: 0 },
        );
        let head = body.words.len() as u32;
        emit(body, Opcode::Poll, Operands::None);
        let back = body.words.len() as u32;
        emit(
            body,
            Opcode::JumpBack,
            Operands::Jump {
                offset: i64::from(head) - i64::from(back),
            },
        );
        let end = body.words.len() as u32;
        body.debug.locals.extend([
            DebugLocal {
                name: "count".into(),
                bank: SlotBank::Scalar,
                slot: 0,
                pcs: head..end,
            },
            DebugLocal {
                name: "text".into(),
                bank: SlotBank::Ref,
                slot: 0,
                pcs: head..end,
            },
            DebugLocal {
                name: "not_here".into(),
                bank: SlotBank::Scalar,
                slot: 0,
                pcs: back..end,
            },
        ]);
        let staged = StagedProgram::link(verify(product), &cancel).unwrap();
        let mut vm = Vm::dedicated(staged.image, Limits::default());
        let entry = vm.active.entry().unwrap();
        let owner = vm.open_task_scope();
        let mut scratch = Scratch::default();
        let mut execution = Execution {
            image: &vm.active,
            scratch: &mut scratch,
            heap: &mut vm.heap,
            statics: &mut vm.statics,
            limits: vm.limits,
            cancel: &cancel,
            host: None,
            before_instruction: None,
        };
        execution.enter(entry, &[]).unwrap();
        assert!(matches!(
            execution.drive_loop(&mut FaultOrigin::Instruction, &mut Some(1)),
            Ok(RunOutcome::Yielded)
        ));
        let chain = ParkedChain::capture(&mut execution, None).unwrap();
        drop(execution);

        let runtime = vm.tasks.as_mut().unwrap();
        let task = runtime
            .admit(cold_key(&mut vm.heap), test_origin(), Some(&owner))
            .unwrap();
        let id = runtime.ready.pop().unwrap();
        let slot = runtime.tasks.get_mut(&id).unwrap();

        slot.phase = Some(Phase::Runnable(chain));
        slot.ticket.park(true);
        assert!(matches!(
            vm.watch_parked(&task, 0, "count").unwrap(),
            WatchValue::Scalar(37)
        ));
        assert!(matches!(
            vm.watch_parked(&task, 0, "not_here").unwrap(),
            WatchValue::Unavailable
        ));
        assert!(matches!(
            vm.watch_parked(&task, 1, "text").unwrap(),
            WatchValue::Unavailable
        ));
        let WatchValue::Ref(root) = vm.watch_parked(&task, 0, "text").unwrap() else {
            panic!("watch-only ref was not retained")
        };
        vm.close_task_scope(&owner).unwrap();
        assert!(matches!(
            vm.watch_parked(&task, 0, "text").unwrap(),
            WatchValue::Unavailable
        ));
        let saved = vm.heap.root_slot(&root).unwrap();
        // SAFETY: the independently acquired root keeps the literal readable.
        assert_eq!(unsafe { vm.heap.string(saved) }, Ok("saved"));
    }

    #[test]
    fn terminal_result_root_survives_collection_only_through_cached_aliases() {
        let mut heap = GcHeap::new();
        let slot = heap.alloc_leaf(0, &[37]).unwrap();
        // SAFETY: the slot is freshly allocated in this heap.
        let root = unsafe { heap.root(slot) }.unwrap();
        let task = TaskHandle::new(test_origin());
        let ready = ReadyQueue::default();
        let waiter = ready.admit(1).unwrap();
        assert_eq!(ready.pop(), Some(1));
        let _registration = task.wait().register(&waiter).unwrap();
        waiter.park(false);
        let alias = task.clone();
        task.publish(Ok(Value::Ref(TypedRoot {
            ty: Ty::builtin(BuiltinType::I32),
            root,
        })));
        assert_eq!(ready.pop(), Some(1));
        waiter.retire();
        let shared = alias.outcome().unwrap();
        assert!(Arc::ptr_eq(&shared, &task.outcome().unwrap()));
        drop(task);
        drop(alias);
        // SAFETY: there are no directly running VM edges and the cache is rooted.
        unsafe { heap.collect(&[]) }.unwrap();
        let Ok(Value::Ref(result)) = shared.as_ref() else {
            panic!("expected rooted result")
        };
        assert_eq!(heap.root_slot(result.root()), Ok(slot));
        // SAFETY: the result's root keeps this object readable.
        assert_eq!(unsafe { heap.scalars(slot) }, Ok(&[37][..]));
        drop(shared);
        // SAFETY: this key is live through the weak callback, which never saves it.
        unsafe { heap.collect_with_weak(&[], |marked| assert!(!marked.is_marked(slot))) }.unwrap();
    }

    #[test]
    fn cancel_before_terminal_publication_disposes_success() {
        let task = TaskHandle::new(test_origin());
        let alias = task.clone();
        task.cancel();
        task.publish(Ok(Value::Scalar(1)));
        assert!(
            matches!(alias.outcome().unwrap().as_ref(), Err(error) if matches!(error.fault, Fault::Cancelled))
        );
    }
}
