//! Metadata-only correspondence between exact publications of one installation.
use crate::{
    error::{RuntimeError, reason::CancellationReason},
    module::{
        ModuleStore, VerifiedProgram,
        dispatch::{PublicationToken, invalid},
    },
    reload::updates::headers,
};

use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
    },
};
use kagari_contract::{
    decode_limits::MAX_TABLE_RECORDS,
    types::named::{
        NamedDeclaration,
        correspondence::{
            DeclarationCorrespondence,
            normalization::{DefinitionNormalization, NormalizeDefinitions},
        },
    },
};
use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

/// A non-reused installation-local identity, including named declaration binders.
/// Its number is not a portable ID or authority to call a private declaration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StableDeclarationId(u64);

/// Cumulative correspondence names and impl headers, never executable payloads.
#[derive(Debug)]
pub(super) struct DeclarationIndex {
    records: References,
    stable: Vec<StableDeclarationId>,
    headers: Vec<NamedDeclaration>,
}

#[derive(Debug)]
struct References(Vec<DefinitionId>);

impl References {
    fn for_program(program: &VerifiedProgram) -> Result<Self, RuntimeError> {
        let mut ids = HashSet::new();
        // A child reference also identifies its declaration/binder ancestors.
        // This correspondence set does not grant lexical membership.
        for id in program.definition_references.iter() {
            let mut next = Some(id);
            while let Some(id) = next {
                if !ids.insert(id.clone()) {
                    break;
                }
                if ids.len() > MAX_TABLE_RECORDS {
                    return Err(RuntimeError::resource_limit(
                        "publication declaration index",
                    ));
                }
                next = id.parent();
            }
        }
        let mut ids: Vec<_> = ids.into_iter().collect();
        ids.sort_unstable();
        Ok(Self(ids))
    }
}

impl DefinitionReferences for References {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        for id in &self.0 {
            check_cancel(cancel)?;
            visit(id)?;
        }
        Ok(())
    }
}

impl NormalizeDefinitions for References {
    fn normalize_definitions(
        &self,
        normalization: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        self.0
            .iter()
            .map(|id| normalization.reference(id))
            .collect::<Result<Vec<_>, _>>()
            .map(Self)
    }
}

/// Original-to-stable references for one publication. Clones retain only metadata.
/// Keep it beside lexical records: the same impl occurrence can name different
/// semantic headers in two verified publications.
#[derive(Debug)]
pub struct PublicationDefinitions {
    pub(super) token: PublicationToken,
    published: AtomicBool,
    stable: HashMap<DefinitionId, StableDeclarationId>,
    canonical_ids: HashMap<StableDeclarationId, DefinitionId>,
    originals: HashMap<StableDeclarationId, Vec<DefinitionId>>,
}

impl PublicationDefinitions {
    pub(in crate::module) fn mark_published(&self) {
        self.published.store(true, Ordering::Release);
    }

    pub(super) fn is_published(&self) -> bool {
        self.published.load(Ordering::Acquire)
    }

    pub fn publication_token(&self) -> PublicationToken {
        self.token
    }

    pub fn stable_declaration(
        &self,
        id: &DefinitionId,
    ) -> Result<StableDeclarationId, RuntimeError> {
        self.stable
            .get(id)
            .copied()
            .ok_or_else(|| invalid("unmapped publication declaration"))
    }

    pub(super) fn same_installation(&self, other: &Self) -> bool {
        self.token.registry == other.token.registry
            && self.token.installation == other.token.installation
    }

    pub(super) fn canonicalize<T: NormalizeDefinitions>(
        &self,
        source: &Self,
        records: &T,
        cancel: &CancellationToken,
    ) -> Result<T, RuntimeError> {
        if !self.same_installation(source) {
            return Err(invalid("foreign declaration correspondence"));
        }
        records
            .normalize_definitions(&mut DefinitionNormalization::new(
                &mut |id| {
                    let stable = source
                        .stable
                        .get(id)
                        .ok_or(DefinitionReferenceError::InvalidContract)?;
                    self.canonical_ids
                        .get(stable)
                        .cloned()
                        .ok_or(DefinitionReferenceError::InvalidContract)
                },
                cancel,
            ))
            .map_err(mapping_error)
    }

    pub(super) fn original_for(
        &self,
        stable: StableDeclarationId,
        preferred: &HashMap<StableDeclarationId, DefinitionId>,
    ) -> Result<DefinitionId, DefinitionReferenceError> {
        if let Some(id) = preferred.get(&stable) {
            return Ok(id.clone());
        }
        match self.originals.get(&stable).map(Vec::as_slice) {
            Some([id]) => Ok(id.clone()),
            _ => Err(DefinitionReferenceError::InvalidContract),
        }
    }
}

/// Checked ID-to-ID transport, not type inference or replacement implementation search.
/// Equivalent inherent impl blocks can have multiple original owner IDs. A selected
/// target supplies its declaration ancestors and binder owners; unresolved ambiguity
/// is an error, never a source-order choice.
#[derive(Debug, Clone)]
pub struct PublicationMapping {
    source: Arc<PublicationDefinitions>,
    target: Arc<PublicationDefinitions>,
    preferred: Arc<HashMap<StableDeclarationId, DefinitionId>>,
}

impl PublicationMapping {
    /// Transport lexical keys of an already applied witness. Supplied closed
    /// values are not admitted by this projection; their TypeArguments and proof
    /// records retain the original supplying publication/installation.
    pub(crate) fn remap_applied<T: NormalizeDefinitions>(
        &self,
        records: &T,
        cancel: &CancellationToken,
    ) -> Result<T, RuntimeError> {
        records
            .normalize_definitions(&mut DefinitionNormalization::new(
                &mut |id| {
                    if self.source.stable.contains_key(id) {
                        self.map(id)
                            .map_err(|_| DefinitionReferenceError::InvalidContract)
                    } else {
                        Ok(id.clone())
                    }
                },
                cancel,
            ))
            .map_err(mapping_error)
    }

    pub(super) fn new(
        source: Arc<PublicationDefinitions>,
        target: Arc<PublicationDefinitions>,
        preferred: impl IntoIterator<Item = DefinitionId>,
    ) -> Result<Self, RuntimeError> {
        if !source.same_installation(&target) {
            return Err(invalid("foreign publication mapping"));
        }
        let mut chosen = HashMap::new();
        // Exact transport retains each original ID; no preferred correspondence
        // is consulted by map() in this case.
        for id in preferred {
            let stable = target.stable_declaration(&id)?;
            if chosen
                .insert(stable, id.clone())
                .is_some_and(|old| old != id)
            {
                return Err(invalid("ambiguous selected binder correspondence"));
            }
        }
        Ok(Self {
            source,
            target,
            preferred: Arc::new(chosen),
        })
    }

    /// Reuse the selected binder correspondence for another retained source.
    /// This changes only the metadata origin; it performs no ID search or inference.
    pub(super) fn for_source(
        &self,
        source: Arc<PublicationDefinitions>,
    ) -> Result<Self, RuntimeError> {
        if !source.same_installation(&self.target) {
            return Err(invalid("foreign publication mapping"));
        }
        Ok(Self {
            source,
            target: self.target.clone(),
            preferred: self.preferred.clone(),
        })
    }

    pub fn source(&self) -> &PublicationDefinitions {
        &self.source
    }

    pub fn target(&self) -> &PublicationDefinitions {
        &self.target
    }

    pub fn map(&self, id: &DefinitionId) -> Result<DefinitionId, RuntimeError> {
        let stable = self.source.stable_declaration(id)?;
        // Exact transport must not collapse distinct but equivalent impl blocks.
        if Arc::ptr_eq(&self.source, &self.target) {
            return Ok(id.clone());
        }
        self.target
            .original_for(stable, &self.preferred)
            .map_err(mapping_error)
    }

    /// Rebuild checked lexical binders in the selected publication. Missing or
    /// ambiguous correspondence and cancellation fail without inference.
    pub fn remap<T: NormalizeDefinitions>(
        &self,
        records: &T,
        cancel: &CancellationToken,
    ) -> Result<T, RuntimeError> {
        records
            .normalize_definitions(&mut DefinitionNormalization::new(
                &mut |id| {
                    self.map(id)
                        .map_err(|_| DefinitionReferenceError::InvalidContract)
                },
                cancel,
            ))
            .map_err(mapping_error)
    }
}

impl DeclarationIndex {
    pub(super) fn prepare(
        store: &ModuleStore,
        token: PublicationToken,
        previous: Option<&Self>,
        program: &VerifiedProgram,
    ) -> Result<(Self, Arc<PublicationDefinitions>), RuntimeError> {
        let cancel = CancellationToken::default();
        let mut correspondence = DeclarationCorrespondence::new();
        let mut known = HashMap::new();
        let mut retained_headers = Vec::new();
        if let Some(previous) = previous {
            let imported = correspondence
                .import(&previous.records, previous.headers.iter().cloned(), &cancel)
                .map_err(mapping_error)?;
            known.extend(
                imported
                    .0
                    .iter()
                    .cloned()
                    .zip(previous.stable.iter().copied()),
            );
            retained_headers = correspondence
                .import(&previous.headers, previous.headers.iter().cloned(), &cancel)
                .map_err(mapping_error)?;
        }
        let headers = headers(program);
        let references = References::for_program(program)?;
        let imported = correspondence
            .import(&references, headers.iter().cloned(), &cancel)
            .map_err(mapping_error)?;
        let imported_headers = correspondence
            .import(&headers, headers.iter().cloned(), &cancel)
            .map_err(mapping_error)?;
        let mut stable = HashMap::new();
        let mut canonical_ids = HashMap::new();
        let mut originals: HashMap<StableDeclarationId, Vec<DefinitionId>> = HashMap::new();
        for (original, canonical) in references.0.into_iter().zip(imported.0) {
            let identity = match known.get(&canonical) {
                Some(identity) => *identity,
                None => {
                    if known.len() >= MAX_TABLE_RECORDS {
                        return Err(RuntimeError::resource_limit(
                            "installation declaration index",
                        ));
                    }
                    let identity = StableDeclarationId(store.reserve_declaration()?);
                    known.insert(canonical.clone(), identity);
                    identity
                }
            };
            stable.insert(original.clone(), identity);
            canonical_ids.insert(identity, canonical);
            originals.entry(identity).or_default().push(original);
        }
        retained_headers.extend(imported_headers);
        let mut header_index = HashMap::new();
        for header in retained_headers {
            if let Some(previous) = header_index.insert(header.declaration.clone(), header.clone())
                && previous != header
            {
                return Err(invalid("changed stable implementation header"));
            }
        }
        // Stable-ID ordering makes rebuilding the metadata index deterministic; IDs
        // reserved by abandoned candidates are holes, never reassigned declarations.
        let mut entries: Vec<_> = known.into_iter().collect();
        entries.sort_by_key(|(_, stable)| stable.0);
        let (records, identities): (Vec<_>, Vec<_>) = entries.into_iter().unzip();
        let mut headers: Vec<_> = header_index.into_values().collect();
        headers.sort_unstable_by(|a, b| a.declaration.cmp(&b.declaration));
        let index = Self {
            records: References(records),
            stable: identities,
            headers,
        };
        let scope = PublicationDefinitions {
            token,
            published: AtomicBool::new(false),
            stable,
            canonical_ids,
            originals,
        };
        Ok((index, Arc::new(scope)))
    }
}

pub(super) fn mapping_error(error: DefinitionReferenceError) -> RuntimeError {
    match error {
        DefinitionReferenceError::Cancelled => {
            RuntimeError::from(CancellationReason::DeclarationCorrespondenceCancelled)
        }
        DefinitionReferenceError::LimitExceeded => {
            RuntimeError::resource_limit("declaration correspondence")
        }
        error => invalid(format!("declaration correspondence: {error}")),
    }
}
