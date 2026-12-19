use super::Checker;
use crate::{
    catalog::interfaces,
    verify::{
        Budget, Rule, VerifyError,
        flow::{Effect, Window},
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
        let TyKind::Trait(view) = abi.interface.kind() else {
            return Err(Rule::Link.invalid("invalid dispatch view"));
        };
        interfaces::visible_view(self.product.graph(), self.owner, view)?;
        Rule::Link.require(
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
            interfaces::visible_view(self.product.graph(), self.owner, view)?;
            return Ok((local, view));
        }
        Err(Rule::Word.invalid("compact interface view slot"))
    }

    fn require_interface_view(
        &self,
        source: &NominalTy,
        target: &NominalTy,
        budget: &mut Budget<'_>,
    ) -> Result<u16, VerifyError> {
        let views = self.product.graph().ancestry(source)?;
        budget.work(views.len())?;
        // L4 bounds the verified preorder index to the u16 dispatch coordinate.
        views
            .iter()
            .position(|&view| view == target)
            .map(|index| index as u16)
            .ok_or(Rule::Word.invalid("compact interface upcast ancestry"))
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
        let call = self
            .layout
            .function
            .interface_calls
            .get(index as usize)
            .ok_or(Rule::Word.invalid("interface call descriptor index"))?;
        let signature = &interfaces::method(self.product.graph(), self.owner, call)?.signature;
        budget.work(signature.params.len())?;
        let args = &signature.params;

        let (read, source) = self.interface_local(receiver)?;
        // A contract can be shared by sites with different receiver views.
        let ancestor = if source == &call.interface {
            0
        } else {
            self.require_interface_view(source, &call.interface, budget)?
        };
        let write = self.layout.guarded_result_slot(
            &signature.result,
            result,
            next,
            "interface result does not match contract",
        )?;
        let mut inputs = self.window_inputs(args.iter(), bases, budget)?;
        inputs.ancestor = ancestor;
        Ok(Effect {
            reads: [Some(read), None, None],
            write,
            window: Window::Consume {
                inputs,
                mismatch: "uninitialized or mistyped interface argument",
            },
            ..Effect::default()
        })
    }
}
