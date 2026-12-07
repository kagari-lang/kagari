//! Attach ordinary parent-interface table links to the executable product.
use crate::bytecode::BytecodeLoweringError;
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    module::BytecodeModule, trait_bounds::parents, verifier::BytecodeVerificationError,
};
use kagari_types::ty::substitution::TypeTransformError;

pub(super) fn populate(
    modules: &mut [BytecodeModule],
    cancel: &CancellationToken,
) -> Result<(), BytecodeLoweringError> {
    let closure: Vec<_> = modules.iter().collect();
    let mut links = vec![];
    for (owner, module) in modules.iter().enumerate() {
        for (index, table) in module.interface_tables.iter().enumerate() {
            links.push((
                owner,
                index,
                parents::links(module, table, &closure, cancel).map_err(|error| match error {
                    TypeTransformError::Cancelled => {
                        BytecodeLoweringError::Verification(BytecodeVerificationError::Cancelled)
                    }
                    _ => BytecodeLoweringError::InvalidNativeInterface,
                })?,
            ));
        }
    }
    for (owner, index, parents) in links {
        modules[owner].interface_tables[index].parents = parents;
    }
    Ok(())
}
