//! Session-owned Tier 1 products. Project views retain their own Arcs.

use super::{
    SourceCacheStats, error_boundaries::PhysicalParse, recency::Recency,
    semantic_cache::Fingerprint,
};
use crate::language::attributes::{self, Attributes};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    observe,
};
use kagari_hir::{
    collections::HashMap,
    lower::{LoweredModule, lower_module_controlled},
};
use kagari_source::{identity::FileId, source::SourceFile};
use kagari_syntax::{
    ast::module::{ModuleLocation, ModuleSyntax},
    parser::{ParseLimits, ParseOptions, parse},
};
use std::{
    hash::{Hash, Hasher},
    sync::Arc,
};

pub(super) const MIN_DOCUMENT_CAPACITY: usize = 4096;
const SNAPSHOT_HEADROOM: usize = 256;
const LOWERINGS_PER_DOCUMENT: usize = 32;

/// The retained allocation proves equality of the complete supplied view, including
/// physical origin, module owner, extent and copied-source mappings. Equal data in
/// different allocations deliberately misses.
#[derive(Debug, Clone)]
struct DocumentKey {
    source: Arc<SourceFile>,
    limits: ParseLimits,
}

impl PartialEq for DocumentKey {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.source, &other.source) && self.limits == other.limits
    }
}

impl Eq for DocumentKey {}

impl Hash for DocumentKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        let ParseLimits {
            max_diagnostics,
            max_nesting,
            max_tree_depth,
        } = self.limits;
        (
            Arc::as_ptr(&self.source),
            max_diagnostics,
            max_nesting,
            max_tree_depth,
        )
            .hash(state);
    }
}

/// LRU by supplied view. Preparation touches the complete active snapshot before
/// eviction, so a miss cannot evict an active document that it has yet to visit.
#[derive(Debug, Default, Clone)]
pub(super) struct SourceCache {
    documents: Recency<DocumentKey, CachedDocument>,
    pub(super) stats: SourceCacheStats,
}

impl SourceCache {
    pub(super) fn finish_prepare(&mut self, snapshot_files: usize) {
        let capacity = MIN_DOCUMENT_CAPACITY.max(snapshot_files.saturating_add(SNAPSHOT_HEADROOM));
        while self.documents.len() > capacity {
            self.documents.pop_oldest().expect("overfull source cache");
            observe::count("syntax.evictions", 1);
            self.stats.evictions += 1;
        }
    }

    pub(super) fn document(
        &mut self,
        source: &Arc<SourceFile>,
        limits: ParseLimits,
        cancel: &CancellationToken,
    ) -> Result<(&mut CachedDocument, &mut SourceCacheStats), Cancelled> {
        cancel.check()?;
        let key = DocumentKey {
            source: source.clone(),
            limits,
        };
        if self.documents.contains(&key) {
            observe::count("syntax.cache_hits", 1);
            self.stats.hits += 1;
        } else {
            self.stats.misses += 1;
            let _stage = observe::span("syntax.parse");
            let physical = Arc::new(PhysicalParse::new(parse(
                source,
                ParseOptions { limits },
                cancel,
            )?));
            cancel.check()?;
            self.documents.insert(
                key.clone(),
                CachedDocument {
                    physical,
                    lowered: HashMap::default(),
                },
            );
        }
        cancel.check()?;
        Ok((
            self.documents.get_mut(&key).expect("cached source"),
            &mut self.stats,
        ))
    }
}

#[derive(Debug, Clone)]
pub(super) struct CachedDocument {
    pub(super) physical: Arc<PhysicalParse>,
    lowered: HashMap<FileId, (ModuleLocation, CachedLowering)>,
}

#[derive(Debug, Clone)]
pub(super) struct CachedLowering {
    pub(super) attributes: Option<Arc<Attributes>>,
    pub(super) lowered: Arc<LoweredModule>,
    pub(super) items_digest: Fingerprint,
}

impl CachedDocument {
    // Discovery derives inherited provenance, module identity and extent from the
    // exact supplied view and parse-local locator. The allocator supplies the logical
    // FileId separately, so match it as well before sharing the lowering.
    pub(super) fn lower(
        &mut self,
        source: Arc<SourceFile>,
        syntax: &ModuleSyntax,
        location: &ModuleLocation,
        stats: &mut SourceCacheStats,
        cancel: &CancellationToken,
    ) -> Result<CachedLowering, Cancelled> {
        let file = source.id();
        if let Some((cached_location, lowered)) = self.lowered.get(&file)
            && cached_location == location
        {
            cancel.check()?;
            observe::count("hir.cache_hits", 1);
            return Ok(lowered.clone());
        }
        stats.lowerings += 1;
        let _stage = observe::span("hir.lower");
        let lowered = Arc::new(lower_module_controlled(source, syntax, cancel));
        // Controlled lowering may return partial HIR on cancellation.
        cancel.check()?;
        let headers = &lowered.module.headers;
        observe::count("hir.items", headers.items.len());
        observe::count("hir.functions", headers.functions.len());
        observe::count("hir.import_leaves", headers.imports.len());
        if observe::enabled() {
            let bytes = headers
                .imports
                .iter()
                .flat_map(|import| import.path.segments())
                .map(str::len)
                .sum();
            observe::count("hir.import_bytes", bytes);
        }
        let items_digest = {
            let _digest = observe::span("hir.fingerprint");
            lowered.module.items_fingerprint()
        };
        drop(_stage);
        let lowered = CachedLowering {
            attributes: attributes::classify(&lowered.module, cancel)?,
            items_digest,
            lowered,
        };
        cancel.check()?;
        // Larger documents still lower every logical module. Only the first
        // modules fit the per-document budget.
        if self.lowered.len() < LOWERINGS_PER_DOCUMENT {
            self.lowered
                .insert(file, (location.clone(), lowered.clone()));
        }
        Ok(lowered)
    }
}

#[cfg(test)]
mod tests;
