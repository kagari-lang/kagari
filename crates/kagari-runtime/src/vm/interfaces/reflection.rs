//! Entry through an existing boxed interface, using the current linked target.

use kagari_base::cancellation::CancellationToken;
use kagari_types::{scalar::BuiltinType, ty::Ty};

use crate::{
    code::{
        ClosureTarget,
        interfaces::{InterfaceTarget, ReflectedInterfaceCall},
    },
    heap::InterfaceReceiver,
    vm::{Argument, ExecutionError, Fault, TypedRoot, Value, Vm},
};

impl Vm {
    pub(crate) fn run_reflected_interface(
        &mut self,
        binding: &ReflectedInterfaceCall,
        receiver: &TypedRoot,
        tail: &[Argument<'_>],
        cancel: &CancellationToken,
    ) -> Result<Value, ExecutionError> {
        cancel.check().map_err(|_| Fault::Cancelled)?;
        self.adopt()?;
        if receiver.ty() != &binding.receiver
            || self.view.revision.code.lineage_id() != binding.lineage
        {
            return Err(Fault::InvalidInterface.into());
        }
        let boxed = self.heap.root_slot(receiver.root()).map_err(Fault::from)?;
        // SAFETY: the checked boxed interface remains rooted throughout the call.
        let (application, receiver) =
            unsafe { self.heap.interface(boxed) }.ok_or(Fault::InvalidInterface)?;
        let target = self
            .view
            .revision
            .interface_method(application, binding.source, binding.call)
            .ok_or(Fault::InvalidInterface)?;
        let signature = match target {
            InterfaceTarget::Script(ClosureTarget::Named(slot)) => {
                &self
                    .view
                    .revision
                    .function(slot)
                    .ok_or(Fault::InvalidInterface)?
                    .signature
            }
            InterfaceTarget::Script(ClosureTarget::Exact(index)) => {
                &self
                    .view
                    .revision
                    .code
                    .body(index)
                    .ok_or(Fault::InvalidInterface)?
                    .signature
            }
            InterfaceTarget::Native(slot) => &self.view.revision.native_call(slot).signature,
        };
        let receiver_type = signature.params.first().ok_or(Fault::InvalidInterface)?;
        let rooted;
        let receiver = match receiver {
            InterfaceReceiver::Ref(slot) => {
                if slot.is_null() {
                    return Err(Fault::InvalidInterface.into());
                }
                // SAFETY: the live, verified box owns this exact receiver edge.
                rooted = TypedRoot {
                    ty: receiver_type.clone(),
                    root: unsafe { self.heap.root(slot) }.map_err(Fault::from)?,
                };
                Argument::Ref(&rooted)
            }
            InterfaceReceiver::Scalar(0) if receiver_type == &Ty::builtin(BuiltinType::Unit) => {
                Argument::Unit
            }
            InterfaceReceiver::Scalar(bits) => Argument::Scalar(bits),
        };
        let mut arguments = Vec::new();
        arguments
            .try_reserve_exact(tail.len() + 1)
            .map_err(|_| Fault::AllocationFailure)?;
        arguments.push(receiver);
        arguments.extend_from_slice(tail);
        match target {
            InterfaceTarget::Script(ClosureTarget::Named(slot)) => {
                self.run_current(slot, &arguments, cancel)
            }
            InterfaceTarget::Script(ClosureTarget::Exact(index)) => {
                self.with_execution([0, 0], cancel, |execution| {
                    execution.reenter_exact(index, &arguments)
                })
            }
            InterfaceTarget::Native(slot) => {
                Ok(self.with_execution([0, 0], cancel, |execution| {
                    execution.call_native_selected(slot, &arguments)
                })?)
            }
        }
    }
}
