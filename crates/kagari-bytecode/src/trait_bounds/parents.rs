//! Derive and validate the exact table applications for ordinary parent upcasts.
use crate::{
    module::{BytecodeModule, InterfaceParentRecord, InterfaceTableRecord},
    trait_bounds::{contract, executable_interface},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, definition::DefinitionId},
};
use kagari_exec::{
    declarations::TraitDef,
    exec_types::{
        InterfaceTable, InterfaceTableApplication, PublicItem, matching::match_implementation,
    },
};
use kagari_types::ty::{
    NominalTy, Ty, TyKind, inheritance::trait_closure, substitution::TypeTransformError,
};

/// Derive the parent bindings in ancestry order. Invalid, missing, or ambiguous
/// applications fail rather than leaving an unchecked runtime upcast target.
pub fn links(
    module: &BytecodeModule,
    linked: &InterfaceTableRecord,
    closure: &[&BytecodeModule],
    cancel: &CancellationToken,
) -> Result<Vec<InterfaceParentRecord>, TypeTransformError> {
    let invalid = TypeTransformError::InvalidContract;
    let template = template(module, linked).ok_or(invalid)?;
    if linked.arguments.is_empty() && !template.generic_params.is_empty() {
        return Ok(vec![]);
    }
    let table = template
        .instantiate(&linked.arguments, &[])
        .ok_or(invalid)?;
    let TyKind::Trait(interface) = table.trait_type.kind() else {
        return Err(invalid);
    };
    let ancestry = |id: &DefinitionId| contract(id, closure).map(TraitDef::ancestry);
    let mut parents = vec![];
    for parent in trait_closure(interface, &table.for_type, cancel, &ancestry)?
        .into_iter()
        .skip(1)
    {
        // Static implementations also have tables, but only structurally dynamic
        // parents have boxed views. Admission checks the entire dynamic closure.
        if !executable_interface(&parent, closure, cancel) {
            continue;
        }
        parents.push(select(
            &module.identity,
            &parent,
            &table.for_type,
            closure,
            cancel,
        )?);
    }
    Ok(parents)
}

fn select(
    local: &ModuleIdentity,
    interface: &NominalTy,
    receiver: &Ty,
    closure: &[&BytecodeModule],
    cancel: &CancellationToken,
) -> Result<InterfaceParentRecord, TypeTransformError> {
    let invalid = TypeTransformError::InvalidContract;
    let mut selected: Option<InterfaceParentRecord> = None;
    let mut selected_bridge = false;
    let mut selected_local = false;
    for owner in closure {
        for linked in &owner.interface_tables {
            let Some(template) = template(owner, linked) else {
                return Err(invalid);
            };
            let Some(substitution) = match_implementation(template, interface, receiver, cancel)?
            else {
                continue;
            };
            let arguments = template
                .generic_params
                .iter()
                .map(|p| substitution.parameter(&p.owner, p.position).cloned())
                .collect::<Option<Vec<_>>>()
                .ok_or(invalid)?;
            if linked.arguments != arguments {
                continue;
            }
            let applied = template.instantiate(&arguments, &[]).ok_or(invalid)?;
            if !matches!(applied.trait_type.kind(), TyKind::Trait(actual) if actual == interface) {
                continue;
            }
            if let Some(previous) = &selected {
                // Separate modules may materialize the same intrinsic operation.
                // Prefer a local bridge to avoid adding a consumer dependency;
                // break remaining ties by identity.
                if !selected_bridge || !template.key.is_bridge() {
                    return Err(invalid);
                }
                let candidate_local = &owner.identity == local;
                if selected_local && !candidate_local
                    || selected_local == candidate_local
                        && !previous
                            .implementation
                            .key
                            .canonical_cmp(&linked.key, cancel)?
                            .is_gt()
                {
                    continue;
                }
            }
            selected_bridge = template.key.is_bridge();
            selected_local = &owner.identity == local;
            selected = Some(InterfaceParentRecord {
                interface: interface.clone(),
                implementation: InterfaceTableApplication {
                    key: linked.key.clone(),
                    arguments,
                },
            });
        }
    }
    selected.ok_or(invalid)
}

pub(super) fn valid(
    module: &BytecodeModule,
    closure: &[&BytecodeModule],
    cancel: &CancellationToken,
) -> Result<bool, TypeTransformError> {
    for linked in &module.interface_tables {
        if linked.parents != links(module, linked, closure, cancel)? {
            return Ok(false);
        }
    }
    Ok(true)
}

fn template<'a>(
    module: &'a BytecodeModule,
    linked: &InterfaceTableRecord,
) -> Option<&'a InterfaceTable> {
    module.public_items.iter().find_map(|item| match item {
        PublicItem::InterfaceTable(table) if table.key == linked.key => Some(table.as_ref()),
        _ => None,
    })
}
