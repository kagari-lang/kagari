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
    parser::{Parse, ParseLimits, ParseOptions, parse},
};
use std::{num::NonZeroUsize, sync::Arc};

pub(super) const MIN_DOCUMENT_CAPACITY: usize = 4096;
const SNAPSHOT_HEADROOM: usize = 256;
const LOWERINGS_PER_DOCUMENT: usize = 32;

/// Keep the latest prepared view of a physical ID. A different projection,
/// revision or parser configuration replaces that slot. Outstanding snapshots
/// own the products they still need. Full preparations evict after the pass.
#[derive(Debug, Default, Clone)]
pub(super) struct SourceCache {
    pub(super) batch: Option<(NonZeroUsize, HashMap<String, Parse>)>,
    documents: Recency<FileId, CachedDocument>,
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
        let key = source.id();
        // An ID selects a slot. Only the exact allocation proves identity,
        // including logical owner, inline extent and copied-source mappings.
        if self.documents.peek(&key).is_some_and(|old| {
            Arc::ptr_eq(&old.source, source) && old.physical.parse.options().limits == limits
        }) {
            observe::count("syntax.cache_hits", 1);
            self.stats.hits += 1;
        } else {
            self.stats.misses += 1;
            let document = CachedDocument::prepare(source, limits, None, cancel)?;
            cancel.check()?;
            self.documents.insert(key, document);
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
    source: Arc<SourceFile>,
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
    pub(super) fn prepare(
        source: &Arc<SourceFile>,
        limits: ParseLimits,
        previous: Option<Parse>,
        cancel: &CancellationToken,
    ) -> Result<Self, Cancelled> {
        cancel.check()?;
        let options = ParseOptions { limits };
        let parsed = match previous.and_then(|p| p.into_source(source, options)) {
            Some(parsed) => {
                observe::count("syntax.handoff", 1);
                parsed
            }
            None => {
                let _stage = observe::span("syntax.parse");
                parse(source, options, cancel)?
            }
        };
        Ok(Self {
            source: source.clone(),
            physical: Arc::new(PhysicalParse::new(parsed)),
            lowered: HashMap::default(),
        })
    }

    // Discovery derives inherited provenance, module identity and extent from the
    // exact supplied view and parse-local locator. The allocator supplies the logical
    // FileId separately, so match it as well before sharing the lowering.
    pub(super) fn lower(
        &mut self,
        source: Arc<SourceFile>,
        syntax: &ModuleSyntax,
        location: &ModuleLocation,
        test: bool,
        stats: &mut SourceCacheStats,
        cancel: &CancellationToken,
    ) -> Result<CachedLowering, Cancelled> {
        let file = source.id();
        if let Some((cached_location, lowered)) = self.lowered.get(&file)
            && cached_location == location
            && lowered.lowered.test == test
        {
            cancel.check()?;
            observe::count("hir.cache_hits", 1);
            return Ok(lowered.clone());
        }
        let lowered = CachedLowering::new(source, syntax, test, stats, cancel)?;
        // Larger documents still lower every logical module. Only the first
        // modules fit the per-document budget.
        if self.lowered.len() < LOWERINGS_PER_DOCUMENT {
            self.lowered
                .insert(file, (location.clone(), lowered.clone()));
        }
        Ok(lowered)
    }
}

impl CachedLowering {
    pub(super) fn new(
        source: Arc<SourceFile>,
        syntax: &ModuleSyntax,
        test: bool,
        stats: &mut SourceCacheStats,
        cancel: &CancellationToken,
    ) -> Result<Self, Cancelled> {
        stats.lowerings += 1;
        let _stage = observe::span("hir.lower");
        let lowered = Arc::new(lower_module_controlled(source, syntax, test, cancel));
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
        Ok(lowered)
    }
}

#[cfg(test)]
mod tests;
