use crate::compact::{program::CompactModule, verify::VerifyError, word::Opcode};
use kagari_exec::native_import::{NativeImport, foundation::FoundationNative};

/// Resolve the local import selected by a dedicated Result opcode. Catalog
/// admission separately authenticates the import against the reserved ABI.
pub(in crate::compact) fn origin_import(
    module: &CompactModule,
    opcode: Opcode,
    index: u32,
) -> Result<&NativeImport, VerifyError> {
    let expected = match opcode {
        Opcode::MakeErrResidual => FoundationNative::MakeErrResidual,
        Opcode::ForwardErrOrigin => FoundationNative::ForwardErrOrigin,
        _ => return Err(VerifyError::InvalidProduct("Result origin opcode")),
    };
    module
        .native_imports
        .get(index as usize)
        .filter(|import| {
            FoundationNative::for_id(&import.instance.declaration) == Some(expected)
                && FoundationNative::import_allowed(import, &module.identity)
        })
        .ok_or(VerifyError::InvalidProduct("Result origin native import"))
}
