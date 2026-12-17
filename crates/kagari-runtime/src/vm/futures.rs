//! Cold Future admission and the Future/Task continuation boundary.

pub(crate) mod reply;

use std::sync::Arc;

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::word::ResultSlot;
use kagari_types::ty::Ty;

use crate::{
    api::{runtime::diagnostics::ConversionStage, value::future_type},
    code::{BodyIndex, CodeLease, PreparedFunc},
    heap::{GcError, GcSlot, storage::StringBuilder},
    native::binding::NativeFault,
    task::{
        Completion, FutureWait, PendingFuture, PendingOutcome,
        ready::{TaskId, Ticket},
        script::{ScriptTask, TaskResult},
    },
};

use self::reply::OwnedReply;
use super::{
    CallFrame, Execution, Fault, ReturnTo, TypedRoot, Value, Vm,
    call::{CallHandoff, CallPrefix, Captures, ScriptCall},
    driver::join::owned::{ColdPair, OwnedJoin},
    poll_heap,
};

const STRING_COPY_BYTES: usize = 4096;

pub(super) enum Await {
    Ready,
    Entered,
    Pending(PendingAwait),
}

pub(super) struct PendingAwait {
    pub(super) slot: GcSlot,
    result: ResultSlot,
    kind: WaitKind,
}

enum WaitKind {
    External(PendingFuture),
    Task(Arc<ScriptTask>),
    ColdPair,
    Pair(OwnedJoin),
}

impl PendingAwait {
    pub(super) fn wait(&self) -> Option<FutureWait> {
        match &self.kind {
            WaitKind::External(pending) => Some(pending.wait()),
            WaitKind::Task(task) => Some(task.wait.clone()),
            WaitKind::ColdPair | WaitKind::Pair(_) => None,
        }
    }

    pub(super) fn admit_pair(
        &mut self,
        execution: &mut Execution<'_>,
        ticket: &Arc<Ticket>,
        task_cancel: &CancellationToken,
        depth: usize,
    ) -> Result<(), Fault> {
        if matches!(self.kind, WaitKind::ColdPair) {
            let runtime = execution
                .tasks
                .as_deref_mut()
                .ok_or(Fault::SuspensionUnavailable)?;
            let pair = ColdPair::claim(execution.heap, self.slot)?;
            self.kind =
                WaitKind::Pair(pair.start(execution.heap, runtime, ticket, task_cancel, depth)?);
        }
        Ok(())
    }

    pub(super) fn owned_group(&self) -> Option<TaskId> {
        match &self.kind {
            WaitKind::Pair(wait) => Some(wait.group()),
            _ => None,
        }
    }

    pub(super) fn dependency(&self) -> Option<TaskId> {
        match &self.kind {
            // A notified waiter may still be parked after its producer retired.
            WaitKind::Task(task) if !task.is_terminal() => Some(task.id),
            _ => None,
        }
    }
}

impl Drop for PendingAwait {
    fn drop(&mut self) {
        if let WaitKind::External(pending) = &self.kind {
            pending.retire();
        }
    }
}

impl Vm {
    /// Private exact input for source-free task and completion driving.
    pub(crate) fn pending_future(&mut self, output: Ty) -> Result<(TypedRoot, Completion), Fault> {
        let (pending, completion) = PendingFuture::new(output)?;
        Ok((self.bind_pending_future(pending)?, completion))
    }

    pub(crate) fn pending_owned(&mut self, output: Ty) -> Result<(TypedRoot, Completion), Fault> {
        let (pending, completion) = PendingFuture::owned(output, &self.active)?;
        Ok((self.bind_pending_future(pending)?, completion))
    }

    pub(crate) fn pending_string_waiter(
        &mut self,
        completion: &Completion,
    ) -> Result<TypedRoot, Fault> {
        self.bind_pending_future(completion.string_waiter()?)
    }

    fn bind_pending_future(&mut self, pending: PendingFuture) -> Result<TypedRoot, Fault> {
        let ty = future_type(pending.result().clone());
        let upcoming = self.heap.upcoming_future_bytes(0, 0)?;
        // SAFETY: this exclusive actor entry has no running banks; suspended
        // tasks, statics and externally visible values have registered roots.
        unsafe { poll_heap(&mut self.heap, &[], upcoming) }?;
        let slot = self.heap.alloc_pending_future(pending)?;
        // SAFETY: the allocation is fresh and no safepoint has intervened.
        let root = unsafe { self.heap.root(slot) }?;
        Ok(TypedRoot { ty, root })
    }
}

impl Execution<'_> {
    pub(super) fn make_future(
        &mut self,
        frame: CallFrame,
        dst: u32,
        bases: [u32; 2],
        target: BodyIndex,
    ) -> Result<(), Fault> {
        self.check_cancel()?;
        let lease = self.frame_lease(frame).clone();
        let body = lease.body(target).expect("linked Future body");
        let r = frame.ref_base as usize + bases[0] as usize;
        let s = frame.scalar_base as usize + bases[1] as usize;
        let [ref_count, scalar_count] = future_input_counts(body);
        let upcoming = self.heap.upcoming_future_bytes(ref_count, scalar_count)?;
        // SAFETY: the capture window and all active frame edges remain in Scratch.
        unsafe { self.poll_heap(upcoming) }?;
        let refs = &self.scratch.refs[r..r + ref_count];
        let scalars = &self.scratch.scalars[s..s + scalar_count];
        self.check_parkable(refs, false)?;
        // SAFETY: staging is verified and rooted. Allocation cannot collect.
        let slot = unsafe { self.heap.alloc_script_future(lease, target, refs, scalars) }?;
        self.publish_tail(frame, dst, slot);
        Ok(())
    }

    pub(super) fn enter_future(&mut self, slot: GcSlot) -> Result<(), Fault> {
        debug_assert!(self.scratch.frames.is_empty());
        self.check_cancel()?;
        // SAFETY: scheduler admission retained and reserved a same-actor Future.
        let (lease, target) =
            unsafe { self.heap.queued_script_future(slot) }.ok_or(Fault::FutureClaimed)?;
        self.call_future(None, slot, lease, target, ResultSlot::Unit)?;
        self.check_cancel()
    }

    pub(super) fn await_value(
        &mut self,
        frame: CallFrame,
        operand: u32,
        result: ResultSlot,
    ) -> Result<Await, Fault> {
        self.check_cancel()?;
        // A synchronous guard cannot be captured or released on behalf of
        // a suspended frame. Reject before claiming even a cold operand.
        if !self.scratch.guards.is_empty() || self.in_static_initializer() {
            return Err(Fault::SuspensionUnavailable);
        }
        let slot = self.scratch.refs[frame.ref_base as usize + operand as usize];
        if let Some(task) = self.heap.script_task(slot) {
            if let Some(outcome) = task.outcome() {
                self.write_task_result(frame, slot, result, outcome?)?;
                return Ok(Await::Ready);
            }
            return Ok(Await::Pending(PendingAwait {
                slot,
                result,
                kind: WaitKind::Task(task.clone()),
            }));
        }
        // SAFETY: the initialized operand is still rooted in the active frame.
        if let Some((lease, target)) = unsafe { self.heap.script_future(slot) } {
            self.call_future(Some(frame), slot, lease, target, result)?;
            return Ok(Await::Entered);
        }
        if self.heap.pair_future(slot).is_some() {
            return Ok(Await::Pending(PendingAwait {
                slot,
                result,
                kind: WaitKind::ColdPair,
            }));
        }
        // SAFETY: same rooted operand, and no operation has run since lookup.
        let pending =
            unsafe { self.heap.claim_pending_future(slot) }.ok_or(Fault::FutureClaimed)?;
        if let Some(outcome) = pending.poll_outcome(self.cancel)? {
            self.write_external_result(frame, result, &pending, outcome)?;
            return Ok(Await::Ready);
        }
        Ok(Await::Pending(PendingAwait {
            slot,
            result,
            kind: WaitKind::External(pending),
        }))
    }

    fn call_future(
        &mut self,
        caller: Option<CallFrame>,
        slot: GcSlot,
        lease: Arc<CodeLease>,
        target: BodyIndex,
        result: ResultSlot,
    ) -> Result<(), Fault> {
        let body = lease.body(target).expect("linked Future body");
        // SAFETY: the verified cold Future is live and the heap is not mutated
        // until both banks have been installed in Scratch.
        let refs = unsafe { self.heap.refs(slot) }?;
        let scalars = unsafe { self.heap.scalars(slot) }?;
        debug_assert_eq!([refs.len(), scalars.len()], future_input_counts(body));
        self.check_parkable(refs, false)?;
        let retained = (!Arc::ptr_eq(&lease, &self.image.code)).then(|| lease.clone());
        let handoff = match caller {
            Some(frame) => self.call_handoff(frame, [0, 0]),
            None => CallHandoff::entry(),
        };
        let call = handoff.reserve(
            self.scratch,
            ScriptCall {
                index: target,
                body,
                retained,
                prefix: CallPrefix::Future(Captures { refs, scalars }),
            },
            ReturnTo::Caller(result),
            self.limits,
        )?;
        self.check_cancel()?;
        call.enter(self.scratch, &self.image.code);
        // SAFETY: the leased body and both capture banks now belong to Scratch.
        unsafe { self.heap.claim_script_future(slot) };
        Ok(())
    }

    pub(super) fn resume_await(&mut self, pending: &PendingAwait) -> Result<(), Fault> {
        self.check_cancel()?;
        let frame = *self.scratch.frames.last().expect("awaiting frame");
        match &pending.kind {
            WaitKind::External(external) => {
                let outcome = external.outcome().ok_or(Fault::SuspensionUnavailable)?;
                self.write_external_result(frame, pending.result, external, outcome)?;
            }
            WaitKind::Task(task) => {
                let outcome = task.outcome().ok_or(Fault::SuspensionUnavailable)??;
                self.write_task_result(frame, pending.slot, pending.result, outcome)?;
            }
            WaitKind::Pair(wait) => {
                let Value::Ref(root) = wait.result(self)? else {
                    return Err(Fault::InvalidEntry);
                };
                let ResultSlot::Ref(dst) = pending.result else {
                    return Err(Fault::InvalidEntry);
                };
                self.scratch.refs[frame.ref_base as usize + dst as usize] =
                    self.heap.root_slot(root.root())?;
            }
            WaitKind::ColdPair => unreachable!("pair admitted before parking"),
        }
        if let ResultSlot::Ref(slot) = pending.result {
            let root = self.scratch.refs[frame.ref_base as usize + slot as usize];
            self.scratch
                .receive_result(self.heap, &self.image.code, frame, slot as usize, root)?;
        }
        self.publish_pc(frame.pc.next());
        Ok(())
    }

    fn write_task_result(
        &mut self,
        frame: CallFrame,
        task: GcSlot,
        result: ResultSlot,
        outcome: TaskResult,
    ) -> Result<(), Fault> {
        self.check_cancel()?;
        match (result, outcome) {
            (ResultSlot::Unit, TaskResult::Unit) => {}
            (ResultSlot::Scalar(dst), TaskResult::Scalar(bits)) => {
                self.scratch.scalars[frame.scalar_base as usize + dst as usize] = bits;
            }
            (ResultSlot::Ref(dst), TaskResult::Ref) => {
                // SAFETY: the running bank or the parked chain owns the Task
                // root. Publication installed the traced result before waking us.
                let &[value] = unsafe { self.heap.refs(task) }? else {
                    return Err(Fault::InvalidEntry);
                };
                self.scratch.refs[frame.ref_base as usize + dst as usize] = value;
            }
            _ => return Err(Fault::InvalidEntry),
        }
        Ok(())
    }

    fn write_external_result(
        &mut self,
        frame: CallFrame,
        result: ResultSlot,
        pending: &PendingFuture,
        outcome: PendingOutcome,
    ) -> Result<(), Fault> {
        self.check_cancel()?;
        match (result, outcome) {
            (_, PendingOutcome::Cancelled) => return Err(Fault::Cancelled),
            (_, PendingOutcome::HostFailure(error)) => {
                return Err(NativeFault::Host(error.as_ref().clone()).into());
            }
            (ResultSlot::Unit, PendingOutcome::Unit) => {}
            (ResultSlot::Scalar(slot), PendingOutcome::Scalar(bits)) => {
                self.scratch.scalars[frame.scalar_base as usize + slot as usize] = bits;
            }
            (ResultSlot::Ref(slot), PendingOutcome::String(text)) => {
                let value = self.materialize_pending_string(&text)?;
                // No safepoint between allocation and rooting in the bank.
                self.scratch.refs[frame.ref_base as usize + slot as usize] = value;
            }
            (ResultSlot::Ref(slot), PendingOutcome::Owned(reply)) => {
                let root = self.materialize_pending_owned(pending, reply)?;
                self.scratch.refs[frame.ref_base as usize + slot as usize] =
                    self.heap.root_slot(root.root())?;
            }
            _ => return Err(Fault::InvalidEntry),
        }
        Ok(())
    }

    /// Both a direct await and a scheduled producer consume the same Rust reply
    /// once. Keep the root live until the caller installs its bank or task edge.
    pub(super) fn materialize_pending_owned(
        &mut self,
        pending: &PendingFuture,
        reply: OwnedReply,
    ) -> Result<TypedRoot, Fault> {
        self.cancel.check().map_err(|_| Fault::Cancelled)?;
        self.heap.check_quarantine()?;
        let lease = pending
            .lease()
            .filter(|lease| {
                lease.lineage_id() == self.image.code.lineage_id()
                    && lease.epoch() <= self.image.epoch()
            })
            .ok_or(Fault::InvalidCompletion)?;
        let root = reply
            .encode(self, Arc::clone(lease))
            .map_err(output_failure)?;
        // A collection adapter can reenter script before returning its root.
        self.check_reentry_failure()
            .map_err(NativeFault::into_fault)
            .map_err(output_failure)?;
        self.cancel.check().map_err(|_| Fault::Cancelled)?;
        if root.ty() != pending.result() {
            return Err(output_failure(Fault::InvalidAggregateLayout));
        }
        Ok(root)
    }

    pub(super) fn materialize_pending_string(&mut self, text: &str) -> Result<GcSlot, Fault> {
        let len = u32::try_from(text.len()).map_err(|_| Fault::StringTooLong)?;
        let mut builder = StringBuilder::new_with_poll(len, |upcoming_bytes| {
            // SAFETY: the running (possibly just restored) banks hold all live
            // frame edges. The Rust text and builder do not borrow the heap.
            unsafe { self.poll_heap(upcoming_bytes) }
        })
        .map_err(|fault| match fault {
            Fault::Heap(GcError::LayoutOverflow) => Fault::StringTooLong,
            fault => fault,
        })?;
        let mut offset = 0;
        while offset < text.len() {
            self.check_cancel()?;
            let end = text.floor_char_boundary(offset.saturating_add(STRING_COPY_BYTES));
            builder.push(&text[offset..end]);
            offset = end;
        }
        self.check_cancel()?;
        Ok(self.heap.finish_string(builder)?)
    }
}

fn output_failure(fault: Fault) -> Fault {
    match fault {
        // A script Task records the cancellation reason on this exact fault.
        Fault::Cancelled => fault,
        fault => ConversionStage::Output.failure(fault),
    }
}

fn future_input_counts(body: &PreparedFunc) -> [usize; 2] {
    let [refs, scalars] = body.closure_captures.unwrap_or([0, 0]);
    [
        refs + body.ref_param_count,
        scalars + body.scalar_param_count,
    ]
}
