//! Carry preselected interface links into the executable product.
use crate::bytecode::BytecodeLoweringError;
use kagari_bytecode::{
    module::BytecodeModule, trait_bounds::views, verifier::BytecodeVerificationError,
};
use kagari_common::cancellation::CancellationToken;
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
                views::links(module, table, &closure, cancel).map_err(|error| match error {
                    TypeTransformError::Cancelled => {
                        BytecodeLoweringError::Verification(BytecodeVerificationError::Cancelled)
                    }
                    _ => BytecodeLoweringError::InvalidNativeInterface,
                })?,
            ));
        }
    }
    for (owner, index, links) in links {
        let table = &mut modules[owner].interface_tables[index];
        table.parents = links.parents;
        table.view = links.view;
    }
    Ok(())
}
