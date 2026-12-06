//! Derive and validate selected parent tables and result representation adapters.
use crate::{
    module::{
        BytecodeModule, InterfaceParentRecord, InterfaceResultAdapter, InterfaceTableRecord,
        InterfaceViewRecord,
    },
    program::ModuleRef,
    trait_bounds::{contract, executable_interface},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_exec::{
    call_contracts::interface::InterfaceCallContract,
    declarations::TraitDef,
    exec_types::{
        InterfaceTable, InterfaceTableApplication, PublicItem, matching::match_implementation,
    },
    native_import::{NativeImport, result::NativeResultAdapter},
};
use kagari_types::ty::{
    NominalTy, Ty, TyKind,
    inheritance::{erased_iterator_view, interface_views},
    substitution::TypeTransformError,
};

pub struct InterfaceLinks {
    pub parents: Vec<InterfaceParentRecord>,
    pub view: Option<InterfaceViewRecord>,
}

pub fn links(
    module: &BytecodeModule,
    linked: &InterfaceTableRecord,
    closure: &[&BytecodeModule],
    cancel: &CancellationToken,
) -> Result<InterfaceLinks, TypeTransformError> {
    let invalid = TypeTransformError::InvalidContract;
    let template = template(module, linked).ok_or(invalid)?;
    if linked.arguments.is_empty() && !template.generic_params.is_empty() {
        return Ok(InterfaceLinks {
            parents: vec![],
            view: None,
        });
    }
    let table = template
        .instantiate(&linked.arguments, &[])
        .ok_or(invalid)?;
    let TyKind::Trait(interface) = table.trait_type.kind() else {
        return Err(invalid);
    };
    let ancestry = |id: &DefinitionId| contract(id, closure).map(TraitDef::ancestry);
    let mut parents = vec![];
    for parent in interface_views(interface, &table.for_type, cancel, &ancestry)?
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
    let view =
        if let Some(view) = erased_iterator_view(interface, &table.for_type, cancel, &ancestry)? {
            let declared = contract(&view.declaration, closure).ok_or(invalid)?;
            let mut results = vec![];
            for (index, method) in declared.methods.iter().enumerate() {
                let raw_method = table
                    .methods
                    .iter()
                    .find(|raw| raw.signature.name == method.signature.name)
                    .ok_or(invalid)?;
                let call = InterfaceCallContract {
                    constructions: vec![],
                    normalizations: vec![],
                    receiver: None,
                    operations: vec![],
                    interface: view.clone(),
                    method_slot: index as u32,
                    arguments: vec![],
                };
                let signature = call.signature(declared, cancel)?;
                if !raw_method.signature.generic_params.is_empty() {
                    return Err(invalid);
                }
                let raw_result = &raw_method.signature.return_type;
                if signature.params.len() != raw_method.signature.params.len()
                    || signature
                        .params
                        .iter()
                        .skip(1)
                        .zip(raw_method.signature.params.iter().skip(1))
                        .any(|(a, b)| a != &b.ty)
                {
                    return Err(invalid);
                }
                if &signature.result == raw_result {
                    continue;
                }
                let TyKind::Trait(result) = signature.result.kind() else {
                    return Err(invalid);
                };
                let selected = select(&module.identity, result, raw_result, closure, cancel)?;
                // Result adaptation boxes the raw value; a second erased view is not needed here.
                if selected.view {
                    return Err(invalid);
                }
                let member = view
                    .declaration
                    .child(DefinitionKind::Method, &method.signature.name, 0)
                    .map_err(|_| invalid)?;
                results.push(InterfaceResultAdapter {
                    method: member,
                    implementation: selected.implementation,
                });
            }
            parents.push(InterfaceParentRecord {
                interface: view.clone(),
                view: true,
                implementation: InterfaceTableApplication {
                    key: linked.key.clone(),
                    arguments: linked.arguments.clone(),
                },
            });
            Some(InterfaceViewRecord {
                interface: view,
                results,
            })
        } else {
            None
        };
    Ok(InterfaceLinks { parents, view })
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
    // Match the receiver and trait arguments first. An explicit erased view may
    // hide an associated output, and must then match that whole surface exactly.
    let mut header = interface.clone();
    header.associated_types.clear();
    for owner in closure {
        for linked in &owner.interface_tables {
            let Some(template) = template(owner, linked) else {
                return Err(invalid);
            };
            let Some(substitution) = match_implementation(template, &header, receiver, cancel)?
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
            let TyKind::Trait(actual) = applied.trait_type.kind() else {
                return Err(invalid);
            };
            let view = if actual == interface {
                false
            } else if erased_iterator_view(actual, receiver, cancel, &|id| {
                contract(id, closure).map(TraitDef::ancestry)
            })?
            .as_ref()
                == Some(interface)
            {
                true
            } else {
                continue;
            };
            if let Some(previous) = &selected {
                // Separate modules may materialize the same intrinsic operation.
                // These verified forwarding tables add no implementation evidence;
                // Prefer the local bridge so an imported module never gains a
                // dependency on its consumer; break remaining ties by identity.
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
                view,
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
        let expected = links(module, linked, closure, cancel)?;
        if linked.view != expected.view || linked.parents != expected.parents {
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

/// Locate the exact preselected concrete table.
pub fn native_result_target(
    adapter: &NativeResultAdapter,
    closure: &[&BytecodeModule],
) -> Option<(ModuleRef, usize)> {
    let (owner_index, owner) = closure.iter().enumerate().find(|(_, owner)| {
        owner
            .interface_tables
            .iter()
            .any(|linked| linked.key == adapter.implementation.key)
    })?;
    let table_index = owner.interface_tables.iter().position(|linked| {
        linked.key == adapter.implementation.key
            && linked.arguments == adapter.implementation.arguments
    })?;
    Some((ModuleRef::new(owner_index), table_index))
}

pub(super) fn native_result_valid(
    import: &NativeImport,
    closure: &[&BytecodeModule],
    cancel: &CancellationToken,
) -> bool {
    let Some(adapter) = &import.result_adapter else {
        return true;
    };
    let TyKind::Trait(interface) = import.signature.result.kind() else {
        return false;
    };
    native_result_target(adapter, closure).is_some()
        && executable_interface(interface, closure, cancel)
}
