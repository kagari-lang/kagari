//! Checked Native provider facts retained in a trusted bytecode product.

#[cfg(test)]
mod tests;

use crate::native::{
    binding::NativeResult,
    catalog::{
        DeclarationCatalog,
        source::{CheckedSourceModule, check_cancel, conflict},
    },
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::{module::BytecodeModule, program::verified::VerifiedBytecodeProgram};
use kagari_exec::{
    declarations::{
        FnDecl, NativeDeclaration, TraitDef, TypeDef, TypeDefKind,
        callable::CallableImplementation, native::NativeStorageLayout,
    },
    exec_types::{InterfaceTable, PublicItem, named::NamedContract},
};
use kagari_types::{declaration::ImplDecl, ty::TyKind};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

impl DeclarationCatalog {
    /// Recover checked source facts and authored Native binding targets for exact module owners.
    ///
    /// The caller must trust this as dedicated provider bytecode compiled from the intended
    /// source: verification checks consistency, not authorship. Only explicitly selected
    /// owners contribute contracts; neither dependencies nor re-exports select other owners.
    /// For authoring with bundled core and alloc, use [`Self::with_builtin_core`].
    /// Keep that enriched view separate from the provider catalog passed to installation;
    /// Runtime supplies its own built-in contracts.
    ///
    /// The keys are exact declaration names, including lexical owner and occurrence. Source
    /// selector spelling is not reconstructed; keep selector-to-path mappings paired with
    /// the matching image. Supply one matching adapter per record and any required Host
    /// and Native storage registrations to
    /// [`NativeInstallation::prepare_checked_source`](crate::native::installation::NativeInstallation::prepare_checked_source).
    /// This projection installs nothing. Missing or repeated owners, invalid checked
    /// source records and cancellation are errors.
    pub fn from_verified_provider_modules<'a>(
        program: &VerifiedBytecodeProgram,
        owners: impl IntoIterator<Item = &'a ModuleIdentity>,
        cancel: &CancellationToken,
    ) -> NativeResult<(Self, BTreeMap<DefinitionId, NativeDeclaration>)> {
        let mut pending = BTreeSet::new();
        for owner in owners {
            check_cancel(cancel)?;
            if !pending.insert(owner) {
                return Err(conflict(format!(
                    "repeated verified provider module: {owner}"
                )));
            }
        }
        let mut modules = Vec::new();
        let mut declarations = BTreeMap::new();
        let mut const_defaults = BTreeMap::new();
        for module in &program.program().modules {
            check_cancel(cancel)?;
            if pending.remove(&module.identity) {
                modules.push(project(
                    module,
                    &mut declarations,
                    &mut const_defaults,
                    cancel,
                )?);
            }
        }
        if let Some(owner) = pending.first() {
            return Err(conflict(format!(
                "missing verified provider module: {owner}"
            )));
        }
        let mut catalog = Self::from_checked_source(modules, cancel)?;
        Arc::get_mut(catalog.checked.as_mut().expect("new checked cohort"))
            .expect("unshared checked cohort")
            .verified_const_defaults = const_defaults;
        Ok((catalog, declarations))
    }
}

fn project(
    module: &BytecodeModule,
    declarations: &mut BTreeMap<DefinitionId, NativeDeclaration>,
    const_defaults: &mut BTreeMap<DefinitionId, String>,
    cancel: &CancellationToken,
) -> NativeResult<CheckedSourceModule> {
    let mut checked = CheckedSourceModule {
        identity: module.identity.clone(),
        types: Vec::new(),
        traits: Vec::new(),
        implementations: inherent_implementations(module, cancel)?,
        native_signatures: Vec::new(),
    };
    let root = DefinitionId::root(module.identity.clone()).map_err(conflict)?;
    for ty in &module.private_types {
        check_cancel(cancel)?;
        push_type(&mut checked, &root, &ty.definition)?;
    }
    for tr in &module.trait_contracts {
        check_cancel(cancel)?;
        check_trait_members(&root, &tr.abi, const_defaults, cancel)?;
        checked.traits.push(tr.abi.semantic());
    }
    for item in &module.public_items {
        check_cancel(cancel)?;
        match item {
            PublicItem::Type(ty) => push_type(&mut checked, &root, ty)?,
            PublicItem::Trait(tr) => {
                check_trait_members(&root, tr, const_defaults, cancel)?;
                checked.traits.push(tr.semantic());
            }
            PublicItem::InterfaceTable(table) => {
                if let Some(id) = table.key.authored() {
                    checked
                        .implementations
                        .push((id.clone(), interface_impl(id, table, cancel)?));
                }
            }
            _ => {}
        }
    }

    for declaration in &module.native_declarations {
        check_cancel(cancel)?;
        let id = &declaration.declaration;
        // Materialized defaults have a local placement ID, but their Native
        // implementation still names the original method, even in the same module.
        if declaration.function.implementation != CallableImplementation::Native(id.clone()) {
            continue;
        }
        if id.module() != &module.identity {
            continue;
        }
        if declarations
            .insert(id.clone(), declaration.clone())
            .is_some()
        {
            return Err(conflict("duplicate verified provider Native declaration"));
        }
        checked
            .native_signatures
            .push((id.clone(), declaration.function.semantic()));
    }
    Ok(checked)
}

fn check_trait_members(
    root: &DefinitionId,
    tr: &TraitDef,
    defaults: &mut BTreeMap<DefinitionId, String>,
    cancel: &CancellationToken,
) -> NativeResult<()> {
    let id = root
        .child(DefinitionKind::Trait, &tr.name, 0)
        .map_err(conflict)?;
    for method in &tr.methods {
        check_cancel(cancel)?;
        check_member_binding(&id, method)?;
    }
    for member in &tr.associated_consts {
        check_cancel(cancel)?;
        if let Some(value) = &member.default_value {
            defaults.insert(member.declaration.clone(), value.clone());
        }
    }
    Ok(())
}

fn check_member_binding(owner: &DefinitionId, function: &FnDecl) -> NativeResult<()> {
    if let CallableImplementation::Native(binding) = &function.implementation {
        let id = owner
            .child(DefinitionKind::Method, &function.signature.name, 0)
            .map_err(conflict)?;
        if binding != &id {
            return Err(conflict(
                "verified provider method selects a different Native binding",
            ));
        }
    }
    Ok(())
}

fn push_type(
    checked: &mut CheckedSourceModule,
    root: &DefinitionId,
    ty: &TypeDef,
) -> NativeResult<()> {
    if let TypeDefKind::NativeStorage(layout) = ty.kind {
        let id = root
            .child(DefinitionKind::NativeType, &ty.name, 0)
            .map_err(conflict)?;
        if layout != NativeStorageLayout::from_definition(&id) {
            return Err(conflict(
                "verified provider has an unexpected Native storage layout",
            ));
        }
    }
    checked.types.push(ty.semantic());
    Ok(())
}

fn interface_impl(
    id: &DefinitionId,
    table: &InterfaceTable,
    cancel: &CancellationToken,
) -> NativeResult<ImplDecl> {
    let TyKind::Trait(interface) = table.trait_type.kind() else {
        return Err(conflict(
            "verified provider implementation is not a trait impl",
        ));
    };
    let mut inherited = BTreeSet::new();
    for origin in &table.method_origins {
        check_cancel(cancel)?;
        let name = origin
            .placement
            .name()
            .ok_or_else(|| conflict("missing inherited method name"))?;
        inherited.insert(name);
    }
    Ok(ImplDecl {
        generic_params: table.generic_params.clone(),
        bounds: table.bounds.clone(),
        trait_type: Some(interface.clone()),
        for_type: table.for_type.clone(),
        methods: table
            .methods
            .iter()
            .filter(|method| !inherited.contains(method.signature.name.as_str()))
            .map(|method| {
                check_cancel(cancel)?;
                check_member_binding(id, method)?;
                Ok(method.semantic())
            })
            .collect::<NativeResult<Vec<_>>>()?,
    })
}

fn inherent_implementations(
    module: &BytecodeModule,
    cancel: &CancellationToken,
) -> NativeResult<Vec<(DefinitionId, ImplDecl)>> {
    let mut implementations = BTreeMap::new();
    // Public inherent tables omit private methods and private-only impl blocks.
    // The authored inventory retains their exact headers and member identities.
    for item in &module.named_declarations {
        check_cancel(cancel)?;
        let NamedContract::Implementation(header) = &item.contract else {
            continue;
        };
        if header.trait_type.is_none() {
            implementations.insert(
                item.declaration.clone(),
                ImplDecl {
                    generic_params: header.generic_params.clone(),
                    bounds: header.bounds.clone(),
                    trait_type: None,
                    for_type: header.receiver.clone(),
                    methods: Vec::new(),
                },
            );
        }
    }
    for item in &module.named_declarations {
        check_cancel(cancel)?;
        let NamedContract::Function(function) = &item.contract else {
            continue;
        };
        if let Some(parent) = item.declaration.parent()
            && let Some(implementation) = implementations.get_mut(parent)
        {
            check_member_binding(parent, function)?;
            implementation.methods.push(function.semantic());
        }
    }
    Ok(implementations.into_iter().collect())
}
