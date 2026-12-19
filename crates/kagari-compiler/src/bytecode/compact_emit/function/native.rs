use kagari_base::span::Span;
use kagari_bytecode::word::{Opcode, Operands};
use kagari_exec::native_import::{
    NativeImport, callables::NativeCallableOrigin, foundation::FoundationNative,
};
use kagari_mir::instruction::{MirValue, OperationResult};

use super::Lowering;
use crate::bytecode::compact_emit::EmitError;

impl Lowering<'_, '_> {
    pub(super) fn call_native(
        &mut self,
        dst: OperationResult,
        import: &NativeImport,
        args: &[MirValue],
        span: Span,
    ) -> Result<(), EmitError> {
        if let Some(FoundationNative::RangeBound(_)) =
            FoundationNative::for_id(&import.instance.declaration)
        {
            return self.range_bound(dst.value(), import, args, span);
        }
        let index = self
            .links
            .native_import(self.module, import)
            .ok_or_else(|| self.unsupported(span, "exact local native import"))?;
        let installed = index < self.links.import_prefix(self.module);
        if !installed && let Some(adapter) = &import.result_adapter {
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
            if !installed
                && call.origin == NativeCallableOrigin::ProtocolAdapter
                && (call.instance.module() != &self.links.mir.modules()[self.module].identity
                    || self.links.mir.function(&call.instance).is_none())
            {
                return Err(self.unsupported(span, "exact local native protocol helper"));
            }
        }
        let signature = &import.signature;
        if args.len() != signature.params.len() {
            return Err(self.unsupported(span, "native call signature"));
        }
        let [ref_base, scalar_base] = self.stage(
            args.iter().copied().zip(&signature.params),
            "native call argument type",
            span,
        )?;
        self.emit_result(dst, &signature.result, Opcode::CallNative, span, |result| {
            Operands::CallNative {
                ref_base,
                scalar_base,
                result,
                import: index as u32,
            }
        })
    }
}
