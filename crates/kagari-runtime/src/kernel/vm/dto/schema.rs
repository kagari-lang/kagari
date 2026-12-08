//! Embedder-selected contracts for owned nominal DTOs.

use std::{any::TypeId, collections::BTreeMap};

use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
use kagari_bytecode::compact::program::CompactModule;
use kagari_exec::{
    declarations::{TypeDeclaration, TypeDef, TypeDefKind},
    exec_types::PublicItem,
};

use crate::kernel::{api::engine::registration::InstallError, code::LinkError};

use super::derive::{DtoDefinition, DtoRegistration};

/// Host-side registration carries no executable wire metadata or Rust object layout.
#[derive(Debug, Default)]
pub(in crate::kernel) struct DtoSchemas(BTreeMap<DefinitionId, Schema>);

#[derive(Debug, Clone)]
struct Schema {
    carrier: TypeId,
    data_type: Option<TypeId>,
    definition: TypeDef,
}

impl DtoSchemas {
    pub(in crate::kernel) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(in crate::kernel) fn bind<T: 'static>(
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
            || self.0.contains_key(id)
            || self
                .0
                .values()
                .any(|other| other.carrier == TypeId::of::<T>())
        {
            return false;
        }
        self.0.insert(
            id.clone(),
            Schema {
                carrier: TypeId::of::<T>(),
                data_type: None,
                definition: contract.definition,
            },
        );
        true
    }

    pub(in crate::kernel) fn bind_derived<S: 'static, T: DtoDefinition>(
        &mut self,
        root: &DefinitionId,
    ) -> Result<(), InstallError> {
        let derived = DtoRegistration::prepare::<T>(root)?;
        let mut staged = BTreeMap::new();
        for (id, data_type, definition) in derived {
            if id != *root
                && self.0.get(&id).is_some_and(|record| {
                    record.data_type == Some(data_type) && record.definition == definition
                })
            {
                continue;
            }
            let carrier = if id == *root {
                TypeId::of::<S>()
            } else {
                data_type
            };
            if self.0.contains_key(&id)
                || self
                    .0
                    .values()
                    .any(|record| record.carrier == carrier || record.data_type == Some(data_type))
            {
                return Err(InstallError::DtoSchema(id));
            }
            staged.insert(
                id,
                Schema {
                    carrier,
                    data_type: Some(data_type),
                    definition,
                },
            );
        }
        self.0.extend(staged);
        Ok(())
    }

    #[cfg(feature = "serde")]
    pub(in crate::kernel) fn definition<T: 'static>(&self, id: &DefinitionId) -> Option<&TypeDef> {
        let contract = self.0.get(id)?;
        (contract.carrier == TypeId::of::<T>()).then_some(&contract.definition)
    }

    pub(in crate::kernel) fn definition_for_value<S: 'static, T: 'static>(
        &self,
        id: &DefinitionId,
    ) -> Option<&TypeDef> {
        let contract = self.0.get(id)?;
        (contract.carrier == TypeId::of::<S>() || contract.data_type == Some(TypeId::of::<T>()))
            .then_some(&contract.definition)
    }

    #[cfg(feature = "serde")]
    pub(in crate::kernel) fn for_declaration(&self, id: &DefinitionId) -> Option<&TypeDef> {
        self.0.get(id).map(|record| &record.definition)
    }

    pub(in crate::kernel) fn admit(
        &self,
        modules: &[CompactModule],
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let mut admitted = BTreeMap::new();
        for (id, schema) in &self.0 {
            check(cancel)?;
            for module in modules {
                check(cancel)?;
                if &module.identity != id.module() {
                    continue;
                }
                if declared(module, id, cancel)? != Some(&schema.definition) {
                    return Err(LinkError::DtoSchema(id.clone()));
                }
                admitted.insert(id.clone(), schema.clone());
                break;
            }
        }
        Ok(Self(admitted))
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
