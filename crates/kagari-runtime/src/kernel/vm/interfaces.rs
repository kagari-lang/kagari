use kagari_bytecode::compact::word::ResultSlot;

use crate::kernel::{code::interfaces::InterfaceTarget, heap::GcSlot, host::HostFault};

use super::{
    CallFrame, Execution, Fault, ReturnTo,
    call::{CallPrefix, ScriptCall},
};

pub(super) enum InterfaceDispatch {
    EnteredScript,
    CompletedNative,
}

impl Execution<'_> {
    pub(super) fn make_interface(
        &mut self,
        frame: CallFrame,
        dst: u32,
        receiver: u32,
        application: u32,
    ) -> Result<(), Fault> {
        self.poll()?;
        let base = frame.ref_base as usize;
        let receiver = self.scratch.refs[base + receiver as usize];
        self.publish_interface(base + dst as usize, application, receiver)
    }

    pub(super) fn upcast_interface(
        &mut self,
        frame: CallFrame,
        dst: u32,
        source: u32,
    ) -> Result<(), Fault> {
        self.poll()?;
        let base = frame.ref_base as usize;
        let boxed = self.scratch.refs[base + source as usize];
        // SAFETY: the verified source local keeps the box live through the poll.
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

    pub(super) fn publish_interface(
        &mut self,
        dst: usize,
        application: u32,
        receiver: GcSlot,
    ) -> Result<(), Fault> {
        self.scratch.refs[dst] = self.box_interface(application, receiver)?;
        Ok(())
    }

    pub(super) fn box_interface(
        &mut self,
        application: u32,
        receiver: GcSlot,
    ) -> Result<GcSlot, Fault> {
        // SAFETY: the receiver is rooted by a verified local, its source box,
        // or a Native result root. A direct Host proxy needs a retention check;
        // a script struct does not require a graph walk.
        if let Some(handle) = unsafe { self.heap.host_handle(receiver) } {
            self.host
                .as_ref()
                .ok_or(HostFault::MissingSchema)?
                .check_retention(handle)?;
        }
        // SAFETY: allocation cannot collect before the destination is rooted.
        Ok(unsafe { self.heap.alloc_interface(application, receiver) }?)
    }

    pub(super) fn call_interface(
        &mut self,
        caller: CallFrame,
        receiver: u32,
        contract: u32,
        bases: [u32; 2],
        result: ResultSlot,
    ) -> Result<InterfaceDispatch, Fault> {
        let caller_body = self.body(caller);
        let source = caller_body.interface_view(receiver);
        let call = caller_body.interface_call(contract);
        let boxed = self.scratch.refs[caller.ref_base as usize + receiver as usize];
        // SAFETY: the boxed local is rooted and admission does not collect.
        let (application, receiver) =
            unsafe { self.heap.interface(boxed) }.ok_or(Fault::InvalidInterface)?;
        // The site is frame-local, but every boxed witness selects its target
        // in the current execution image. Actor heaps cannot cross lineages.
        let image = self.image;
        let target = image
            .interface_method(application, source, call)
            .ok_or(Fault::InvalidInterface)?;
        if receiver.is_null() {
            return Err(Fault::InvalidInterface);
        }
        let handoff = self.call_handoff(caller, bases);
        let slot = match target {
            InterfaceTarget::Script(slot) => slot,
            InterfaceTarget::Native(slot) => {
                let linked = image.native_call(slot);
                let handoff = handoff.stage_interface_receiver(
                    self.scratch,
                    receiver,
                    linked.argument_counts[0],
                    self.limits,
                )?;
                self.call_linked_native(caller, result, linked, handoff)?;
                return Ok(InterfaceDispatch::CompletedNative);
            }
        };
        let index = image.body_index(slot).expect("linked interface method");
        let body = image.code.body(index).expect("linked interface target");
        handoff
            .reserve(
                self.scratch,
                ScriptCall {
                    index,
                    body,
                    retained: None,
                    prefix: CallPrefix::Interface(receiver),
                },
                ReturnTo::Caller(result),
                self.limits,
            )?
            .enter(self.scratch);
        Ok(InterfaceDispatch::EnteredScript)
    }
}
