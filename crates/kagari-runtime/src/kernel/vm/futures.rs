//! Exact cold Future admission and the Await continuation boundary.

use std::sync::Arc;

use kagari_bytecode::compact::word::ResultSlot;
use kagari_types::{
    language::binding::future_declaration,
    ty::{NominalTy, Ty},
};

use crate::kernel::{
    code::{BodyIndex, CodeLease, PreparedFunc},
    heap::{GcError, GcSlot, storage::StringBuilder},
    task::{Completion, PendingFuture, PendingOutcome},
};

use super::{
    CallFrame, Execution, Fault, PendingAwait, ReturnTo, TypedRoot, Vm,
    call::{CallHandoff, CallPrefix, Captures, ScriptCall},
    poll_heap,
};

const STRING_COPY_BYTES: usize = 4096;

pub(super) enum Await {
    Ready,
    Entered,
    Pending(PendingAwait),
}

impl Vm {
    /// Private exact input for source-free task and completion driving.
    pub(in crate::kernel) fn pending_future(
        &mut self,
        output: Ty,
    ) -> Result<(TypedRoot, Completion), Fault> {
        let (pending, completion) = PendingFuture::new(output)?;
        Ok((self.bind_pending_future(pending)?, completion))
    }

    pub(in crate::kernel) fn pending_string_waiter(
        &mut self,
        completion: &Completion,
    ) -> Result<TypedRoot, Fault> {
        self.bind_pending_future(completion.string_waiter()?)
    }

    fn bind_pending_future(&mut self, pending: PendingFuture) -> Result<TypedRoot, Fault> {
        let ty = Ty::native_object(NominalTy {
            declaration: future_declaration(),
            arguments: vec![pending.result().clone()],
            associated_types: Default::default(),
        });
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
        self.poll()?;
        let lease = self.frame_lease(frame).clone();
        let body = lease.body(target).expect("linked Future body");
        let r = frame.ref_base as usize + bases[0] as usize;
        let s = frame.scalar_base as usize + bases[1] as usize;
        let [ref_count, scalar_count] = future_input_counts(body);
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
        self.cancel.check().map_err(|_| Fault::Cancelled)?;
        // SAFETY: scheduler admission retained and reserved a same-actor Future.
        let (lease, target) =
            unsafe { self.heap.queued_script_future(slot) }.ok_or(Fault::FutureClaimed)?;
        self.call_future(None, slot, lease, target, ResultSlot::Unit)?;
        self.poll()
    }

    pub(super) fn await_future(
        &mut self,
        frame: CallFrame,
        operand: u32,
        result: ResultSlot,
    ) -> Result<Await, Fault> {
        self.poll()?;
        if self.in_static_initializer() {
            return Err(Fault::SuspensionUnavailable);
        }
        let slot = self.scratch.refs[frame.ref_base as usize + operand as usize];
        // SAFETY: the operand is an initialized Future ref of the active frame.
        if let Some((lease, target)) = unsafe { self.heap.script_future(slot) } {
            self.call_future(Some(frame), slot, lease, target, result)?;
            return Ok(Await::Entered);
        }
        // SAFETY: same rooted operand, and no operation has run since lookup.
        let pending =
            unsafe { self.heap.claim_pending_future(slot) }.ok_or(Fault::FutureClaimed)?;
        if let Some(outcome) = pending.outcome() {
            self.write_await_result(frame, result, outcome)?;
            return Ok(Await::Ready);
        }
        Ok(Await::Pending(PendingAwait {
            future: slot,
            result,
            wait: pending.wait(),
            pending,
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
        self.cancel.check().map_err(|_| Fault::Cancelled)?;
        call.enter(self.scratch);
        // SAFETY: the leased body and both capture banks now belong to Scratch.
        unsafe { self.heap.claim_script_future(slot) };
        Ok(())
    }

    pub(super) fn resume_await(&mut self, pending: &PendingAwait) -> Result<(), Fault> {
        self.cancel.check().map_err(|_| Fault::Cancelled)?;
        let frame = *self.scratch.frames.last().expect("awaiting frame");
        let outcome = pending
            .pending
            .outcome()
            .ok_or(Fault::SuspensionUnavailable)?;
        self.write_await_result(frame, pending.result, outcome)?;
        self.advance(self.body(frame).instruction(frame.word_pc()).next_pc);
        Ok(())
    }

    fn write_await_result(
        &mut self,
        frame: CallFrame,
        result: ResultSlot,
        outcome: PendingOutcome,
    ) -> Result<(), Fault> {
        self.cancel.check().map_err(|_| Fault::Cancelled)?;
        match (result, outcome) {
            (_, PendingOutcome::Cancelled) => return Err(Fault::Cancelled),
            (ResultSlot::Unit, PendingOutcome::Unit) => {}
            (ResultSlot::Scalar(slot), PendingOutcome::Scalar(bits)) => {
                self.scratch.scalars[frame.scalar_base as usize + slot as usize] = bits;
            }
            (ResultSlot::Ref(slot), PendingOutcome::String(text)) => {
                let value = self.materialize_pending_string(&text)?;
                // No safepoint between allocation and rooting in the bank.
                self.scratch.refs[frame.ref_base as usize + slot as usize] = value;
            }
            _ => return Err(Fault::InvalidEntry),
        }
        Ok(())
    }

    fn materialize_pending_string(&mut self, text: &str) -> Result<GcSlot, Fault> {
        let len = u32::try_from(text.len()).map_err(|_| Fault::StringTooLong)?;
        let mut builder = StringBuilder::new_with_poll(len, |upcoming_bytes| {
            // SAFETY: the running (possibly just restored) banks hold all live
            // frame edges. The Rust text and builder do not borrow the heap.
            unsafe { poll_heap(self.heap, &self.scratch.refs, self.cancel, upcoming_bytes) }
        })
        .map_err(|fault| match fault {
            Fault::Heap(GcError::LayoutOverflow) => Fault::StringTooLong,
            fault => fault,
        })?;
        let mut offset = 0;
        while offset < text.len() {
            self.poll()?;
            let end = text.floor_char_boundary(offset.saturating_add(STRING_COPY_BYTES));
            builder.push(&text[offset..end]);
            offset = end;
        }
        self.cancel.check().map_err(|_| Fault::Cancelled)?;
        Ok(self.heap.finish_string(builder)?)
    }
}

fn future_input_counts(body: &PreparedFunc) -> [usize; 2] {
    let [refs, scalars] = body.closure_captures.unwrap_or([0, 0]);
    [
        refs + body.ref_param_count,
        scalars + body.scalar_param_count,
    ]
}
