//! Semantic correspondence of authored declaration headers across publications.
pub mod normalization;

use crate::{
    decode_limits::MAX_TABLE_RECORDS,
    exec_types::{
        identity::{identity_error, wire_error},
        named::{
            NamedContract, NamedDeclaration, verify::validate_impl_coherence,
            wire::NamedDeclarationRecord,
        },
    },
    layout::LayoutValidationError,
};
use bincode::{DefaultOptions, Options};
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

/// Reject overlapping trait impls across the linked inventory, including unused
/// headers from sibling dependencies, then check members under equivalent headers.
/// Different inherent blocks may share a header, but not a member identity. Trait
/// relationships may not be duplicated even when their headers are byte-identical.
pub fn validate_inventory<'a>(
    records: impl IntoIterator<Item = &'a NamedDeclaration>,
    cancel: &CancellationToken,
) -> Result<(), DefinitionReferenceError> {
    let mut inventory = Vec::new();
    let mut text_bytes = 0usize;
    for record in records {
        check_cancel(cancel)?;
        if inventory.len() >= MAX_TABLE_RECORDS {
            return Err(DefinitionReferenceError::LimitExceeded);
        }
        text_bytes = text_bytes
            .checked_add(record.ambiguous_local_body.as_ref().map_or(0, String::len))
            .ok_or(DefinitionReferenceError::LimitExceeded)?;
        if text_bytes > 64 * 1024 * 1024 {
            return Err(DefinitionReferenceError::LimitExceeded);
        }
        inventory.push(record.clone());
    }
    validate_impl_coherence(&inventory, cancel).map_err(|error| match error {
        LayoutValidationError::Cancelled => DefinitionReferenceError::Cancelled,
        LayoutValidationError::Limit { .. } => DefinitionReferenceError::LimitExceeded,
        LayoutValidationError::Invalid => DefinitionReferenceError::InvalidContract,
    })?;
    let mapped =
        DeclarationCorrespondence::new().import(&inventory, inventory.iter().cloned(), cancel)?;
    let mut seen = HashMap::new();
    for record in &mapped {
        check_cancel(cancel)?;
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
    remaining: usize,
    remaining_bytes: u64,
}

impl DeclarationCorrespondence {
    pub fn new() -> Self {
        Self {
            headers: HashMap::new(),
            next_impl: HashMap::new(),
            remaining: MAX_TABLE_RECORDS,
            remaining_bytes: 64 * 1024 * 1024,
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
            self.charge()?;
            let source = &record.declaration;
            if source.depth() != 1 || source.kind() != Some(DefinitionKind::Impl) {
                return Err(DefinitionReferenceError::InvalidContract);
            }
            let module = source.module().clone();
            let root = source.parent().expect("checked top-level implementation");
            let neutral = root
                .child(DefinitionKind::Impl, "", 0)
                .map_err(identity_error)?;
            let normalized = record.normalize_definitions(&mut DefinitionNormalization::new(
                &mut |id| {
                    self.charge()?;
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
            let key = (module.clone(), self.header_key(&normalized, cancel)?);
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
                self.charge()?;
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
        let size = codec
            .serialized_size(&encoded)
            .map_err(|_| DefinitionReferenceError::InvalidContract)?;
        self.remaining_bytes = self
            .remaining_bytes
            .checked_sub(size)
            .ok_or(DefinitionReferenceError::LimitExceeded)?;
        codec
            .serialize(&encoded)
            .map_err(|_| DefinitionReferenceError::InvalidContract)
    }

    fn charge(&mut self) -> Result<(), DefinitionReferenceError> {
        self.remaining = self
            .remaining
            .checked_sub(1)
            .ok_or(DefinitionReferenceError::LimitExceeded)?;
        Ok(())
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
