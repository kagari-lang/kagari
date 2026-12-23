//! Immutable semantic views over exact source snapshots, with demand-driven checking.

mod body;
pub(crate) mod declarations;
mod diagnostics;
pub(crate) mod edits;
mod error_boundaries;
mod full;
mod input_fingerprint;
pub mod persistence;
mod recency;
pub(crate) mod recovery;
pub(crate) mod semantic_cache;
pub(crate) mod signatures;
mod source_cache;
mod source_preparation;
pub mod supplier;
mod views;

pub use body::BodyView;
pub use views::{DiagnosticView, ModuleView, ProjectView};

#[cfg(test)]
use crate::tests::cancellation::{Checkpoint, checkpoint};
use crate::{
    analysis::{error::AnalysisError, inputs::AnalysisInputs},
    typeck::const_budget::ConstLimits,
};
use kagari_base::cancellation::CancellationToken;
#[cfg(test)]
use kagari_hir::imports::solver::SolverLimits;
use kagari_hir::{collections::HashMap, imports::catalog::NamespaceCatalog};
use kagari_source::{
    identity::FileId,
    source::SourceFile,
    source_database::{SourceDatabase, SourceDatabaseError, SourceSnapshot},
};
use kagari_syntax::parser::{Parse, ParseLimits};
use persistence::BodySession;
use semantic_cache::SemanticCache;
use source_cache::SourceCache;
use source_preparation::PreparedSource;
use std::{
    fmt,
    num::NonZeroUsize,
    sync::{Arc, OnceLock, Weak},
};

const DEFAULT_MAX_SEMANTIC_DIAGNOSTICS: usize = 1_000;

/// Counts exact-provenance document-cache activity since the session began.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SourceCacheStats {
    pub hits: usize,
    pub misses: usize,
    pub evictions: usize,
    /// Logical modules actually lowered, including uncached inline views.
    pub lowerings: usize,
}

/// Pure signature products successfully rebound to one project's current source.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SignatureReuse {
    pub type_surfaces: bool,
    /// Functions that reused a cached parameter or result type.
    pub callable_contracts: usize,
}

/// Least-recently-used cache budgets for source-independent semantic products.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SemanticCacheLimits {
    pub signatures: usize,
    pub constant_owners: usize,
    pub bodies: usize,
}

impl Default for SemanticCacheLimits {
    fn default() -> Self {
        Self {
            signatures: 16,
            constant_owners: 512,
            bodies: 4096,
        }
    }
}

/// A shared, bounded pool of detached signature, constant and body results.
/// Clones share eviction and publication. No source view or lowering is retained.
#[derive(Clone)]
pub struct SemanticReuse(SemanticCache);

impl fmt::Debug for SemanticReuse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The pool can contain facts from other candidates.
        f.debug_struct("SemanticReuse")
            .field("limits", &self.0.limits())
            .finish_non_exhaustive()
    }
}

/// Evidence needed to satisfy a module claim after another checker finishes.
#[derive(Clone, Copy)]
pub(crate) enum ModuleDemand {
    Analysis,
    ClosedDiagnostics,
}

/// Immutable parses, lowerings and declarations for an exact physical input allocation.
/// A new snapshot can share unchanged source files while rebuilding imports
/// and other facts that depend on the project.
#[derive(Debug, Clone)]
pub struct SourceReuse {
    inputs: Arc<AnalysisInputs>,
    sources: SourceSnapshot,
    documents: Arc<HashMap<FileId, Vec<PreparedSource>>>,
    // A detached source capture must not pin a discarded import graph.
    catalog: Weak<NamespaceCatalog>,
}

impl SourceReuse {
    /// Borrows one parse per physical document, including its inline modules.
    pub fn physical_parses(&self) -> impl Iterator<Item = &Parse> {
        self.documents
            .values()
            .map(|modules| modules[0].parsed.physical())
    }

    /// Borrow the retained parse by its physical file ID in this capture.
    pub fn physical_parse(&self, file: FileId) -> Option<&Parse> {
        Some(self.documents.get(&file)?[0].parsed.physical())
    }

    /// Analyze replacements, sharing exact unedited inputs only.
    pub fn snapshot(
        &self,
        db: &mut SemanticDb,
        sources: SourceSnapshot,
        cancel: &CancellationToken,
    ) -> Result<ProjectView, AnalysisError> {
        db.prepare_snapshot(sources, None, Some(self), cancel)
    }
}

/// Owns source identities, analysis settings and bounded reusable query products.
/// Source-bound semantic views are always built for the supplied snapshot.
#[derive(Debug, Clone)]
pub struct SemanticDb {
    source_root: String,
    #[cfg(test)]
    pub(crate) import_solver_limits: Option<SolverLimits>,
    const_limits: ConstLimits,
    parse_limits: ParseLimits,
    max_semantic_diagnostics: usize,
    inline_ids: HashMap<(FileId, String), FileId>,
    source_cache: SourceCache,
    semantic_cache: SemanticCache,
    environment_fingerprint: OnceLock<String>,
}

impl Default for SemanticDb {
    fn default() -> Self {
        Self::new(SourceDatabase::default().root()).expect("captured source root")
    }
}

impl SemanticDb {
    /// Creates a session with an explicit absolute root without filesystem access.
    pub fn new(source_root: &str) -> Result<Self, SourceDatabaseError> {
        let sources = SourceDatabase::new(source_root)?;
        Ok(Self {
            source_root: sources.root().to_owned(),
            #[cfg(test)]
            import_solver_limits: None,
            parse_limits: Default::default(),
            const_limits: Default::default(),
            max_semantic_diagnostics: DEFAULT_MAX_SEMANTIC_DIAGNOSTICS,
            inline_ids: HashMap::default(),
            source_cache: SourceCache::default(),
            semantic_cache: SemanticCache::default(),
            environment_fingerprint: OnceLock::new(),
        })
    }

    /// Configure a single project acquisition. Transfer discovery syntax
    /// and skip inter-revision storage. Checked suppliers remain available.
    pub fn configure_batch(&mut self, jobs: NonZeroUsize, parses: Vec<Parse>) {
        self.set_semantic_cache_limits(SemanticCacheLimits {
            signatures: 0,
            constant_owners: 0,
            bodies: 0,
        });
        self.source_cache.batch = Some((
            jobs,
            parses
                .into_iter()
                .map(|parse| (parse.source().name().to_owned(), parse))
                .collect(),
        ));
    }

    /// Sets the per-module semantic diagnostic budget for future snapshots.
    pub fn set_max_semantic_diagnostics(&mut self, limit: usize) {
        if self.max_semantic_diagnostics != limit {
            self.environment_fingerprint.take();
            self.max_semantic_diagnostics = limit;
        }
    }

    /// Sets constant-evaluation limits for future snapshots.
    pub fn set_const_limits(&mut self, limits: ConstLimits) {
        if self.const_limits != limits {
            self.environment_fingerprint.take();
            self.const_limits = limits;
        }
    }

    /// Sets parser limits for future snapshots.
    pub fn set_parse_limits(&mut self, limits: ParseLimits) {
        if self.parse_limits != limits {
            self.environment_fingerprint.take();
            self.parse_limits = limits;
        }
    }

    /// Parse one physical document for a caller that also needs the syntax
    /// before project preparation. The session reuses it only for the same
    /// allocation and limits. Standalone reads obey the normal idle budget.
    pub fn parse_document(
        &mut self,
        source: &Arc<SourceFile>,
        limits: ParseLimits,
        cancel: &CancellationToken,
    ) -> Result<Parse, AnalysisError> {
        let (document, _) = self.source_cache.document(source, limits, cancel)?;
        let parsed = document.physical.parse.clone();
        self.source_cache.finish_prepare(0);
        Ok(parsed)
    }

    /// Returns cumulative parse and lowering cache activity for supplied documents.
    pub fn source_cache_stats(&self) -> SourceCacheStats {
        self.source_cache.stats
    }

    /// Sets the cache budgets for future snapshots; zero disables a tier.
    /// Changing the budgets starts a new semantic cache. Existing views keep theirs.
    pub fn set_semantic_cache_limits(&mut self, limits: SemanticCacheLimits) {
        if self.semantic_cache.limits() != limits {
            self.semantic_cache = SemanticCache::new(limits);
        }
    }

    /// Use the supplied pool and its budgets for future snapshots. The current
    /// inputs still determine reuse and each hit binds to its new lowering.
    /// Existing snapshots keep their own pool.
    pub fn set_semantic_reuse(&mut self, reuse: &SemanticReuse) {
        self.semantic_cache = reuse.0.clone();
    }

    /// Prepares parsing, lowering, imports and declaration sites only.
    /// Signature, constant and body checking run only for queries that need them.
    /// Preparation failures, including cancellation, return no project view.
    pub fn snapshot(
        &mut self,
        sources: SourceSnapshot,
        cancel: &CancellationToken,
    ) -> Result<ProjectView, AnalysisError> {
        self.snapshot_with_session(sources, None, cancel)
    }

    /// As [Self::snapshot], with a caller-owned generation of checked body
    /// candidates for this view only. The session never becomes replay state.
    pub fn snapshot_with_session(
        &mut self,
        sources: SourceSnapshot,
        session: Option<&BodySession>,
        cancel: &CancellationToken,
    ) -> Result<ProjectView, AnalysisError> {
        self.prepare_snapshot(sources, session, None, cancel)
    }

    fn prepare_snapshot(
        &mut self,
        sources: SourceSnapshot,
        session: Option<&BodySession>,
        prior: Option<&SourceReuse>,
        cancel: &CancellationToken,
    ) -> Result<ProjectView, AnalysisError> {
        let (graph, modules) = self.prepare_declarations(&sources, None, prior, cancel)?;
        #[cfg(test)]
        checkpoint(Checkpoint::Publish);
        cancel.check()?;
        Ok(ProjectView::new(
            self.inputs(),
            sources,
            graph,
            modules,
            self.semantic_cache.clone(),
            session.cloned(),
        ))
    }
}

impl SemanticDb {
    /// Captures settings independently of any source snapshot or analysis result.
    pub fn inputs(&self) -> Arc<AnalysisInputs> {
        Arc::new(AnalysisInputs::new(
            self.source_root.clone(),
            self.const_limits,
            self.parse_limits,
            self.max_semantic_diagnostics,
        ))
    }
}
