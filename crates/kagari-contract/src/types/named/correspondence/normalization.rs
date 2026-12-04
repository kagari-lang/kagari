//! Semantic owner projection for reload comparisons, never executable admission.
mod type_records;

use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, check_cancel},
    },
};
use std::collections::BTreeMap;

/// Rebuild comparison records with their canonical implementation owners.
pub trait NormalizeDefinitions: Sized {
    fn normalize_definitions(
        &self,
        normalization: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError>;
}

/// The projection policy is supplied by declaration correspondence, not by any
/// wire codec, execution scope or declaration store.
pub struct DefinitionNormalization<'a> {
    project: &'a mut dyn FnMut(&DefinitionId) -> Result<DefinitionId, DefinitionReferenceError>,
    cancel: &'a CancellationToken,
}

impl<'a> DefinitionNormalization<'a> {
    /// Prepare a projection for comparing checked records. This does not admit
    /// the projected records for execution or authorize any declaration.
    pub fn new(
        project: &'a mut dyn FnMut(&DefinitionId) -> Result<DefinitionId, DefinitionReferenceError>,
        cancel: &'a CancellationToken,
    ) -> Self {
        Self { project, cancel }
    }

    pub fn cancellation(&self) -> &'a CancellationToken {
        self.cancel
    }

    pub fn check(&self) -> Result<(), DefinitionReferenceError> {
        check_cancel(self.cancel)
    }

    pub fn reference(
        &mut self,
        id: &DefinitionId,
    ) -> Result<DefinitionId, DefinitionReferenceError> {
        self.check()?;
        (self.project)(id)
    }
}

impl NormalizeDefinitions for DefinitionId {
    fn normalize_definitions(
        &self,
        normalization: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        normalization.reference(self)
    }
}

impl<T: NormalizeDefinitions> NormalizeDefinitions for Vec<T> {
    fn normalize_definitions(
        &self,
        normalization: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        map_sequence(self, |record| record.normalize_definitions(normalization))
    }
}

pub(crate) fn map_sequence<T, U>(
    source: &[T],
    convert: impl FnMut(&T) -> Result<U, DefinitionReferenceError>,
) -> Result<Vec<U>, DefinitionReferenceError> {
    if source.len() > 1_000_000 {
        return Err(DefinitionReferenceError::LimitExceeded);
    }
    source.iter().map(convert).collect()
}

pub(crate) fn map_entries<K: Ord, V>(
    source_len: usize,
    entries: impl Iterator<Item = Result<(K, V), DefinitionReferenceError>>,
) -> Result<BTreeMap<K, V>, DefinitionReferenceError> {
    if source_len > 1_000_000 {
        return Err(DefinitionReferenceError::LimitExceeded);
    }
    let mut normalized = BTreeMap::new();
    for entry in entries {
        let (key, value) = entry?;
        if normalized.insert(key, value).is_some() {
            return Err(DefinitionReferenceError::InvalidContract);
        }
    }
    Ok(normalized)
}
