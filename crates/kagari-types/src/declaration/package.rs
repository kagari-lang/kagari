//! Publishable module records and type-only inputs from selected declaration owners.
use crate::declaration::{
    TraitDef, TypeDef,
    module::{DeclarationError, ModuleDecl},
};
use kagari_common::{
    cancellation::CancellationToken,
    identifier::is_package_alias,
    identity::{
        DefinitionKind, ModuleIdentity, PackageDependency, PackageId, map::DefinitionMap,
        metadata::DefinitionMetadata,
    },
};

use std::collections::BTreeMap;

/// Bind dependencies once per importer. Type-only owners participate in signature
/// checking but do not publish source files, value names, or implementations.
pub struct DeclarationPackage<'a> {
    pub id: PackageId,
    pub dependencies: Vec<PackageDependency>,
    pub modules: Vec<&'a DefinitionMetadata<ModuleDecl>>,
    pub type_providers: Vec<ModuleTypeCatalog>,
}

impl<'a> DeclarationPackage<'a> {
    /// Check ownership and normalize direct dependency names without adding module edges.
    pub fn bindings(&self) -> Result<BTreeMap<String, PackageId>, DeclarationError> {
        if self.id.0.is_empty() {
            return Err(DeclarationError("empty package identity".into()));
        }
        let mut bindings = BTreeMap::new();
        for dependency in &self.dependencies {
            if !is_package_alias(&dependency.name)
                || dependency.target.0.is_empty()
                || dependency.target == self.id
                || bindings
                    .insert(dependency.name.clone(), dependency.target.clone())
                    .is_some()
            {
                return Err(DeclarationError(format!(
                    "invalid dependency {dependency:?} of {:?}",
                    self.id
                )));
            }
        }
        for owner in self
            .modules
            .iter()
            .map(|m| &m.records().identity)
            .chain(self.type_providers.iter().map(ModuleTypeCatalog::owner))
        {
            if owner.package != self.id {
                return Err(DeclarationError(format!(
                    "{owner} does not belong to package {:?}",
                    self.id
                )));
            }
        }
        Ok(bindings)
    }

    pub fn new(
        id: PackageId,
        dependencies: impl IntoIterator<Item = PackageDependency>,
        modules: impl IntoIterator<Item = &'a DefinitionMetadata<ModuleDecl>>,
    ) -> Self {
        Self {
            id,
            dependencies: dependencies.into_iter().collect(),
            modules: modules.into_iter().collect(),
            type_providers: vec![],
        }
    }
}

/// Nominal and trait definitions selected from an owner's catalog. This is not a
/// complete module namespace and cannot establish what an ordinary `pub use` binds.
#[derive(Debug, Clone)]
pub struct ModuleTypeCatalog {
    owner: ModuleIdentity,
    types: DefinitionMetadata<Vec<TypeDef>>,
    traits: DefinitionMetadata<Vec<TraitDef>>,
}

impl ModuleTypeCatalog {
    /// Project actual records from scoped catalog maps; merely interning a path is not evidence.
    pub fn select(
        owner: &ModuleIdentity,
        types: &DefinitionMap<TypeDef>,
        traits: &DefinitionMap<TraitDef>,
        cancel: &CancellationToken,
    ) -> Result<Self, DeclarationError> {
        let definitions = types.context().snapshot();
        if definitions.id() != traits.context().snapshot().id() {
            return Err(DeclarationError("catalog scopes differ".into()));
        }
        let root = definitions
            .lookup_root(owner)
            .ok_or_else(|| DeclarationError(format!("unknown catalog owner {owner}")))?;
        let mut selected_types = Vec::new();
        let mut selected_traits = Vec::new();
        for (id, ty) in types.entries() {
            cancel
                .check()
                .map_err(|_| DeclarationError("catalog selection cancelled".into()))?;
            if definitions.lookup_child(root, ty.kind.definition_kind(), &ty.name, 0) == Some(id) {
                selected_types.push(ty.clone());
            }
        }
        for (id, item) in traits.entries() {
            cancel
                .check()
                .map_err(|_| DeclarationError("catalog selection cancelled".into()))?;
            if definitions.lookup_child(root, DefinitionKind::Trait, &item.name, 0) == Some(id) {
                selected_traits.push(item.clone());
            }
        }
        Ok(Self {
            owner: owner.clone(),
            types: DefinitionMetadata::checked(definitions.clone(), selected_types, cancel)
                .map_err(|e| DeclarationError(e.to_string()))?,
            traits: DefinitionMetadata::checked(definitions, selected_traits, cancel)
                .map_err(|e| DeclarationError(e.to_string()))?,
        })
    }

    pub fn owner(&self) -> &ModuleIdentity {
        &self.owner
    }

    pub fn types(&self) -> &DefinitionMetadata<Vec<TypeDef>> {
        &self.types
    }

    pub fn traits(&self) -> &DefinitionMetadata<Vec<TraitDef>> {
        &self.traits
    }
}
