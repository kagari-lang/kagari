use kagari_base::span::Span;
use kagari_bytecode::compact::{
    program::{SlotBank, SlotType},
    word::{Opcode, Operands, ResultSlot},
};
use kagari_exec::native_import::{
    NativeImport, callables::NativeCallableOrigin, foundation::FoundationNative,
};
use kagari_mir::instruction::{Constant, MirValue};
use kagari_types::{scalar::BuiltinType, ty::TyKind};

use super::Lowering;
use crate::bytecode::compact_emit::EmitError;

impl Lowering<'_, '_> {
    pub(super) fn call_native(
        &mut self,
        dst: Option<MirValue>,
        import: &NativeImport,
        args: &[MirValue],
        span: Span,
    ) -> Result<(), EmitError> {
        match FoundationNative::for_id(&import.instance.declaration) {
            Some(FoundationNative::MakeErrResidual | FoundationNative::ForwardErrOrigin) => {
                return self.result_origin(dst, import, args, span);
            }
            Some(FoundationNative::RangeBound(_)) => {
                return self.range_bound(dst, import, args, span);
            }
            None => {}
        }
        if let Some(adapter) = &import.result_adapter {
            let owner = self.links.module_ref(adapter.implementation.key.module());
            // The native import carries the construction identity. The operand
            // still names a destination of the adapted, script-visible type.
            if self
                .links
                .vtable_index(owner.index(), &adapter.implementation)
                .is_none()
            {
                return Err(self.unsupported(span, "native result adapter vtable"));
            }
        }
        for call in &import.callables {
            if call.origin == NativeCallableOrigin::ProtocolAdapter
                && (call.instance.module() != &self.links.mir.modules()[self.module].identity
                    || self.links.mir.function(&call.instance).is_none())
            {
                return Err(self.unsupported(span, "exact local native protocol helper"));
            }
        }
        let signature = &import.signature;
        let diverges = signature.result.is_never();
        if args.len() != signature.params.len() || (diverges && dst.is_some()) {
            return Err(self.unsupported(span, "native call signature"));
        }
        let dst = dst.map(|dst| self.slots.value(dst));
        if dst.is_some_and(|slot| self.slots.ty(slot) != &SlotType::Value(signature.result.clone()))
        {
            return Err(self.unsupported(span, "native call signature"));
        }
        let unit = *signature.result.kind() == TyKind::Builtin(BuiltinType::Unit);
        let result = if unit || diverges {
            ResultSlot::Unit
        } else {
            let dst = dst.expect("sealed native result destination");
            match dst.bank {
                SlotBank::Ref => ResultSlot::Ref(dst.index),
                SlotBank::Scalar => ResultSlot::Scalar(dst.index),
            }
        };
        let index = self
            .links
            .native_import(self.module, import)
            .ok_or_else(|| self.unsupported(span, "exact local native import"))?;
        let [ref_base, scalar_base] = self.stage(
            args.iter().copied().zip(&signature.params),
            "native call argument type",
            span,
        )?;
        self.asm.op(
            Opcode::CallNative,
            Operands::CallNative {
                ref_base,
                scalar_base,
                result,
                import: index as u32,
            },
            span,
        )?;
        if unit && let Some(dst) = dst {
            self.load(dst, &Constant::Unit, span)?;
        }
        Ok(())
    }
}
