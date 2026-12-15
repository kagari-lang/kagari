use super::Checker;
use crate::{
    catalog::interfaces,
    verify::{
        Budget, VerifyError,
        flow::{Effect, Window},
        require,
    },
    word::{Opcode, ResultSlot},
};
use kagari_exec::abi::representation::{SlotBank, SlotType};
use kagari_types::ty::{NominalTy, TyKind};

impl Checker<'_, '_> {
    pub(super) fn make_interface(
        &self,
        dst: u32,
        receiver: u32,
        bank: SlotBank,
        table: u32,
    ) -> Result<Effect, VerifyError> {
        let abi = self.product.interface_vtable(self.owner, table)?;
        require(
            bank == SlotBank::for_value(&abi.receiver),
            "compact interface receiver bank",
        )?;
        Ok(Effect {
            reads: [
                Some(self.layout.value(bank, receiver, &abi.receiver)?),
                None,
                None,
            ],
            write: Some(self.layout.value(SlotBank::Ref, dst, &abi.interface)?),
            ..Effect::default()
        })
    }

    pub(super) fn upcast_interface(
        &self,
        dst: u32,
        receiver: u32,
        budget: &mut Budget<'_>,
    ) -> Result<Effect, VerifyError> {
        let (read, source) = self.interface_local(receiver)?;
        let (write, target) = self.interface_local(dst)?;
        self.require_interface_view(source, target, budget)?;
        Ok(Effect {
            reads: [Some(read), None, None],
            write: Some(write),
            ..Effect::default()
        })
    }

    fn interface_local(&self, register: u32) -> Result<(u32, &NominalTy), VerifyError> {
        let (local, ty) = self.layout.local(SlotBank::Ref, register)?;
        if let SlotType::Value(ty) = ty
            && let TyKind::Trait(view) = ty.kind()
        {
            return Ok((local, view));
        }
        Err(VerifyError::InvalidProduct("compact interface view slot"))
    }

    fn require_interface_view(
        &self,
        source: &NominalTy,
        target: &NominalTy,
        budget: &mut Budget<'_>,
    ) -> Result<(), VerifyError> {
        let views =
            interfaces::upcast_targets(self.product.graph(), self.owner, source, budget.cancel)?;
        budget.work(views.len())?;
        require(views.contains(target), "compact interface upcast ancestry")
    }

    pub(super) fn call_interface(
        &mut self,
        receiver: u32,
        bases: [u32; 2],
        result: ResultSlot,
        index: u32,
        next: Option<Opcode>,
        budget: &mut Budget<'_>,
    ) -> Result<Effect, VerifyError> {
        let (call, declaration, method) = interfaces::call(
            self.product.graph(),
            self.owner,
            self.layout.function,
            index,
        )?;
        budget.work(method.signature.params.len())?;
        let signature = interfaces::call_signature(call, declaration, budget.cancel)?;
        let [_, args @ ..] = signature.params.as_slice() else {
            return Err(VerifyError::InvalidProduct(
                "compact interface call receiver",
            ));
        };

        let (read, source) = self.interface_local(receiver)?;
        if source != &call.interface {
            self.require_interface_view(source, &call.interface, budget)?;
        }
        Ok(Effect {
            reads: [Some(read), None, None],
            write: self.layout.guarded_result_slot(
                &signature.result,
                result,
                next,
                "interface result does not match contract",
            )?,
            window: Window::Consume {
                inputs: self.window_inputs(args.iter(), bases, budget)?,
                mismatch: "uninitialized or mistyped interface argument",
            },
            ..Effect::default()
        })
    }
}
