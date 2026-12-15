use super::Lowering;
use crate::bytecode::compact_emit::{
    EmitError, check_cancel, check_limit, function_error, slots::Slot,
};
use kagari_base::span::Span;
use kagari_bytecode::word::{Opcode, Operands, formatting::BuiltinFormat};
use kagari_exec::abi::representation::{SlotBank, SlotType};
use kagari_mir::instruction::MirValue;
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind, access::supports_array_repetition},
};

impl Lowering<'_, '_> {
    pub(super) fn make_array(
        &mut self,
        dst: MirValue,
        element: &Ty,
        elements: &[MirValue],
        span: Span,
    ) -> Result<(), EmitError> {
        let dst = self.slots.value(dst);
        if self.array_element(dst) != Some(element) {
            return Err(self.unsupported(span, "array destination exact element type"));
        }
        check_limit(
            elements.len(),
            u16::MAX as usize,
            "compact array element count",
        )
        .map_err(|error| function_error(self.function, span, error))?;
        let opcode = match SlotBank::for_value(element) {
            SlotBank::Ref => Opcode::MakeArrayRef,
            SlotBank::Scalar => Opcode::MakeArrayScalar,
        };
        let base = self.array_inputs(elements, element, span)?;
        self.asm.op(
            opcode,
            Operands::MakeArray {
                dst: dst.index,
                base,
                count: elements.len() as u32,
            },
            span,
        )
    }

    /// MIR already evaluated every element. A contiguous run of managed
    /// locals is rooted in the frame through allocation in every backend.
    /// Scalar locals may exist only in native registers.
    fn array_inputs(
        &mut self,
        elements: &[MirValue],
        element: &Ty,
        span: Span,
    ) -> Result<u32, EmitError> {
        let bank = SlotBank::for_value(element);
        if self.release
            && bank == SlotBank::Ref
            && let Some(&first) = elements.first()
        {
            let base = self.slots.value(first).index;
            let mut contiguous = true;
            for (offset, &value) in elements.iter().enumerate() {
                check_cancel(self.cancel)?;
                let slot = self.slots.value(value);
                if slot.bank != bank || slot.index != base + offset as u32 {
                    contiguous = false;
                    break;
                }
                if !matches!(self.slots.ty(slot), SlotType::Value(actual) if actual == element) {
                    return Err(self.unsupported(span, "array element exact type"));
                }
            }
            if contiguous {
                return Ok(base);
            }
        }
        let [refs, scalars] = self.stage(
            elements.iter().map(|&value| (value, element)),
            "array element exact type",
            span,
        )?;
        Ok(match bank {
            SlotBank::Ref => refs,
            SlotBank::Scalar => scalars,
        })
    }

    pub(super) fn array_repeat(
        &mut self,
        dst: MirValue,
        element: &Ty,
        value: MirValue,
        count: MirValue,
        span: Span,
    ) -> Result<(), EmitError> {
        let [dst, value, count] = [dst, value, count].map(|value| self.slots.value(value));
        let repeatable = match element.kind() {
            TyKind::Builtin(_) => !element.is_never(),
            TyKind::Tuple(_) => supports_array_repetition(element, |_| None, self.cancel),
            _ => false,
        };
        check_cancel(self.cancel)?;
        if !repeatable {
            return Err(self.unsupported(
                span,
                "array repeat requires an inhabited builtin or repeatable tuple element",
            ));
        }
        if self.array_element(dst) != Some(element)
            || !matches!(self.slots.ty(value), SlotType::Value(ty) if ty == element)
            || self.slots.ty(count) != &SlotType::Value(Ty::builtin(BuiltinType::U64))
        {
            return Err(self.unsupported(span, "array repeat exact operand types"));
        }
        let opcode = match value.bank {
            SlotBank::Ref => Opcode::ArrayRepeatRef,
            SlotBank::Scalar => Opcode::ArrayRepeatScalar,
        };
        self.asm.op(
            opcode,
            Operands::Abc {
                a: dst.index,
                b: value.index,
                c: count.index,
            },
            span,
        )
    }

    pub(super) fn format_builtin(
        &mut self,
        dst: Option<MirValue>,
        args: &[MirValue],
        debug: bool,
        span: Span,
    ) -> Result<(), EmitError> {
        let (Some(dst), [source]) = (dst, args) else {
            return Err(self.unsupported(span, "builtin formatting arity"));
        };
        let [dst, source] = [dst, *source].map(|value| self.slots.value(value));
        let unsupported = || self.unsupported(span, "builtin formatting slot types");
        if self.slots.ty(dst) != &SlotType::Value(Ty::builtin(BuiltinType::String)) {
            return Err(unsupported());
        }
        let SlotType::Value(ty) = self.slots.ty(source) else {
            return Err(unsupported());
        };
        let TyKind::Builtin(ty) = *ty.kind() else {
            return Err(unsupported());
        };
        let a = dst.index;
        let b = source.index;
        if ty == BuiltinType::String && !debug {
            return self
                .asm
                .op(Opcode::DisplayString, Operands::Ab { a, b }, span);
        }
        let c = BuiltinFormat { ty, debug }
            .encode()
            .ok_or_else(unsupported)?;
        self.asm
            .op(Opcode::FormatBuiltin, Operands::Abc { a, b, c }, span)
    }

    pub(super) fn str_concat(
        &mut self,
        dst: MirValue,
        array: MirValue,
        fragments: &[MirValue],
        span: Span,
    ) -> Result<(), EmitError> {
        let [dst, array] = [dst, array].map(|value| self.slots.value(value));
        let string = Ty::builtin(BuiltinType::String);
        if self.array_element(array) != Some(&string)
            || self.slots.ty(dst) != &SlotType::Value(string.clone())
        {
            return Err(self.unsupported(span, "StrConcatN exact destination and array types"));
        }
        let base = self.array_inputs(fragments, &string, span)?;
        self.asm.op(
            Opcode::StrConcatN,
            Operands::StrConcatN {
                dst: dst.index,
                base,
                array: array.index,
                count: fragments.len() as u32,
            },
            span,
        )
    }

    pub(super) fn string_parts_join(
        &mut self,
        dst: Option<MirValue>,
        args: &[MirValue],
        span: Span,
    ) -> Result<(), EmitError> {
        let (Some(dst), [parts, separator]) = (dst, args) else {
            return Err(self.unsupported(
                span,
                "StringPartsJoin requires a destination and two arguments",
            ));
        };
        let [dst, parts, separator] =
            [dst, *parts, *separator].map(|value| self.slots.value(value));
        let string = Ty::builtin(BuiltinType::String);
        if self.array_element(parts) != Some(&string)
            || ![dst, separator]
                .iter()
                .all(|&slot| matches!(self.slots.ty(slot), SlotType::Value(ty) if ty == &string))
        {
            return Err(self.unsupported(span, "StringPartsJoin exact operand types"));
        }
        self.asm.op(
            Opcode::StringPartsJoin,
            Operands::Abc {
                a: dst.index,
                b: parts.index,
                c: separator.index,
            },
            span,
        )
    }

    pub(super) fn array_access(
        &mut self,
        store: bool,
        array: MirValue,
        index: MirValue,
        value: MirValue,
        span: Span,
    ) -> Result<(), EmitError> {
        let [array, index, value] = [array, index, value].map(|value| self.slots.value(value));
        let element = self
            .array_element(array)
            .ok_or_else(|| self.unsupported(span, "indexing without exact array type"))?;
        if !matches!(self.slots.ty(index), SlotType::Value(ty) if ty.is_integer())
            || !matches!(self.slots.ty(value), SlotType::Value(ty) if ty == element && !ty.is_never())
        {
            return Err(self.unsupported(span, "array access exact operand types"));
        }
        let opcode = match (store, value.bank) {
            (false, SlotBank::Scalar) => Opcode::ArrayGetScalar,
            (false, SlotBank::Ref) => Opcode::ArrayGetRef,
            (true, SlotBank::Scalar) => Opcode::ArraySetScalar,
            (true, SlotBank::Ref) => Opcode::ArraySetRef,
        };
        self.asm.op(
            opcode,
            Operands::Abc {
                a: array.index,
                b: index.index,
                c: value.index,
            },
            span,
        )
    }

    fn array_element(&self, slot: Slot) -> Option<&Ty> {
        if let SlotType::Value(ty) = self.slots.ty(slot)
            && let TyKind::Array(element) = ty.kind()
        {
            Some(element)
        } else {
            None
        }
    }
}
