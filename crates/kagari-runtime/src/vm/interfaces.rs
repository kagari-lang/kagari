mod reflection;

use kagari_bytecode::word::read::PreparedInstruction;
use kagari_exec::abi::representation::SlotBank;

use crate::{
    code::{ClosureTarget, PreparedFunc, interfaces::InterfaceTarget},
    heap::{GcSlot, InterfaceReceiver},
};

use super::{
    CallFrame, Execution, Fault,
    call::{CallHandoff, CallPrefix, Reply, ScriptCall},
    native::guard::GuardFloor,
};

pub(super) enum InterfaceDispatch<'a> {
    /// Continue in the active interpreter after substitution or frame setup.
    InBatch(&'a PreparedFunc),
    Script,
    CompletedNative(Reply),
}

#[derive(Clone, Copy)]
pub(super) enum InterfaceMode {
    /// Active, unobserved interpreter. Resolve the actual target before batching.
    Batch {
        native_enabled: bool,
    },
    Interpreter,
    Native(Option<GuardFloor>),
}

impl<'image> Execution<'image> {
    pub(super) fn make_interface(
        &mut self,
        frame: CallFrame,
        dst: u32,
        receiver: u32,
        bank: SlotBank,
        application: u32,
    ) -> Result<(), Fault> {
        let base = frame.ref_base as usize;
        let receiver = match bank {
            SlotBank::Ref => InterfaceReceiver::Ref(self.scratch.refs[base + receiver as usize]),
            SlotBank::Scalar => InterfaceReceiver::Scalar(
                self.scratch.scalars[frame.scalar_base as usize + receiver as usize],
            ),
        };
        self.publish_interface(base + dst as usize, application, receiver)
    }

    pub(super) fn upcast_interface(
        &mut self,
        frame: CallFrame,
        dst: u32,
        source: u32,
    ) -> Result<(), Fault> {
        let base = frame.ref_base as usize;
        let boxed = self.scratch.refs[base + source as usize];
        // SAFETY: the verified source local keeps the box live.
        let (application, receiver) =
            unsafe { self.heap.interface(boxed) }.ok_or(Fault::InvalidInterface)?;
        let body = self.body(frame);
        let target = self
            .image
            .interface_view(
                application,
                body.interface_view(source),
                body.interface_view(dst),
            )
            .ok_or(Fault::InvalidInterface)?;
        if receiver.is_null() {
            return Err(Fault::InvalidInterface);
        }
        if target == application {
            self.scratch.refs[base + dst as usize] = boxed;
            return Ok(());
        }
        self.publish_interface(base + dst as usize, target, receiver)
    }

    fn publish_interface(
        &mut self,
        dst: usize,
        application: u32,
        receiver: InterfaceReceiver,
    ) -> Result<(), Fault> {
        // SAFETY: the source local is still rooted, and retains its receiver
        // even during an in-place upcast. Publish only after allocation succeeds.
        self.scratch.refs[dst] = unsafe { self.box_interface(application, receiver) }?;
        Ok(())
    }

    pub(super) fn box_native_interface(
        &mut self,
        application: u32,
        receiver: InterfaceReceiver,
    ) -> Result<GcSlot, Fault> {
        let InterfaceReceiver::Ref(slot) = receiver else {
            // SAFETY: a scalar carries no edge across allocation admission.
            return unsafe { self.box_interface(application, receiver) };
        };
        self.with_temp_roots(|execution| {
            let root = execution.heap.scoped_reserve(1)?;
            // SAFETY: the Native result is live; reserving its root cannot collect.
            unsafe { execution.heap.scoped_set(root, slot) };
            // SAFETY: the receiver is now rooted through allocation admission.
            unsafe { execution.box_interface(application, receiver) }
        })
    }

    /// # Safety
    /// A reference receiver must stay rooted through allocation admission.
    unsafe fn box_interface(
        &mut self,
        application: u32,
        receiver: InterfaceReceiver,
    ) -> Result<GcSlot, Fault> {
        let (refs, scalars) = receiver.banks();
        self.poll_tail([refs.len(), scalars.len()])?;
        // SAFETY: the receiver root spans admission and allocation. The caller
        // publishes the new box before its next allocation safepoint.
        Ok(unsafe { self.heap.alloc_interface(application, receiver) }?)
    }

    #[inline(never)]
    pub(super) fn call_interface(
        &mut self,
        caller: CallFrame,
        caller_body: &PreparedFunc,
        instruction: &PreparedInstruction,
        mode: InterfaceMode,
    ) -> Result<InterfaceDispatch<'image>, Fault> {
        self.check_cancel()?;
        let receiver = instruction.a();
        let bases = [instruction.b(), instruction.c()];
        let ext = instruction.extension();
        let contract = ext.interface_contract();
        let result = ext.interface_result().ok_or(Fault::InvalidEntry)?;
        let source = caller_body.interface_view(receiver);
        let call = caller_body.interface_call(contract);
        let boxed = self.scratch.refs[caller.ref_base as usize + receiver as usize];
        // SAFETY: the boxed local is rooted and admission does not collect.
        let (application, receiver) =
            unsafe { self.heap.interface(boxed) }.ok_or(Fault::InvalidInterface)?;
        // The site is frame-local, but every boxed witness selects its target
        // in the current execution image. Actor heaps cannot cross lineages.
        let image = self.image;
        let target = if matches!(mode, InterfaceMode::Batch { .. })
            && let Some(slot) = call.known(caller.pc, application)
        {
            InterfaceTarget::Script(ClosureTarget::Named(slot))
        } else {
            image
                .interface_method(application, source, call)
                .ok_or(Fault::InvalidInterface)?
        };
        if receiver.is_null() {
            return Err(Fault::InvalidInterface);
        }
        let (index, body) = match target {
            InterfaceTarget::Script(ClosureTarget::Named(slot)) => image
                .code
                .direct_target(slot)
                .expect("linked interface method"),
            InterfaceTarget::Script(ClosureTarget::Exact(index)) => (
                index,
                image.code.body(index).expect("linked interface target"),
            ),
            InterfaceTarget::Native(slot) => {
                let linked = image.native_call(slot);
                if let InterfaceReceiver::Ref(slot) = receiver {
                    let ty = linked
                        .signature
                        .params
                        .first()
                        .ok_or(Fault::InvalidInterface)?;
                    self.validate_host_entry(slot, ty)?;
                }
                self.prepare_arguments(caller, caller_body, None, bases[0], 0)?;
                let handoff = CallHandoff::new(caller_body, caller, bases)
                    .stage_interface_receiver(
                        self.scratch,
                        receiver,
                        linked.argument_counts,
                        self.limits,
                    )?;
                return self
                    .call_linked_native_at(
                        caller,
                        result,
                        linked,
                        handoff,
                        match mode {
                            InterfaceMode::Native(floor) => floor,
                            _ => None,
                        },
                    )
                    .map(InterfaceDispatch::CompletedNative);
            }
        };
        // Even a Script method that ignores self must not accept a revoked
        // receiver. Ingress does not acquire the mapped method's loan.
        if let InterfaceReceiver::Ref(slot) = receiver {
            let ty = body
                .signature
                .params
                .first()
                .ok_or(Fault::InvalidInterface)?;
            self.validate_host_entry(slot, ty)?;
        }
        if caller_body.needs_transfer(body) {
            let prefix = usize::from(matches!(receiver, InterfaceReceiver::Ref(_)));
            self.prepare_arguments(caller, caller_body, Some(body), bases[0], prefix)?;
        }
        let script = || ScriptCall {
            index,
            body,
            retained: None,
            prefix: CallPrefix::Interface(receiver),
        };
        // A miss cannot commit the receiver prefix or consume user arguments.
        // Ordinary admission then owns bank growth and precise failures.
        let batch = matches!(mode, InterfaceMode::Batch { native_enabled } if
            !native_enabled || self.select_native_entry(None, index, body).is_none());
        if !batch
            || CallHandoff::new(caller_body, caller, bases)
                .try_enter_active(self.scratch, script(), result, caller_body)
                .is_none()
        {
            self.admit_script_call(
                caller_body,
                CallHandoff::new(caller_body, caller, bases),
                script(),
                result,
                matches!(mode, InterfaceMode::Native(_)),
            )?;
        }
        Ok(if batch {
            InterfaceDispatch::InBatch(body)
        } else {
            InterfaceDispatch::Script
        })
    }
}
