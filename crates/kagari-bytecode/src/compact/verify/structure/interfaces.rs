use super::Checker;
use crate::compact::{
    catalog::interfaces,
    program::SlotBank,
    verify::{
        Budget, VerifyError,
        flow::{Effect, Window},
        require,
    },
    word::ResultSlot,
};

impl Checker<'_, '_> {
    pub(super) fn make_interface(
        &self,
        dst: u32,
        receiver: u32,
        table: u32,
    ) -> Result<Effect, VerifyError> {
        require(
            !self.layout.function.is_async,
            "interface construction outside synchronous body",
        )?;
        let table = self
            .product
            .module(self.owner)
            .vtables
            .get(table as usize)
            .ok_or(VerifyError::InvalidProduct(
                "compact interface vtable index",
            ))?;
        let abi = interfaces::applied_abi(self.product.graph(), self.owner, &table.application)?;
        Ok(Effect {
            reads: [
                Some(self.layout.value(SlotBank::Ref, receiver, &abi.for_type)?),
                None,
                None,
            ],
            write: Some(self.layout.value(SlotBank::Ref, dst, &abi.trait_type)?),
            ..Effect::default()
        })
    }

    pub(super) fn call_interface(
        &mut self,
        receiver: u32,
        bases: [u32; 2],
        result: ResultSlot,
        index: u32,
        budget: &mut Budget<'_>,
    ) -> Result<Effect, VerifyError> {
        require(
            !self.layout.function.is_async,
            "interface call outside synchronous body",
        )?;
        let (call, declaration, method) = interfaces::call(
            self.product.graph(),
            self.owner,
            &self.layout.function.identity,
            index,
        )?;
        budget.work(method.signature.params.len())?;
        let signature = interfaces::call_signature(call, declaration, budget.cancel)?;
        let [self_ty, args @ ..] = signature.params.as_slice() else {
            return Err(VerifyError::InvalidProduct(
                "compact interface call receiver",
            ));
        };

        Ok(Effect {
            reads: [
                Some(self.layout.value(SlotBank::Ref, receiver, self_ty)?),
                None,
                None,
            ],
            write: self.layout.result_slot(
                &signature.result,
                result,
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
