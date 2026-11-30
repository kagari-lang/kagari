//! Type-only inputs from selected declaration owners.
use crate::declaration::{TraitDef, TypeDef, module::DeclarationError};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, map::DefinitionMap, metadata::DefinitionMetadata},
};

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
