use super::{Checker, Layout};
use crate::{
    catalog::strings::format_member,
    verify::{
        Budget, VerifyError,
        flow::{Effect, Window},
        require,
    },
    word::{Opcode, formatting::BuiltinFormat},
};
use kagari_exec::abi::representation::{SlotBank, SlotType};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind, access::supports_array_repetition},
};
use std::iter::repeat_n;

impl Checker<'_, '_> {
    pub(super) fn load_string(&self, dst: u32, index: u32) -> Result<u32, VerifyError> {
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
        let (local, element) = self.layout.array(dst)?;
        require(
            bank == SlotBank::for_value(element),
            "array construction element bank",
        )?;
        if bank == SlotBank::Ref && count != 0 && (base as usize) < self.layout.function.refs.len()
        {
            budget.operands(count)?;
            budget.work(count)?;
            require(!element.is_never(), "uninhabited array element")?;
            // Both base and count are decoded u16 operands.
            let inputs = base..base + count as u32;
            for index in inputs.clone() {
                self.layout.value(bank, index, element)?;
            }
            return Ok(Effect {
                write: Some(local),
                window: Window::LocalRefs(inputs),
                ..Effect::default()
            });
        }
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
        budget: &mut Budget<'_>,
    ) -> Result<Effect, VerifyError> {
        let (local, element) = self.layout.array(dst)?;
        let repeatable = match element.kind() {
            TyKind::Builtin(_) => !element.is_never(),
            TyKind::Tuple(_) => {
                let nodes = element
                    .wire_node_count(None)
                    .map_err(|_| VerifyError::Limit("array repeat tuple type"))?;
                budget.work(nodes)?;
                // Nominal enum payloads aren't part of this structural subset.
                let repeatable = supports_array_repetition(element, |_| None, budget.cancel);
                budget.check()?;
                repeatable
            }
            _ => false,
        };
        require(
            repeatable,
            "array repeat requires an inhabited builtin or repeatable tuple element",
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

    pub(super) fn format_builtin(
        &self,
        dst: u32,
        source: u32,
        format: BuiltinFormat,
    ) -> Result<Effect, VerifyError> {
        format_member(self.product.graph(), self.owner, format.protocol())?;
        let output = Ty::builtin(BuiltinType::String);
        let input = Ty::builtin(format.ty);
        Ok(Effect {
            reads: [
                Some(
                    self.layout
                        .value(SlotBank::for_value(&input), source, &input)?,
                ),
                None,
                None,
            ],
            write: Some(self.layout.value(SlotBank::Ref, dst, &output)?),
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
