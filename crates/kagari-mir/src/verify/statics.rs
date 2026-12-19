//! Verify local and imported static bindings before sealing executable MIR.
use crate::{
    function::MirModule,
    instruction::{CallTarget, Instruction},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_exec::{
    abi::representation::semantic_representation, exec_types::PublicItem, exports::ProgramExports,
    statics::validate_access,
};
use kagari_types::visibility::Visibility;
use std::collections::{HashMap, HashSet};

pub(crate) fn valid(
    modules: &[&MirModule],
    exports: &ProgramExports,
    cancel: &CancellationToken,
) -> bool {
    modules
        .iter()
        .all(|module| valid_module(module, Some((modules, exports)), None, cancel))
}

/// Standalone module verification checks owned entries and local authority. Imported
/// supplier bodies are checked when the enclosing program is linked, like other calls.
pub(crate) fn valid_module(
    module: &MirModule,
    program: Option<(&[&MirModule], &ProgramExports)>,
    supplied: Option<&HashSet<&DefinitionId>>,
    cancel: &CancellationToken,
) -> bool {
    let local = [module];
    let modules = program.map_or(local.as_slice(), |(modules, _)| modules);
    if validate_access(&module.identity, &module.abi, &module.module_slots, cancel).is_err() {
        return false;
    }
    let mut inherited = HashMap::new();
    if module
        .module_slots
        .iter()
        .any(|slot| slot.contract.local_owner().is_some())
    {
        for item in &module.abi.public_items {
            if let PublicItem::InterfaceTable(table) = item {
                for origin in &table.method_origins {
                    if cancel.check().is_err() {
                        return false;
                    }
                    inherited.insert(&origin.placement, &origin.authored);
                }
            }
        }
    }
    let mut seen = HashSet::new();
    let mut initializers = HashSet::new();
    for descriptor in &module.module_slots {
        let contract = &descriptor.contract;
        if cancel.check().is_err() || !contract.valid(cancel) || !seen.insert(&contract.declaration)
        {
            return false;
        }
        if contract.supplier != module.identity && !module.dependencies.contains(&contract.supplier)
        {
            return false;
        }
        let Some(owner) = modules
            .iter()
            .find(|owner| owner.identity == contract.supplier)
        else {
            if program.is_none() {
                continue;
            }
            return false;
        };
        if !owner.module_slots.contains(descriptor) {
            return false;
        }
        if supplied.is_some_and(|cells| !cells.contains(&contract.declaration)) {
            continue;
        }
        let Some(initializer) = owner.functions.get(descriptor.initializer.index()) else {
            return false;
        };
        if !contract.accepts_initializer_identity(&initializer.instance)
            || !initializer.params.is_empty()
            || initializer.effects.may_suspend
            || initializer.semantic.protocol_adapter.is_some()
            || initializer.semantic.result.as_ref() != Some(&contract.ty)
            || initializer.return_type != semantic_representation(&contract.ty)
            || initializer
                .blocks
                .iter()
                .flat_map(|block| &block.instructions)
                .any(|instruction| {
                    matches!(
                        instruction,
                        Instruction::MakeFuture { .. } | Instruction::Await { .. }
                    )
                })
        {
            return false;
        }
        if owner.identity == module.identity {
            if !initializers.insert(descriptor.initializer) {
                return false;
            }
            let public = module
                .abi
                .public_items
                .iter()
                .filter(|item| matches!(item, PublicItem::Static(value) if value == contract))
                .count();
            if public != usize::from(contract.visibility == Visibility::Public) {
                return false;
            }
            let id = &initializer.instance.declaration;
            if program.is_some_and(|(_, exports)| {
                exports.entry.as_ref() == Some(id)
                    || exports
                        .namespaces
                        .values()
                        .any(|namespace| namespace.functions.values().any(|entry| entry == id))
            }) || module.abi.public_items.iter().any(|item| {
                matches!(item, PublicItem::Function(value) if value.signature.name == initializer.name
                || (contract.local_owner().is_none() && id.name() == Some(value.signature.name.as_str())))
            }) {
                return false;
            }
        }
    }
    for item in &module.abi.public_items {
        if let PublicItem::Static(contract) = item
            && !module
                .module_slots
                .iter()
                .any(|slot| slot.contract == *contract && contract.supplier == module.identity)
        {
            return false;
        }
    }
    for function in &module.functions {
        if cancel.check().is_err()
            || (function.instance.declaration.kind() == Some(DefinitionKind::Static)
                && !initializers.contains(&function.id))
        {
            return false;
        }
        let source = function
            .instance
            .enclosing_declaration()
            .map(|id| inherited.get(id).copied().unwrap_or(id))
            .unwrap_or(&function.instance.declaration);
        for instruction in function.blocks.iter().flat_map(|block| &block.instructions) {
            if cancel.check().is_err() {
                return false;
            }
            let target = match instruction {
                Instruction::LoadModule { slot, .. } | Instruction::StoreModule { slot, .. } => {
                    if !module
                        .module_slots
                        .get(slot.index())
                        .is_some_and(|slot| slot.contract.permits_body(source))
                    {
                        return false;
                    }
                    continue;
                }
                Instruction::Call {
                    callee: CallTarget::Function(function),
                    ..
                }
                | Instruction::MakeClosure { function, .. }
                | Instruction::MakeFuture { function, .. } => {
                    module.functions.get(function.index())
                }
                Instruction::MakeSourceFunction { target, .. } => modules
                    .iter()
                    .flat_map(|module| &module.functions)
                    .find(|function| function.instance == **target),
                Instruction::Call {
                    callee: CallTarget::SourceFunction(contract),
                    ..
                } => modules
                    .iter()
                    .flat_map(|module| &module.functions)
                    .find(|function| {
                        function.instance.declaration == contract.declaration
                            && function.instance.arguments == contract.arguments
                    }),
                _ => None,
            };
            if let Some(target) = target
                && modules.iter().any(|owner| {
                    owner.module_slots.iter().any(|slot| {
                        slot.contract.supplier == owner.identity
                            && supplied
                                .is_none_or(|cells| cells.contains(&slot.contract.declaration))
                            && owner
                                .functions
                                .get(slot.initializer.index())
                                .is_some_and(|initializer| initializer.instance == target.instance)
                    })
                })
            {
                return false;
            }
        }
    }
    true
}
