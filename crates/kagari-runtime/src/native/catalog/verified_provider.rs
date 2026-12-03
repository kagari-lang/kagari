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
    identity::{
        ModuleIdentity,
        definition::DefinitionId as DeclarationName,
        metadata::DefinitionMetadata,
        table::{DefinitionId, DefinitionTable},
    },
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
    /// Add separately trusted bundled Core contracts with [`Self::with_verified_modules`].
    ///
    /// The keys are portable definition paths, including lexical owner and occurrence;
    /// the records' IDs belong to the bytecode scope, not the returned catalog. Source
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
    ) -> NativeResult<(
        Self,
        BTreeMap<DeclarationName, DefinitionMetadata<NativeDeclaration>>,
    )> {
        let mut pending = BTreeSet::new();
        for owner in owners {
            check_cancel(cancel)?;
            if !pending.insert(owner) {
                return Err(conflict(format!(
                    "repeated verified provider module: {owner}"
                )));
            }
        }
        let definitions = program.definitions();
        let mut modules = Vec::new();
        let mut declarations = BTreeMap::new();
        for module in &program.program().modules {
            check_cancel(cancel)?;
            if pending.remove(&module.identity) {
                modules.push(project(module, definitions, &mut declarations, cancel)?);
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

fn project<'a>(
    module: &BytecodeModule,
    definitions: &'a DefinitionTable,
    declarations: &mut BTreeMap<DeclarationName, DefinitionMetadata<NativeDeclaration>>,
    cancel: &CancellationToken,
) -> NativeResult<CheckedSourceModule<'a>> {
    let mut checked = CheckedSourceModule {
        identity: module.identity.clone(),
        definitions,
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
        implementations: inherent_implementations(module, definitions, cancel)?,
        native_signatures: Vec::new(),
    };
    for item in &module.public_items {
        check_cancel(cancel)?;
        match item {
            PublicItem::Type(ty) => checked.types.push(ty.clone()),
            PublicItem::Trait(tr) => checked.traits.push(tr.clone()),
            PublicItem::InterfaceTable(table) if table.bridge.is_none() => {
                checked
                    .implementations
                    .push((table.declaration, interface_impl(table, definitions)?));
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
        let id = declaration.declaration;
        // Materialized defaults have a local placement ID, but their Native
        // implementation still names the original method, even in the same module.
        if declaration.function.implementation != CallableImplementation::Native(id) {
            continue;
        }
        let view = definitions.resolve(id).map_err(conflict)?;
        if view.module() != &module.identity {
            continue;
        }
        let metadata =
            DefinitionMetadata::checked(definitions.clone(), declaration.clone(), cancel)
                .map_err(conflict)?;
        if declarations.insert(view.to_name(), metadata).is_some() {
            return Err(conflict("duplicate verified provider Native declaration"));
        }
        checked.native_signatures.push(declaration.function.clone());
    }
    Ok(checked)
}

fn interface_impl(table: &InterfaceTable, definitions: &DefinitionTable) -> NativeResult<ImplDecl> {
    let Ty::Trait(interface) = &table.trait_type else {
        return Err(conflict(
            "verified provider implementation is not a trait impl",
        ));
    };
    let mut inherited = BTreeSet::new();
    for origin in &table.method_origins {
        let placement = definitions.resolve(origin.placement).map_err(conflict)?;
        let method = placement
            .last()
            .ok_or_else(|| conflict("missing inherited method name"))?;
        inherited.insert(method.name);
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
    definitions: &DefinitionTable,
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
                item.declaration,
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
        if let Some(implementation) = definitions
            .parent(item.declaration)
            .map_err(conflict)?
            .and_then(|parent| implementations.get_mut(&parent))
        {
            implementation.methods.push(function.clone());
        }
    }
    Ok(implementations.into_iter().collect())
}
