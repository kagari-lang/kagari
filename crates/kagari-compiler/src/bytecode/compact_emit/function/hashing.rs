use super::Lowering;
use crate::bytecode::compact_emit::EmitError;
use kagari_base::span::Span;
use kagari_bytecode::word::{Opcode, Operands, hashing::HashInput};
use kagari_exec::abi::representation::SlotType;
use kagari_mir::instruction::MirValue;
use kagari_types::{scalar::BuiltinType, ty::Ty};

impl Lowering<'_, '_> {
    pub(super) fn hash_value(
        &mut self,
        dst: Option<MirValue>,
        args: &[MirValue],
        span: Span,
    ) -> Result<(), EmitError> {
        let invalid = || self.unsupported(span, "compact hash operand or result");
        let (Some(dst), [source]) = (dst, args) else {
            return Err(invalid());
        };
        let dst = self.slots.value(dst);
        let source = self.slots.value(*source);
        let SlotType::Value(ty) = self.slots.ty(source) else {
            return Err(invalid());
        };
        let mode = HashInput::of(ty)
            .and_then(HashInput::encode)
            .ok_or_else(invalid)?;
        if self.slots.ty(dst) != &SlotType::Value(Ty::builtin(BuiltinType::I64)) {
            return Err(self.unsupported(span, "compact hash result type"));
        }
        self.asm.op(
            Opcode::HashValue,
            Operands::Abc {
                a: dst.index,
                b: source.index,
                c: mode,
            },
            span,
        )
    }
}
