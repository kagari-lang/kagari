use super::Lowering;
use crate::bytecode::compact_emit::EmitError;
use kagari_base::span::Span;
use kagari_bytecode::word::{Opcode, Operands, ResultSlot};
use kagari_exec::abi::representation::{SlotBank, SlotType};
use kagari_mir::instruction::{Constant, OperationResult};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

impl Lowering<'_, '_> {
    /// Only a materialized Unit needs a write after successful completion.
    /// Diverging operations leave the following Unreachable to emit its own Trap.
    pub(super) fn emit_result(
        &mut self,
        dst: OperationResult,
        ty: &Ty,
        opcode: Opcode,
        span: Span,
        operands: impl FnOnce(ResultSlot) -> Operands,
    ) -> Result<(), EmitError> {
        let unit = matches!(ty.kind(), TyKind::Builtin(BuiltinType::Unit));
        let (result, write_unit) = match dst {
            OperationResult::Diverges if ty.is_never() => (ResultSlot::Unit, None),
            OperationResult::DiscardUnit if unit => (ResultSlot::Unit, None),
            OperationResult::Value(value) if !ty.is_never() => {
                let slot = self.slots.value(value);
                if !matches!(self.slots.ty(slot), SlotType::Value(actual) if actual == ty) {
                    return Err(self.unsupported(span, "operation result exact slot type"));
                }
                match slot.bank {
                    SlotBank::Scalar if unit => (ResultSlot::Unit, Some(slot)),
                    SlotBank::Scalar => (ResultSlot::Scalar(slot.index), None),
                    SlotBank::Ref => (ResultSlot::Ref(slot.index), None),
                }
            }
            _ => return Err(self.unsupported(span, "operation completion and result type")),
        };
        self.asm.op(opcode, operands(result), span)?;
        if let Some(slot) = write_unit {
            self.load(slot, &Constant::Unit, span)?;
        }
        Ok(())
    }
}
