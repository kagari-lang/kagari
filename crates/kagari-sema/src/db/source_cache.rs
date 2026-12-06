//! Session-owned Tier 1 products. Project views retain their own Arcs.

use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_hir::{
    collections::HashMap,
    lower::{LoweredModule, lower_module_controlled},
};
use kagari_source::{identity::FileId, source::SourceFile};
use kagari_syntax::{
    ast::module::{ModuleLocation, ModuleSyntax},
    parser::{Parse, ParseLimits, ParseOptions, parse},
};
use std::{
    collections::VecDeque,
    hash::{Hash, Hasher},
    sync::Arc,
};

pub(super) const DOCUMENT_CAPACITY: usize = 128;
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

/// FIFO by supplied view. Each parse retains at most a fixed number of logical
/// lowerings; larger documents still prepare every module, without caching the excess.
#[derive(Debug, Default, Clone)]
pub(super) struct SourceCache {
    documents: HashMap<DocumentKey, CachedDocument>,
    order: VecDeque<DocumentKey>,
}

impl SourceCache {
    pub(super) fn document(
        &mut self,
        source: &Arc<SourceFile>,
        limits: ParseLimits,
        cancel: &CancellationToken,
    ) -> Result<&mut CachedDocument, Cancelled> {
        cancel.check()?;
        let key = DocumentKey {
            source: source.clone(),
            limits,
        };
        if !self.documents.contains_key(&key) {
            let physical = Arc::new(parse(source, ParseOptions { limits }, cancel)?);
            cancel.check()?;
            self.order.push_back(key.clone());
            self.documents.insert(
                key.clone(),
                CachedDocument {
                    physical,
                    lowered: HashMap::default(),
                },
            );
            if self.order.len() > DOCUMENT_CAPACITY {
                let oldest = self.order.pop_front().expect("full source cache");
                self.documents.remove(&oldest);
            }
        }
        cancel.check()?;
        Ok(self.documents.get_mut(&key).expect("cached source"))
    }
}

#[derive(Debug, Clone)]
pub(super) struct CachedDocument {
    pub(super) physical: Arc<Parse>,
    lowered: HashMap<FileId, (ModuleLocation, Arc<LoweredModule>)>,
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
        cancel: &CancellationToken,
    ) -> Result<Arc<LoweredModule>, Cancelled> {
        let file = source.id();
        if let Some((cached_location, lowered)) = self.lowered.get(&file)
            && cached_location == location
        {
            cancel.check()?;
            return Ok(lowered.clone());
        }
        let lowered = Arc::new(lower_module_controlled(source, syntax, cancel));
        // Controlled lowering may return partial HIR on cancellation.
        cancel.check()?;
        if self.lowered.len() < LOWERINGS_PER_DOCUMENT {
            self.lowered
                .insert(file, (location.clone(), lowered.clone()));
        }
        Ok(lowered)
    }
}
