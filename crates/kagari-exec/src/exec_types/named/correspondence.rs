//! Semantic correspondence of authored declaration headers across publications.
pub mod normalization;

use crate::exec_types::{
    identity::{identity_error, wire_error},
    named::{NamedContract, NamedDeclaration, wire::NamedDeclarationRecord},
};
use bincode::{DefaultOptions, Options};
use blake3::hash;
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind, ModuleIdentity,
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
        wire::PortableDefinitionTable,
    },
};
use normalization::{DefinitionNormalization, NormalizeDefinitions};
use std::collections::HashMap;

/// Reject collisions in the concrete declaration namespace after rebasing
/// implementation owners. Sema owns overlap between open implementations.
pub fn validate_inventory<'a>(
    records: impl IntoIterator<Item = &'a NamedDeclaration>,
    cancel: &CancellationToken,
) -> Result<(), DefinitionReferenceError> {
    let mut inventory = Vec::new();
    for record in records {
        check_cancel(cancel)?;
        inventory
            .try_reserve(1)
            .map_err(|_| DefinitionReferenceError::LimitExceeded)?;
        inventory.push(record);
    }
    // Plain inventories already have their final authored coordinates.
    // Keep the original records when no implementation owner can be rebased.
    let mapped = if inventory
        .iter()
        .any(|record| matches!(record.contract, NamedContract::Implementation(_)))
    {
        let owned = inventory
            .iter()
            .map(|&record| record.clone())
            .collect::<Vec<_>>();
        Some(DeclarationCorrespondence::new().import(&owned, owned.iter().cloned(), cancel)?)
    } else {
        for record in &inventory {
            record.visit_definition_ids(
                &mut |id| {
                    let mut root = id;
                    while root.depth() > 1 {
                        root = root.parent().expect("non-root definition");
                    }
                    if root.kind() == Some(DefinitionKind::Impl) {
                        return Err(DefinitionReferenceError::InvalidContract);
                    }
                    Ok(())
                },
                cancel,
            )?;
        }
        None
    };
    let mut seen = HashMap::new();
    for (index, record) in inventory.into_iter().enumerate() {
        check_cancel(cancel)?;
        let record = mapped.as_ref().map_or(record, |rows| &rows[index]);
        if let Some(previous) = seen.insert(&record.declaration, record) {
            let equivalent_inherent = matches!((&previous.contract, &record.contract), (NamedContract::Implementation(a), NamedContract::Implementation(b)) if a.trait_type.is_none() && b.trait_type.is_none() && a == b);
            if !equivalent_inherent {
                return Err(DefinitionReferenceError::InvalidContract);
            }
        }
    }
    Ok(())
}

/// One comparison scope for prior and candidate authored contracts.
/// Equivalent impl headers share an owner after alpha-normalizing their binders.
/// Exact header bytes are keys; neither hashes nor source-order occurrences decide
/// correspondence. Ordinary declarations retain their authored parent/name paths.
#[derive(Debug)]
pub struct DeclarationCorrespondence {
    headers: HashMap<(ModuleIdentity, Vec<u8>), DefinitionId>,
    next_impl: HashMap<ModuleIdentity, u32>,
}

impl DeclarationCorrespondence {
    pub fn new() -> Self {
        Self {
            headers: HashMap::new(),
            next_impl: HashMap::new(),
        }
    }

    /// Normalize implementation-owned names using the complete verified inventory.
    /// Ordinary names keep their exact identity. Missing impl correspondence is
    /// an error, not a fallback to raw occurrences. The result is comparison data.
    pub fn import<T: DefinitionReferences + NormalizeDefinitions>(
        &mut self,
        records: &T,
        inventory: impl IntoIterator<Item = NamedDeclaration>,
        cancel: &CancellationToken,
    ) -> Result<T, DefinitionReferenceError> {
        let mut implementations = HashMap::new();
        for record in inventory {
            check_cancel(cancel)?;
            if !matches!(record.contract, NamedContract::Implementation(_)) {
                continue;
            }
            let module = record.declaration.module().clone();
            let key = (module.clone(), self.impl_header(&record, cancel)?);
            let root = record
                .declaration
                .parent()
                .expect("checked top-level implementation");
            let target = if let Some(target) = self.headers.get(&key) {
                target.clone()
            } else {
                let next = self.next_impl.entry(module).or_default();
                let target = root
                    .child(DefinitionKind::Impl, "", *next)
                    .map_err(identity_error)?;
                *next = next
                    .checked_add(1)
                    .ok_or(DefinitionReferenceError::LimitExceeded)?;
                self.headers.insert(key, target.clone());
                target
            };
            if implementations.insert(record.declaration, target).is_some() {
                return Err(DefinitionReferenceError::InvalidContract);
            }
        }
        let mut names = HashMap::new();
        records.visit_definition_ids(
            &mut |id| {
                check_cancel(cancel)?;
                if !names.contains_key(id) {
                    let mut owner = id;
                    while owner.depth() > 1 {
                        owner = owner.parent().expect("non-root definition");
                    }
                    let target = if owner.kind() == Some(DefinitionKind::Impl) {
                        let target = implementations
                            .get(owner)
                            .ok_or(DefinitionReferenceError::InvalidContract)?;
                        replace_owner(id, target)?
                    } else {
                        id.clone()
                    };
                    names.insert(id.clone(), target);
                }
                Ok(())
            },
            cancel,
        )?;
        records.normalize_definitions(&mut DefinitionNormalization::new(
            &mut |id| {
                names
                    .get(id)
                    .cloned()
                    .ok_or(DefinitionReferenceError::InvalidContract)
            },
            cancel,
        ))
    }

    /// Assign an opaque linker name independent of the source order of impls.
    /// Only the compiler makes this choice. Loaders compare the resulting symbol.
    pub fn implementation_id(
        &mut self,
        record: &NamedDeclaration,
        cancel: &CancellationToken,
    ) -> Result<DefinitionId, DefinitionReferenceError> {
        if !matches!(record.contract, NamedContract::Implementation(_)) {
            return Err(DefinitionReferenceError::InvalidContract);
        }
        let header = self.impl_header(record, cancel)?;
        let root = record.declaration.parent().expect("checked implementation");
        root.child(DefinitionKind::Impl, hash(&header).to_hex().as_str(), 0)
            .map_err(identity_error)
    }

    fn impl_header(
        &mut self,
        record: &NamedDeclaration,
        cancel: &CancellationToken,
    ) -> Result<Vec<u8>, DefinitionReferenceError> {
        let source = &record.declaration;
        if source.depth() != 1 || source.kind() != Some(DefinitionKind::Impl) {
            return Err(DefinitionReferenceError::InvalidContract);
        }

        let root = source.parent().expect("checked top-level implementation");
        let neutral = root
            .child(DefinitionKind::Impl, "", 0)
            .map_err(identity_error)?;
        let mut normalized = record.normalize_definitions(&mut DefinitionNormalization::new(
            &mut |id| {
                if source.contains(id) {
                    replace_owner(id, &neutral)
                } else if id
                    .segments()
                    .iter()
                    .any(|segment| segment.kind == DefinitionKind::Impl)
                {
                    Err(DefinitionReferenceError::InvalidContract)
                } else {
                    Ok(id.clone())
                }
            },
            cancel,
        ))?;
        if let NamedContract::Implementation(header) = &mut normalized.contract {
            header.bounds.clear();
        }
        self.header_key(&normalized, cancel)
    }

    fn header_key(
        &mut self,
        record: &NamedDeclaration,
        cancel: &CancellationToken,
    ) -> Result<Vec<u8>, DefinitionReferenceError> {
        let mut references = Vec::new();
        record.visit_definition_ids(
            &mut |id| {
                references.push(id.clone());
                Ok(())
            },
            cancel,
        )?;
        let encoding = PortableDefinitionTable::encode(&references).map_err(wire_error)?;
        let wire = NamedDeclarationRecord::encode(record, &encoding, cancel)?;
        let encoded = (encoding.table, wire);
        let codec = DefaultOptions::new()
            .with_fixint_encoding()
            .with_little_endian();
        codec
            .serialize(&encoded)
            .map_err(|_| DefinitionReferenceError::InvalidContract)
    }
}

impl Default for DeclarationCorrespondence {
    fn default() -> Self {
        Self::new()
    }
}

fn replace_owner(
    id: &DefinitionId,
    new_owner: &DefinitionId,
) -> Result<DefinitionId, DefinitionReferenceError> {
    let mut projected = new_owner.clone();
    for segment in id.segments().into_iter().skip(1) {
        projected = projected
            .child(segment.kind, segment.name, segment.occurrence)
            .map_err(identity_error)?;
    }
    Ok(projected)
}
