//! Transfer and observation of composition Futures by their owning execution.

use std::sync::Arc;

use kagari_base::cancellation::CancellationToken;

use crate::kernel::{
    heap::{GcHeap, GcSlot, roots::Root},
    task::{
        Registration, lock,
        pair::PairPlan,
        ready::{TaskId, Ticket},
    },
    vm::{
        Execution, Fault, TypedRoot, Value, Vm,
        driver::{Phase, SliceOutcome, TaskRuntime},
        watchdog::ExecutionCancel,
    },
};

use super::{JoinHandle, JoinValue, Parent, PreparedPair};

/// A reserved composition owns the outer object until its two inputs are
/// transferred. Its original script aliases have no claim authority.
pub(in crate::kernel::vm) struct ColdPair {
    slot: GcSlot,
    _root: Root,
    plan: Arc<PairPlan>,
}

impl ColdPair {
    pub(in crate::kernel::vm) fn new(slot: GcSlot, root: Root, plan: Arc<PairPlan>) -> Self {
        Self {
            slot,
            _root: root,
            plan,
        }
    }

    pub(in crate::kernel::vm) fn claim(heap: &mut GcHeap, slot: GcSlot) -> Result<Self, Fault> {
        let (plan, _) = heap.pair_future(slot).ok_or(Fault::FutureClaimed)?;
        let plan = plan.clone();
        // SAFETY: the metadata lookup authenticated a live same-heap pair.
        let root = unsafe { heap.root(slot) }?;
        unsafe { heap.reserve_pair_future(slot) };
        Ok(Self::new(slot, root, plan))
    }

    pub(in crate::kernel::vm) fn clear(&self, heap: &mut GcHeap) {
        // SAFETY: this is the reserved outer object, still live through `_root`.
        unsafe { heap.clear_pair_captures(self.slot) };
    }

    pub(in crate::kernel::vm) fn start(
        self,
        heap: &mut GcHeap,
        runtime: &mut TaskRuntime,
        ticket: &Arc<Ticket>,
        cancel: &CancellationToken,
        depth: usize,
    ) -> Result<OwnedJoin, Fault> {
        let pair = self.prepare(heap);
        // Either both prepared roots exist or the outer reference can be
        // cleared without transferring or claiming either unreserved input.
        self.clear(heap);
        let parent = Parent {
            ticket,
            cancel,
            admission: None,
            scope: None,
            depth,
        };
        let (handle, registration) = runtime.admit_join(heap, pair?, Some(parent))?;
        Ok(OwnedJoin::new(handle, registration, self.plan))
    }

    /// Accept a top-level composition and its immediate two branches as one
    /// transaction. On rejection even the outer Future remains cold.
    pub(in crate::kernel::vm::driver) fn start_queued(
        self,
        heap: &mut GcHeap,
        runtime: &mut TaskRuntime,
        parent: Parent<'_>,
    ) -> Result<Phase, Fault> {
        // The parent ticket has been reserved, but its record is not inserted
        // yet. Reserve room for it and the two children before claiming.
        runtime
            .tasks
            .try_reserve(3)
            .map_err(|_| Fault::AllocationFailure)?;
        let pair = self.prepare(heap)?;
        let (handle, registration) = runtime.admit_join(heap, pair, Some(parent))?;
        // SAFETY: `self` holds the still-unclaimed outer object in this heap.
        // Both children have their new owners, and no actor code intervened.
        unsafe { heap.reserve_pair_future(self.slot) };
        self.clear(heap);
        Ok(Phase::Pair(PairPhase::Waiting(OwnedJoin::new(
            handle,
            registration,
            self.plan,
        ))))
    }

    fn prepare(&self, heap: &mut GcHeap) -> Result<PreparedPair, Fault> {
        // SAFETY: this rooted pair retains both operands in the same heap.
        let slots = <[GcSlot; 2]>::try_from(unsafe { heap.refs(self.slot) }?)
            .map_err(|_| Fault::InvalidEntry)?;
        PreparedPair::new(heap, slots, &self.plan)
    }
}

pub(in crate::kernel::vm) struct OwnedJoin {
    _registration: Registration,
    handle: JoinHandle,
    plan: Arc<PairPlan>,
}

impl OwnedJoin {
    fn new(handle: JoinHandle, registration: Option<Registration>, plan: Arc<PairPlan>) -> Self {
        Self {
            _registration: registration.expect("parent registered before claim"),
            handle,
            plan,
        }
    }

    pub(in crate::kernel::vm) fn group(&self) -> TaskId {
        self.handle.1
    }

    pub(in crate::kernel::vm) fn result(
        &self,
        execution: &mut Execution<'_>,
    ) -> Result<Value, Fault> {
        execution.cancel.check().map_err(|_| Fault::Cancelled)?;
        let outcome = lock(&self.handle.0.publication)
            .outcome
            .take()
            .ok_or(Fault::SuspensionUnavailable)?;
        let outcome = Arc::into_inner(outcome).expect("owned pair has no external observers");
        match outcome.map_err(|error| Fault::PairBranch(Box::new(error)))? {
            JoinValue::Pair(values) => self.pack(execution, values.each_ref()),
            JoinValue::Result(result) => Ok(Value::Ref(result)),
        }
    }

    fn pack(&self, execution: &mut Execution<'_>, values: [&Value; 2]) -> Result<Value, Fault> {
        let mut refs = [GcSlot::NULL; 2];
        let mut scalars = [0; 2];
        let [mut r, mut s] = [0, 0];
        for value in values {
            match value {
                Value::Unit | Value::Scalar(_) => {
                    if let Value::Scalar(bits) = value {
                        scalars[s] = *bits;
                    }
                    s += 1;
                }
                Value::Ref(root) => {
                    refs[r] = execution.heap.root_slot(root.root())?;
                    r += 1;
                }
            }
        }
        execution.reject_host_storage(&refs[..r])?;
        // SAFETY: both values still own all references, and allocation and
        // publication of the tuple root do not collect.
        let root = unsafe {
            let slot = execution.heap.alloc_tuple(&refs[..r], &scalars[..s])?;
            execution.heap.root(slot)?
        };
        Ok(Value::Ref(TypedRoot {
            ty: self.plan.output.clone(),
            root,
        }))
    }
}

pub(in crate::kernel::vm::driver) enum PairPhase {
    Cold(ColdPair),
    Waiting(OwnedJoin),
}

impl PairPhase {
    pub(in crate::kernel::vm::driver) fn drive(
        self,
        vm: &mut Vm,
        cancel: &ExecutionCancel<'_>,
        ticket: &Arc<Ticket>,
        depth: usize,
    ) -> SliceOutcome {
        let runtime = vm.tasks.as_mut().expect("scheduled pair owner");
        if cancel.token().check().is_err() {
            self.retire(&mut vm.heap, Some(runtime));
            return SliceOutcome::Terminal(Err(Fault::Cancelled.into()));
        }
        match self {
            // The group can outlive this drive and must follow its task owner.
            Self::Cold(pair) => {
                match pair.start(&mut vm.heap, runtime, ticket, cancel.original(), depth) {
                    Ok(wait) => SliceOutcome::Parked(Phase::Pair(Self::Waiting(wait))),
                    Err(fault) => SliceOutcome::Terminal(Err(fault.into())),
                }
            }
            Self::Waiting(wait) => {
                if lock(&wait.handle.0.publication).outcome.is_none() {
                    // A top-level admission already queued the parent ticket.
                    return SliceOutcome::Parked(Phase::Pair(Self::Waiting(wait)));
                }
                SliceOutcome::Terminal(vm.with_execution([0, 0], cancel.token(), |execution| {
                    wait.result(execution).map_err(Into::into)
                }))
            }
        }
    }

    pub(in crate::kernel::vm::driver) fn group(&self) -> Option<TaskId> {
        match self {
            Self::Cold(_) => None,
            Self::Waiting(wait) => Some(wait.group()),
        }
    }

    pub(in crate::kernel::vm::driver) fn retire(
        &self,
        heap: &mut GcHeap,
        runtime: Option<&mut TaskRuntime>,
    ) {
        match self {
            Self::Cold(pair) => pair.clear(heap),
            Self::Waiting(wait) => {
                if let Some(runtime) = runtime {
                    runtime.cancel_join(heap, wait.group());
                }
            }
        }
    }
}
