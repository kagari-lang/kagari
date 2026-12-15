use super::Lowering;
use crate::bytecode::compact_emit::EmitError;
use kagari_base::span::Span;
use kagari_bytecode::word::{Opcode, Operands};
use kagari_exec::abi::representation::{SlotBank, SlotType};
use kagari_mir::instruction::MirValue;
use kagari_types::ty::TyKind;

impl Lowering<'_, '_> {
    pub(super) fn make_tuple(
        &mut self,
        dst: MirValue,
        elements: &[MirValue],
        span: Span,
    ) -> Result<(), EmitError> {
        let dst = self.slots.value(dst);
        let SlotType::Value(ty) = self.slots.ty(dst) else {
            unreachable!("sealed tuple destination value");
        };
        let TyKind::Tuple(fields) = ty.kind() else {
            unreachable!("sealed tuple destination type");
        };
        debug_assert_eq!(fields.len(), elements.len());
        let [ref_base, scalar_base] = self.stage(
            elements.iter().copied().zip(fields),
            "tuple field exact type",
            span,
        )?;
        self.asm.op(
            Opcode::MakeTuple,
            Operands::MakeTuple {
                ref_base,
                scalar_base,
                dst: dst.index,
            },
            span,
        )
    }

    pub(super) fn tuple_read(
        &mut self,
        dst: MirValue,
        base: MirValue,
        field: usize,
        span: Span,
    ) -> Result<(), EmitError> {
        let field = self.layout_index(field, "compact tuple field index", span)?;
        let dst = self.slots.value(dst);
        let opcode = match dst.bank {
            SlotBank::Ref => Opcode::GetTupleFieldRef,
            SlotBank::Scalar => Opcode::GetTupleFieldScalar,
        };
        self.asm.op(
            opcode,
            Operands::TupleField {
                receiver: self.slots.value(base).index,
                dst: dst.index,
                field,
            },
            span,
        )
    }
}
