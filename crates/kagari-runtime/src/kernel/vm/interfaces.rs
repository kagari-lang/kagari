use kagari_bytecode::compact::word::ResultSlot;

use super::{
    CallFrame, Execution, Fault, ReturnTo,
    call::{CallPrefix, ScriptCall},
};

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
        // SAFETY: the concrete receiver is live as a verified local through
        // the poll. Allocation won't collect before the box is rooted.
        self.scratch.refs[base + dst as usize] =
            unsafe { self.heap.alloc_interface(application, receiver) }?;
        Ok(())
    }

    pub(super) fn call_interface(
        &mut self,
        caller: CallFrame,
        receiver: u32,
        contract: u32,
        bases: [u32; 2],
        result: ResultSlot,
    ) -> Result<(), Fault> {
        let boxed = self.scratch.refs[caller.ref_base as usize + receiver as usize];
        // SAFETY: the boxed local is rooted and admission does not collect.
        let (application, receiver) =
            unsafe { self.heap.interface(boxed) }.ok_or(Fault::InvalidInterface)?;
        // The site is frame-local, but every boxed witness selects its target
        // in the current execution image. Actor heaps cannot cross lineages.
        let call = self.body(caller).interface_call(contract);
        let method = self
            .image
            .interface_method(application, call)
            .ok_or(Fault::InvalidInterface)?;
        let index = self
            .image
            .body_index(method.target)
            .ok_or(Fault::InvalidInterface)?;
        let body = self
            .image
            .code
            .body(index)
            .expect("linked interface target");
        if receiver.is_null() || !method.matches(call, &body.signature) {
            return Err(Fault::InvalidInterface);
        }
        let handoff = self.call_handoff(caller, bases);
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
        Ok(())
    }
}
