use super::Lowering;
use crate::bytecode::compact_emit::{EmitError, function_error};
use kagari_base::span::Span;
use kagari_bytecode::word::{Opcode, Operands};
use kagari_exec::{
    abi::representation::{SlotBank, SlotType},
    native_import::{NativeImport, foundation::FoundationNative},
};
use kagari_mir::instruction::MirValue;
use kagari_types::ty::{Ty, TyKind};

impl Lowering<'_, '_> {
    pub(super) fn make_range(
        &mut self,
        dst: MirValue,
        start: Option<MirValue>,
        end: Option<MirValue>,
        ty: &Ty,
        span: Span,
    ) -> Result<(), EmitError> {
        let TyKind::Range(item, kind) = ty.kind() else {
            return Err(self.unsupported(span, "exact Range type"));
        };
        let dst = self.slots.value(dst);
        let [start, end] = [start, end].map(|value| value.map(|value| self.slots.value(value)));
        if dst.bank != SlotBank::Ref
            || self.slots.ty(dst) != &SlotType::Value(ty.clone())
            || [start, end].into_iter().flatten().any(|slot| {
                slot.bank != SlotBank::Scalar
                    || self.slots.ty(slot) != &SlotType::Value(item.as_ref().clone())
            })
        {
            return Err(self.unsupported(span, "Range constructor exact slot types"));
        }
        self.asm.op(
            Opcode::MakeRange,
            Operands::MakeRange {
                dst: dst.index,
                start: start.map(|slot| slot.index),
                end: end.map(|slot| slot.index),
                kind: *kind,
            },
            span,
        )
    }

    pub(super) fn range_bound(
        &mut self,
        dst: Option<MirValue>,
        native: &NativeImport,
        args: &[MirValue],
        span: Span,
    ) -> Result<(), EmitError> {
        let (Some(dst), [range, upper], [range_ty, upper_ty], TyKind::Enum(bound)) = (
            dst,
            args,
            native.signature.params.as_slice(),
            native.signature.result.kind(),
        ) else {
            return Err(self.unsupported(span, "RangeBound call signature"));
        };
        let [dst, range, upper] = [dst, *range, *upper].map(|value| self.slots.value(value));
        for (slot, bank, ty) in [
            (dst, SlotBank::Ref, &native.signature.result),
            (range, SlotBank::Ref, range_ty),
            (upper, SlotBank::Scalar, upper_ty),
        ] {
            if slot.bank != bank || self.slots.ty(slot) != &SlotType::Value(ty.clone()) {
                return Err(self.unsupported(span, "RangeBound exact slot types"));
            }
        }
        let module = &self.links.mir.modules()[self.module];
        let import = self
            .links
            .native_import(self.module, native)
            .filter(|_| FoundationNative::import_allowed(native, &module.identity))
            .ok_or_else(|| self.unsupported(span, "local RangeBound native import"))?;
        let layout = self
            .links
            .enumeration(self.module, bound)
            .ok_or_else(|| self.unsupported(span, "exact local Bound enum layout"))?;
        let layout = self
            .tables
            .intern_enumeration(layout)
            .map_err(|e| function_error(self.function, span, e))?;
        self.asm.op(
            Opcode::RangeBound,
            Operands::RangeBound {
                dst: dst.index,
                range: range.index,
                upper: upper.index,
                import: import as u32,
                layout,
            },
            span,
        )
    }
}
