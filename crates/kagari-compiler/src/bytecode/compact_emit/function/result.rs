use super::Lowering;
use crate::bytecode::compact_emit::{EmitError, check_limit, function_error};
use kagari_base::span::Span;
use kagari_bytecode::{
    program::{SlotBank, SlotType},
    word::{Opcode, Operands, ResultSlot},
};
use kagari_exec::native_import::{NativeImport, foundation::FoundationNative};
use kagari_mir::instruction::{Constant, MirValue, OperationResult};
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

    pub(super) fn result_origin(
        &mut self,
        dst: Option<MirValue>,
        native: &NativeImport,
        args: &[MirValue],
        span: Span,
    ) -> Result<(), EmitError> {
        let module = &self.links.mir.modules()[self.module];
        let opcode = match FoundationNative::for_id(&native.instance.declaration) {
            Some(FoundationNative::MakeErrResidual) => Opcode::MakeErrResidual,
            Some(FoundationNative::ForwardErrOrigin) => Opcode::ForwardErrOrigin,
            _ => return Err(self.unsupported(span, "native call")),
        };
        let (Some(dst), [original, payload], [from, to]) =
            (dst, args, native.signature.params.as_slice())
        else {
            return Err(self.unsupported(span, "Result origin transfer arity"));
        };
        let [dst, original, payload] =
            [dst, *original, *payload].map(|value| self.slots.value(value));
        for (slot, ty) in [
            (dst, &native.signature.result),
            (original, from),
            (payload, to),
        ] {
            if slot.bank != SlotBank::for_value(ty)
                || self.slots.ty(slot) != &SlotType::Value(ty.clone())
            {
                return Err(self.unsupported(span, "Result origin transfer exact type"));
            }
        }
        let import = self
            .links
            .native_import(self.module, native)
            .filter(|_| FoundationNative::import_allowed(native, &module.identity))
            .ok_or_else(|| self.unsupported(span, "local Result origin native import"))?;
        check_limit(
            import,
            u16::MAX as usize,
            "compact Result origin import index",
        )
        .map_err(|error| function_error(self.function, span, error))?;
        self.asm.op(
            opcode,
            Operands::ResultOrigin {
                dst: dst.index,
                original: original.index,
                payload: payload.index,
                bank: payload.bank,
                import: import as u32,
            },
            span,
        )
    }
}
