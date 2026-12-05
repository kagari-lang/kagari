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
use kagari_bytecode::{module::BytecodeModule, program::verified::VerifiedBytecodeProgram};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, definition::DefinitionId},
};
use kagari_contract::types::{InterfaceTable, PublicItem, named::NamedContract};
use kagari_types::{
    callable::CallableImplementation,
    declaration::{NativeDeclaration, TypeDefKind, module::ImplDecl},
    ty::Ty,
};
use std::collections::{BTreeMap, BTreeSet};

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
        for module in &program.program().modules {
            check_cancel(cancel)?;
            if pending.remove(&module.identity) {
                modules.push(project(module, &mut declarations, cancel)?);
            }
        }
        if let Some(owner) = pending.first() {
            return Err(conflict(format!(
                "missing verified provider module: {owner}"
            )));
        }
        Ok((Self::from_checked_source(modules, cancel)?, declarations))
    }
}

fn project(
    module: &BytecodeModule,
    declarations: &mut BTreeMap<DefinitionId, NativeDeclaration>,
    cancel: &CancellationToken,
) -> NativeResult<CheckedSourceModule> {
    let mut checked = CheckedSourceModule {
        identity: module.identity.clone(),
        types: module
            .private_types
            .iter()
            .map(|ty| ty.definition.clone())
            .collect(),
        traits: module
            .trait_contracts
            .iter()
            .map(|tr| tr.abi.clone())
            .collect(),
        implementations: inherent_implementations(module, cancel)?,
        native_signatures: Vec::new(),
    };
    for item in &module.public_items {
        check_cancel(cancel)?;
        match item {
            PublicItem::Type(ty) => checked.types.push(ty.clone()),
            PublicItem::Trait(tr) => checked.traits.push(tr.clone()),
            PublicItem::InterfaceTable(table) => {
                if let Some(id) = table.key.authored() {
                    checked
                        .implementations
                        .push((id.clone(), interface_impl(table)?));
                }
            }
            _ => {}
        }
    }
    for ty in &mut checked.types {
        if matches!(ty.kind, TypeDefKind::Host(_)) {
            for field in &mut ty.fields {
                field.host_policy = None;
            }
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
        checked.native_signatures.push(declaration.function.clone());
    }
    Ok(checked)
}

fn interface_impl(table: &InterfaceTable) -> NativeResult<ImplDecl> {
    let Ty::Trait(interface) = &table.trait_type else {
        return Err(conflict(
            "verified provider implementation is not a trait impl",
        ));
    };
    let mut inherited = BTreeSet::new();
    for origin in &table.method_origins {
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
            .filter(|method| !inherited.contains(method.name.as_str()))
            .cloned()
            .collect(),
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
        if let Some(implementation) = item
            .declaration
            .parent()
            .and_then(|parent| implementations.get_mut(parent))
        {
            implementation.methods.push(function.clone());
        }
    }
    Ok(implementations.into_iter().collect())
}
