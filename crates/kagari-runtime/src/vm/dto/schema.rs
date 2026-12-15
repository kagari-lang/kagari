//! Embedder-selected contracts for owned nominal DTOs.

use std::{any::TypeId, collections::BTreeMap};

use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
use kagari_bytecode::program::CompactModule;
use kagari_exec::{
    declarations::{TypeDeclaration, TypeDef, TypeDefKind, collection::CollectionDemand},
    exec_types::PublicItem,
};

use crate::{
    api::engine::registration::InstallError, code::LinkError, native::provider::ProviderIndex,
};

use super::derive::{DerivedSchemas, DtoDefinition, DtoRegistration};

/// Host-side registration carries no executable wire metadata or Rust object layout.
#[derive(Debug, Default)]
pub(crate) struct DtoSchemas {
    declarations: BTreeMap<DefinitionId, Schema>,
    targets: BTreeMap<TypeId, DefinitionId>,
}

#[derive(Debug, Clone)]
struct Schema {
    carrier: TypeId,
    data_type: Option<TypeId>,
    detached: bool,
    definition: TypeDef,
    collections: BTreeMap<String, CollectionDemand>,
}

impl DtoSchemas {
    /// Resolve the unique Rust data type proved by a derived registration.
    pub(crate) fn target<T: 'static>(&self) -> Option<&DefinitionId> {
        self.targets.get(&TypeId::of::<T>())
    }

    pub(super) fn detached(&self, id: &DefinitionId) -> bool {
        self.declarations
            .get(id)
            .is_some_and(|schema| schema.detached)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.declarations.is_empty()
    }

    pub(crate) fn demands(&self) -> impl Iterator<Item = &CollectionDemand> {
        self.declarations
            .values()
            .flat_map(|schema| schema.collections.values())
    }

    pub(crate) fn bind<T: 'static>(
        &mut self,
        id: &DefinitionId,
        contract: TypeDeclaration,
    ) -> bool {
        let definition = &contract.definition;
        if id != &contract.declaration
            || id.kind() != Some(definition.kind.definition_kind())
            || id.name() != Some(&definition.name)
            || !matches!(definition.kind, TypeDefKind::Struct | TypeDefKind::Enum)
            || !definition.generic_params.is_empty()
            || !definition.bounds.is_empty()
            || self.declarations.contains_key(id)
            || self
                .declarations
                .values()
                .any(|other| other.carrier == TypeId::of::<T>())
        {
            return false;
        }
        self.declarations.insert(
            id.clone(),
            Schema {
                carrier: TypeId::of::<T>(),
                data_type: None,
                // A manual layout binding does not prove an owned Rust graph.
                detached: false,
                definition: contract.definition,
                collections: BTreeMap::new(),
            },
        );
        true
    }

    pub(crate) fn bind_derived<S: 'static, T: DtoDefinition>(
        &mut self,
        root: &DefinitionId,
    ) -> Result<(), InstallError> {
        let derived = DtoRegistration::prepare::<T>(root, &ProviderIndex::default())?;
        self.bind_graph(root, TypeId::of::<S>(), derived)
    }

    pub(crate) fn bind_graph(
        &mut self,
        root: &DefinitionId,
        carrier: TypeId,
        derived: DerivedSchemas,
    ) -> Result<(), InstallError> {
        let mut staged = Self::default();
        let mut by_owner = BTreeMap::<_, BTreeMap<_, _>>::new();
        for demand in derived.demands {
            let fields = by_owner.entry(demand.owner.clone()).or_default();
            if let Some(previous) = fields.insert(demand.field.clone(), demand) {
                return Err(InstallError::DtoSchema(previous.owner));
            }
        }
        for (id, data_type, definition) in derived.records {
            let collections = by_owner.remove(&id).unwrap_or_default();
            let detached = derived.detached.contains(&id);
            if id != *root
                && self.declarations.get(&id).is_some_and(|record| {
                    record.data_type == Some(data_type)
                        && record.detached == detached
                        && record.definition == definition
                        && record.collections == collections
                })
            {
                continue;
            }
            let carrier = if id == *root { carrier } else { data_type };
            if self.declarations.contains_key(&id)
                || self
                    .declarations
                    .values()
                    .chain(staged.declarations.values())
                    .any(|record| record.carrier == carrier || record.data_type == Some(data_type))
            {
                return Err(InstallError::DtoSchema(id));
            }
            staged.targets.insert(data_type, id.clone());
            staged.declarations.insert(
                id,
                Schema {
                    carrier,
                    data_type: Some(data_type),
                    detached,
                    definition,
                    collections,
                },
            );
        }
        if let Some((owner, _)) = by_owner.pop_first() {
            return Err(InstallError::DtoSchema(owner));
        }
        self.declarations.extend(staged.declarations);
        self.targets.extend(staged.targets);
        Ok(())
    }

    #[cfg(feature = "serde")]
    pub(crate) fn definition<T: 'static>(&self, id: &DefinitionId) -> Option<&TypeDef> {
        let contract = self.declarations.get(id)?;
        (contract.carrier == TypeId::of::<T>()).then_some(&contract.definition)
    }

    pub(crate) fn definition_for_value<S: 'static, T: 'static>(
        &self,
        id: &DefinitionId,
    ) -> Option<&TypeDef> {
        let contract = self.declarations.get(id)?;
        (contract.carrier == TypeId::of::<S>() || contract.data_type == Some(TypeId::of::<T>()))
            .then_some(&contract.definition)
    }

    pub(crate) fn for_declaration(&self, id: &DefinitionId) -> Option<&TypeDef> {
        self.declarations.get(id).map(|record| &record.definition)
    }

    pub(crate) fn admit(
        &self,
        modules: &[CompactModule],
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let mut admitted = Self::default();
        for (id, schema) in &self.declarations {
            check(cancel)?;
            for module in modules {
                check(cancel)?;
                if &module.identity != id.module() {
                    continue;
                }
                if declared(module, id, cancel)? != Some(&schema.definition) {
                    return Err(LinkError::DtoSchema(id.clone()));
                }
                if let Some(data_type) = schema.data_type {
                    admitted.targets.insert(data_type, id.clone());
                }
                admitted.declarations.insert(id.clone(), schema.clone());
                break;
            }
        }
        Ok(admitted)
    }
}

fn check(cancel: &CancellationToken) -> Result<(), LinkError> {
    cancel.check().map_err(|_| LinkError::Cancelled)
}

fn declared<'a>(
    module: &'a CompactModule,
    id: &DefinitionId,
    cancel: &CancellationToken,
) -> Result<Option<&'a TypeDef>, LinkError> {
    for record in &module.contract.private_types {
        check(cancel)?;
        if record.declaration == *id {
            return Ok(Some(&record.definition));
        }
    }
    let root = DefinitionId::root(module.identity.clone()).ok();
    if id.parent() != root.as_ref() || id.occurrence() != Some(0) {
        return Ok(None);
    }
    for item in &module.contract.public_items {
        check(cancel)?;
        if let PublicItem::Type(definition) = item
            && id.name() == Some(&definition.name)
            && id.kind() == Some(definition.kind.definition_kind())
        {
            return Ok(Some(definition));
        }
    }
    Ok(None)
}
