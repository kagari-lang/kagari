//! Type-only inputs from selected declaration owners.
use crate::declarations::{TraitDef, TypeDef};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_types::declaration::DeclarationError;

use std::collections::BTreeMap;

/// Nominal and trait definitions selected from an owner's catalog. This is not a
/// complete module namespace and cannot establish what an ordinary `pub use` binds.
#[derive(Debug, Clone)]
pub struct ModuleTypeCatalog {
    owner: ModuleIdentity,
    types: Vec<TypeDef>,
    traits: Vec<TraitDef>,
}

impl ModuleTypeCatalog {
    /// Project actual records from catalog maps. The caller selects an admitted module.
    pub fn select(
        owner: &ModuleIdentity,
        types: &BTreeMap<DefinitionId, TypeDef>,
        traits: &BTreeMap<DefinitionId, TraitDef>,
        cancel: &CancellationToken,
    ) -> Result<Self, DeclarationError> {
        let matches = |id: &DefinitionId, kind, name: &str| {
            id.module() == owner
                && id.depth() == 1
                && id.kind() == Some(kind)
                && id.name() == Some(name)
                && id.occurrence() == Some(0)
        };
        let cancelled = |_| DeclarationError("catalog selection cancelled".into());
        cancel.check().map_err(cancelled)?;
        let mut selected_types = Vec::new();
        let mut selected_traits = Vec::new();
        for (id, ty) in types {
            cancel.check().map_err(cancelled)?;
            if matches(id, ty.kind.definition_kind(), &ty.name) {
                selected_types.push(ty.clone());
            }
        }
        for (id, item) in traits {
            cancel.check().map_err(cancelled)?;
            if matches(id, DefinitionKind::Trait, &item.name) {
                selected_traits.push(item.clone());
            }
        }
        Ok(Self {
            owner: owner.clone(),
            types: selected_types,
            traits: selected_traits,
        })
    }

    pub fn owner(&self) -> &ModuleIdentity {
        &self.owner
    }

    pub fn types(&self) -> &[TypeDef] {
        &self.types
    }

    pub fn traits(&self) -> &[TraitDef] {
        &self.traits
    }
}
