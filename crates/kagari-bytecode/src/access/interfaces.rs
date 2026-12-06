//! Interface construction contributes one checked receiver-to-interface flow.
use crate::{instruction::ConstructionTarget, module::BytecodeModule, program::ModuleRef};
use kagari_exec::exec_types::PublicItem;
use kagari_types::ty::Ty;

pub(super) struct ConstructionTypes {
    pub(super) receiver: Ty,
    pub(super) interface: Ty,
}

pub(super) fn construction_types<'a>(
    target: &ConstructionTarget,
    owner: &impl Fn(ModuleRef) -> Option<&'a BytecodeModule>,
) -> Option<ConstructionTypes> {
    match target {
        ConstructionTarget::Declared {
            module,
            implementation,
            arguments,
            ..
        } => {
            let owner = owner(*module)?;
            let linked = owner.interface_tables.get(implementation.index())?;
            let table = owner.public_items.iter().find_map(|item| match item {
                PublicItem::InterfaceTable(table) if table.key == linked.key => {
                    table.instantiate(arguments, &[])
                }
                _ => None,
            })?;
            Some(ConstructionTypes {
                receiver: table.for_type,
                interface: table.trait_type,
            })
        }
    }
}
