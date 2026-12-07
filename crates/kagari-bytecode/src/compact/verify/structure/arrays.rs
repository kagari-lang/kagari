use super::{Checker, Layout};
use crate::compact::{
    catalog::strings::display_member,
    program::{SlotBank, SlotType},
    verify::{
        Budget, VerifyError,
        flow::{Effect, Window},
        require,
    },
    word::Opcode,
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use std::iter::repeat_n;

impl Checker<'_, '_> {
    pub(super) fn load_string(&self, dst: u32, index: u32) -> Result<u32, VerifyError> {
        require(
            !self.layout.function.is_async,
            "string literal outside synchronous body",
        )?;
        let literal = self
            .product
            .module(self.owner)
            .constants
            .get(index as usize)
            .ok_or(VerifyError::InvalidProduct("constant index"))?;
        require(literal.string().is_some(), "string literal constant type")?;
        self.layout
            .value(SlotBank::Ref, dst, &Ty::builtin(BuiltinType::String))
    }

    pub(super) fn make_array(
        &mut self,
        bank: SlotBank,
        dst: u32,
        base: u32,
        count: usize,
        budget: &mut Budget<'_>,
    ) -> Result<Effect, VerifyError> {
        require(
            !self.layout.function.is_async,
            "array construction outside synchronous body",
        )?;
        let (local, element) = self.layout.array(dst)?;
        require(
            bank == SlotBank::for_value(element),
            "array construction element bank",
        )?;
        let bases = match bank {
            SlotBank::Ref => [base, 0],
            SlotBank::Scalar => [0, base],
        };
        Ok(Effect {
            write: Some(local),
            window: Window::Consume {
                inputs: self.window_inputs(repeat_n(element, count), bases, budget)?,
                mismatch: "uninitialized or mistyped array element",
            },
            ..Effect::default()
        })
    }

    pub(super) fn array_repeat(
        &self,
        bank: SlotBank,
        dst: u32,
        src: u32,
        count: u32,
    ) -> Result<Effect, VerifyError> {
        require(
            !self.layout.function.is_async,
            "array construction outside synchronous body",
        )?;
        let (local, element) = self.layout.array(dst)?;
        // Builtins (including immutable String) are a subset of the shared
        // repetition rule. Do not admit composite values without payload checks.
        require(
            matches!(element.kind(), TyKind::Builtin(_)) && !element.is_never(),
            "array repeat requires an inhabited builtin element",
        )?;
        require(
            bank == SlotBank::for_value(element),
            "array repeat element bank",
        )?;
        let src = self.layout.value(bank, src, element)?;
        let count = self.layout.scalar(count, BuiltinType::U64)?;
        Ok(Effect {
            reads: [Some(src), Some(count), None],
            write: Some(local),
            ..Effect::default()
        })
    }

    pub(super) fn display_string(&self, dst: u32, source: u32) -> Result<Effect, VerifyError> {
        require(
            !self.layout.function.is_async,
            "String display outside synchronous body",
        )?;
        display_member(self.product.graph(), self.owner)?;
        let string = Ty::builtin(BuiltinType::String);
        Ok(Effect {
            reads: [
                Some(self.layout.value(SlotBank::Ref, source, &string)?),
                None,
                None,
            ],
            write: Some(self.layout.value(SlotBank::Ref, dst, &string)?),
            ..Effect::default()
        })
    }

    pub(super) fn str_concat(
        &mut self,
        dst: u32,
        base: u32,
        array: u32,
        count: usize,
        budget: &mut Budget<'_>,
    ) -> Result<Effect, VerifyError> {
        let string = Ty::builtin(BuiltinType::String);
        let (_, element) = self.layout.array(array)?;
        require(
            element == &string,
            "StrConcatN requires exact array of String",
        )?;
        let mut effect = self.make_array(SlotBank::Ref, array, base, count, budget)?;
        effect.temporary_write = effect.write;
        effect.write = Some(self.layout.value(SlotBank::Ref, dst, &string)?);
        Ok(effect)
    }

    pub(super) fn string_parts_join(
        &self,
        dst: u32,
        parts: u32,
        separator: u32,
    ) -> Result<Effect, VerifyError> {
        require(
            !self.layout.function.is_async,
            "string join outside synchronous body",
        )?;
        let string = Ty::builtin(BuiltinType::String);
        let (parts, element) = self.layout.array(parts)?;
        require(
            element == &string,
            "string join requires exact array of String",
        )?;
        Ok(Effect {
            reads: [
                Some(parts),
                Some(self.layout.value(SlotBank::Ref, separator, &string)?),
                None,
            ],
            write: Some(self.layout.value(SlotBank::Ref, dst, &string)?),
            ..Effect::default()
        })
    }

    pub(super) fn array_access(
        &self,
        opcode: Opcode,
        array: u32,
        index: u32,
        value: u32,
    ) -> Result<Effect, VerifyError> {
        require(
            !self.layout.function.is_async,
            "array access outside synchronous body",
        )?;
        let (array, element) = self.layout.array(array)?;
        let (index, ty) = self.layout.local(SlotBank::Scalar, index)?;
        require(
            matches!(ty, SlotType::Value(ty) if ty.is_integer()),
            "array index must be an integer value",
        )?;
        let bank = match opcode {
            Opcode::ArrayGetScalar | Opcode::ArraySetScalar => SlotBank::Scalar,
            _ => SlotBank::Ref,
        };
        let value = self.layout.value(bank, value, element)?;
        let mut effect = Effect {
            reads: [Some(array), Some(index), None],
            ..Effect::default()
        };
        if matches!(opcode, Opcode::ArrayGetScalar | Opcode::ArrayGetRef) {
            effect.write = Some(value);
        } else {
            effect.reads[2] = Some(value);
        }
        Ok(effect)
    }
}

impl<'a> Layout<'a> {
    fn array(self, reg: u32) -> Result<(u32, &'a Ty), VerifyError> {
        let (local, slot) = self.local(SlotBank::Ref, reg)?;
        let element = slot.array_element().ok_or(VerifyError::InvalidProduct(
            "array operand requires exact array value",
        ))?;
        Ok((local, element))
    }
}
