//! Decide which linked declarations can be inputs to authoring, never executable providers.
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind, definition::DefinitionId, references::DefinitionReferenceError,
        references::DefinitionReferences,
    },
};
use kagari_bytecode::module::BytecodeModule;
use kagari_exec::{
    declarations::{
        FnDecl, TypeDefKind,
        callable::CallableImplementation,
        schema::{future_shape_valid, operation_trait_shape_valid},
    },
    exec_types::{InterfaceTable, PublicItem},
};
use kagari_types::language::{Protocol, schema::constructor_shape_valid};
use std::collections::HashSet;

fn script_signature(method: &FnDecl) -> bool {
    method.host_policy.is_none() && method.method_policy.receiver_access.is_none()
}

/// Select public nominal declarations that carry no native capability.
pub(super) fn nominal(item: &PublicItem, root: &DefinitionId) -> Option<DefinitionId> {
    match item {
        PublicItem::Type(ty) => {
            let id = root.child(ty.kind.definition_kind(), &ty.name, 0).ok()?;
            let allowed = match ty.kind {
                TypeDefKind::Struct | TypeDefKind::Enum => {
                    ty.fields.iter().all(|f| f.host_policy.is_none())
                }
                TypeDefKind::Native(_) => constructor_shape_valid(&id, ty.shape()),
                TypeDefKind::NativeStorage(_) => future_shape_valid(&id, ty),
                TypeDefKind::Host(_) => false,
            };
            allowed.then_some(id)
        }
        PublicItem::Trait(tr) => {
            let id = root.child(DefinitionKind::Trait, &tr.name, 0).ok()?;
            let relation = if tr.name == "TryFrom" && root.module() == &Protocol::From.module() {
                operation_trait_shape_valid(&id, tr)
            } else {
                tr.conversion_adapter.is_none()
            };
            (relation
                && tr.methods.iter().all(|m| {
                    script_signature(m)
                        && matches!(
                            m.implementation,
                            CallableImplementation::Required | CallableImplementation::Script
                        )
                }))
            .then_some(id)
        }
        _ => None,
    }
}

pub(super) fn public_nominals(modules: &[BytecodeModule]) -> HashSet<DefinitionId> {
    let mut public = HashSet::new();
    for module in modules {
        if let Ok(root) = DefinitionId::root(module.identity.clone()) {
            public.extend(
                module
                    .public_items
                    .iter()
                    .filter_map(|item| nominal(item, &root)),
            );
        }
    }
    public
}

/// Linked verification pairs each non-bridge table with its authored impl header. Some
/// tables serve private traits/receivers; their presence in public_items is not visibility.
pub(super) fn source_impl(
    table: &InterfaceTable,
    public: &HashSet<DefinitionId>,
) -> Result<bool, DefinitionReferenceError> {
    let Some(declaration) = table.key.authored() else {
        return Ok(false);
    };
    if !table
        .methods
        .iter()
        .all(|m| script_signature(m) && m.implementation == CallableImplementation::Script)
    {
        return Ok(false);
    }
    let mut visible = true;
    table.visit_definition_ids(
        &mut |id| {
            let mut owner = id;
            while let Some(parent) = owner.parent() {
                if parent.is_root() {
                    break;
                }
                owner = parent;
            }
            visible &= owner == declaration || public.contains(owner);
            Ok(())
        },
        &CancellationToken::default(),
    )?;
    Ok(visible)
}
