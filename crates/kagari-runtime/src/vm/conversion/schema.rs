//! Embedder-selected contracts for owned nominal records.

use std::{any::TypeId, collections::BTreeMap};

use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
use kagari_bytecode::program::{CompactModule, contract::Shape};
use kagari_exec::{
    declarations::{TypeDeclaration, TypeDef, TypeDefKind, collection::CollectionDemand},
    layout::definition::{FieldProof, enum_matches, struct_matches},
};
use kagari_types::variant::VariantShape;

use crate::{
    api::engine::registration::InstallError,
    code::LinkError,
    native::{binding::storage::StorageUse, provider::ProviderIndex},
};

use super::{
    derive::{DerivedSchemas, RecordDefinition, RecordKind, RecordRegistration},
    named::{Record, RecordSchema},
};

/// The authority required by a particular codec, independent of its script type.
pub(crate) enum RecordIdentity {
    Derived(TypeId),
    Named {
        marker: TypeId,
        data: TypeId,
        kind: RecordKind,
    },
    #[cfg(feature = "serde")]
    Serde(TypeId),
}

impl RecordIdentity {
    pub(super) fn named<S: RecordSchema, T: Record>() -> Self {
        Self::Named {
            marker: TypeId::of::<S>(),
            data: TypeId::of::<T>(),
            kind: T::RECORD_KIND,
        }
    }

    #[cfg(feature = "serde")]
    pub(super) fn serde<S: RecordSchema>() -> Self {
        Self::Serde(TypeId::of::<S>())
    }
}

/// Host-side registration carries no executable wire metadata or Rust object layout.
#[derive(Debug, Default)]
pub(crate) struct RecordSchemas {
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

impl RecordSchemas {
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

    pub(crate) fn bind_derived<S: 'static, T: RecordDefinition>(
        &mut self,
        root: &DefinitionId,
    ) -> Result<Vec<StorageUse>, InstallError> {
        let derived = RecordRegistration::prepare::<T>(root, &ProviderIndex::default())?;
        self.bind_graph(root, TypeId::of::<S>(), derived)
    }

    pub(crate) fn bind_graph(
        &mut self,
        root: &DefinitionId,
        carrier: TypeId,
        derived: DerivedSchemas,
    ) -> Result<Vec<StorageUse>, InstallError> {
        let mut staged = Self::default();
        let mut by_owner = BTreeMap::<_, BTreeMap<_, _>>::new();
        for demand in derived.demands {
            let fields = by_owner.entry(demand.owner.clone()).or_default();
            if let Some(previous) = fields.insert(demand.field.clone(), demand) {
                return Err(InstallError::RecordSchema(previous.owner));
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
                return Err(InstallError::RecordSchema(id));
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
            return Err(InstallError::RecordSchema(owner));
        }
        self.declarations.extend(staged.declarations);
        self.targets.extend(staged.targets);
        Ok(derived.storage)
    }

    pub(crate) fn definition(
        &self,
        id: &DefinitionId,
        identity: RecordIdentity,
    ) -> Option<&TypeDef> {
        let schema = self.declarations.get(id)?;
        let matches = match identity {
            RecordIdentity::Derived(data) => schema.data_type == Some(data),
            RecordIdentity::Named { marker, data, kind } => {
                (schema.carrier == marker || schema.data_type == Some(data))
                    && schema.definition.kind == kind.definition()
            }
            #[cfg(feature = "serde")]
            RecordIdentity::Serde(marker) => {
                schema.carrier == marker
                    && matches!(
                        schema.definition.kind,
                        TypeDefKind::Struct | TypeDefKind::Enum
                    )
            }
        };
        matches.then_some(&schema.definition)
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
                if !declared(module, id, &schema.definition, cancel)? {
                    return Err(LinkError::RecordSchema(id.clone()));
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

fn declared(
    module: &CompactModule,
    id: &DefinitionId,
    definition: &TypeDef,
    cancel: &CancellationToken,
) -> Result<bool, LinkError> {
    for item in &module.layouts {
        check(cancel)?;
        if item.declaration() != Some(id) {
            continue;
        }
        let valid = match &item.shape {
            Shape::Structure(s) => struct_matches(s, definition, FieldProof::Exact, cancel),
            Shape::Enumeration { layout, .. } => {
                // The executable retains named payload order. Field labels
                // belong to the installed record schema.
                let mut expected = definition.clone();
                for v in &mut expected.variants {
                    if let VariantShape::Named(labels) = &mut v.shape {
                        *labels = (0..v.payload.len()).map(|n| n.to_string()).collect();
                    }
                }
                enum_matches(layout, &expected, FieldProof::Exact, cancel)
            }
            Shape::Service { .. } => return Ok(false),
        };
        check(cancel)?;
        return Ok(valid.unwrap_or(false));
    }
    Ok(false)
}
