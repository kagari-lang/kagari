//! Immutable graph resources with admission reused only for identical visibility.
use crate::verify::ValidatedMirModule;
use kagari_common::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_contract::{
    declarations::ownership::ReceiverOwners,
    types::{
        PublicItem,
        proofs::{
            ProofCatalog,
            implementation::Implementation,
            resources::{ProgramProofs, ProofModule},
        },
    },
};
use kagari_types::ty::substitution::TypeTransformError;
use std::{collections::HashMap, sync::Arc};

pub(super) struct ProofResources<'a> {
    proofs: ProgramProofs<'a>,
    scopes: HashMap<Arc<[usize]>, Arc<ProofCatalog<'a>>>,
}

impl<'a> ProofResources<'a> {
    pub fn new(
        modules: &'a [ValidatedMirModule],
        cancel: &CancellationToken,
    ) -> Result<Self, TypeTransformError> {
        let mut records = Vec::with_capacity(modules.len());
        for module in modules {
            cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
            let mut contracts = Vec::new();
            let mut implementations = Vec::new();
            for item in &module.abi.public_items {
                match item {
                    PublicItem::Trait(record) => {
                        let owner = DefinitionId::root(module.identity.clone())
                            .and_then(|root| root.child(DefinitionKind::Trait, &record.name, 0))
                            .map_err(|_| TypeTransformError::LimitExceeded)?;
                        contracts.push((owner, record));
                    }
                    PublicItem::InterfaceTable(table) => {
                        implementations.push(Implementation::Interface(table.as_ref()));
                    }
                    _ => {}
                }
            }
            contracts.extend(
                module
                    .abi
                    .trait_contracts
                    .iter()
                    .map(|record| (record.declaration.clone(), &record.abi)),
            );
            records.push(ProofModule {
                implementations,
                contracts,
                enumerations: module.enumerations.iter().collect(),
                native_declarations: module.abi.native_declarations.iter().collect(),
            });
        }
        ReceiverOwners::from_types(modules.iter().flat_map(|module| {
            module
                .abi
                .public_items
                .iter()
                .filter_map(|item| match item {
                    PublicItem::Type(ty) => Some((&module.identity, ty)),
                    _ => None,
                })
        }))
        .map_err(|_| TypeTransformError::InvalidContract)?;
        Ok(Self {
            proofs: ProgramProofs::new(records, cancel)?,
            scopes: HashMap::new(),
        })
    }

    /// The caller supplies sorted module positions, once per module in this graph.
    /// Return that membership together with its proof catalog; local assumptions
    /// and queries are not shared.
    pub fn scope(
        &mut self,
        indices: Vec<usize>,
        cancel: &CancellationToken,
    ) -> Result<(Arc<[usize]>, Arc<ProofCatalog<'a>>), TypeTransformError> {
        cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
        if let Some((indices, catalog)) = self.scopes.get_key_value(indices.as_slice()) {
            return Ok((indices.clone(), catalog.clone()));
        }

        let catalog = self.proofs.view(indices.iter().copied(), cancel)?;
        if !catalog.overrides_valid(cancel)? {
            return Err(TypeTransformError::InvalidContract);
        }
        let indices: Arc<[usize]> = indices.into();
        let catalog = Arc::new(catalog);
        self.scopes.insert(indices.clone(), catalog.clone());
        Ok((indices, catalog))
    }
}
