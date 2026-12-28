mod preparation;
mod schedule;

use self::preparation::{ModuleClaim, Preparation};
use super::{
    ModuleDemand, SemanticReuse, SignatureReuse, SourceReuse,
    declarations::{DeclaredModules, ModuleEntry, finish_declarations},
    edits::Rows,
    full::{AnalysisPolicy, analyze_parsed},
    persistence::BodySession,
    semantic_cache::{SemanticCache, WorkspaceCache, workspace_key},
    signatures::{SignatureFacts, SignedModule, prepare_signatures},
    source_cache::CachedLowering,
    source_preparation::PreparedSource,
    supplier::SupplierModule,
};
#[cfg(test)]
use crate::tests::cancellation::{Checkpoint, checkpoint};
use crate::{
    AnalysisResult, AnalyzedModule,
    aggregates::AggregateCatalog,
    analysis::{eligibility::BodyEligibility, error::AnalysisError, inputs::AnalysisInputs},
    declarations::{Declaration, DeclarationId, Declarations},
    program::{CheckedProgram, RootCheck, update::UpdatePlan},
    resolver::resolved::project_name,
    semantic::body::ModuleFacts,
    typeck::{ModuleSignatures, associated_consts},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, PackageId, definition::DefinitionId},
    observe,
};
use kagari_hir::{
    collections::{HashMap, HashSet},
    hir::{
        expr::{ExprKind, ExprPath},
        ids::{BodyOwner, FunctionId, StaticId},
        item::{Item, ModuleItems},
    },
    imports::{ModuleGraph, scope::DeclarationNames},
    lower::LoweredModule,
};
use kagari_source::{
    diagnostic::Diagnostic,
    identity::{FileId, FileSpan, Revision},
    source::SourceFile,
    source_database::SourceSnapshot,
};
use kagari_syntax::ast::module::ModuleSyntax;
use kagari_types::names::NameNamespace;
use std::{
    collections::BTreeMap,
    num::NonZeroUsize,
    ptr,
    sync::{Arc, OnceLock},
};

/// An owned, immutable semantic snapshot. Queries use its exact source and HIR arenas.
/// Lazy results are computed without holding a publication lock and are only retained
/// after completing successfully under the caller's cancellation token.
#[derive(Debug, Clone)]
pub struct ProjectView(pub(super) Arc<ProjectData>);

#[derive(Debug)]
pub(super) struct ProjectData {
    pub(super) inputs: Arc<AnalysisInputs>,
    pub(super) sources: SourceSnapshot,
    pub(super) graph: ModuleGraph,
    pub(super) modules: Rows<ModuleEntry>,
    pub(super) has_declaration_errors: bool,
    pub(super) inline_modules: Arc<HashMap<FileId, Vec<FileId>>>,
    pub(super) signatures: OnceLock<SignatureFacts>,
    pub(super) suppliers: HashSet<PackageId>,
    preparation: Arc<Preparation>,
    pub(super) root_check: RootCheck,
    cache: SemanticCache,
    pub(super) session: Option<BodySession>,
}

impl ProjectData {
    pub(super) fn new(
        inputs: Arc<AnalysisInputs>,
        sources: SourceSnapshot,
        graph: ModuleGraph,
        modules: DeclaredModules,
        cache: SemanticCache,
        session: Option<BodySession>,
    ) -> Self {
        Self {
            inputs,
            sources,
            graph,
            modules: modules.entries.into(),
            has_declaration_errors: modules.has_errors,
            inline_modules: Arc::new(modules.inline_modules),
            signatures: OnceLock::new(),
            suppliers: HashSet::default(),
            preparation: Arc::default(),
            root_check: RootCheck::default(),
            cache,
            session,
        }
    }

    pub(super) fn signature_facts(
        &self,
        cancel: &CancellationToken,
    ) -> Result<&SignatureFacts, AnalysisError> {
        self.prepare_signatures(None, None, cancel)
    }

    fn prepare_signatures(
        &self,
        baseline: Option<&CheckedProgram>,
        suppliers: Option<&BTreeMap<FileId, &SupplierModule>>,
        cancel: &CancellationToken,
    ) -> Result<&SignatureFacts, AnalysisError> {
        cancel.check()?;
        if let Some(facts) = self.signatures.get() {
            return Ok(facts);
        }
        let _claim = self.preparation.signatures(cancel)?;
        if let Some(facts) = self.signatures.get() {
            return Ok(facts);
        }
        let key_for = |installed| {
            workspace_key(
                &self.modules,
                &self.graph,
                self.sources.packages(),
                &self.inputs,
                installed,
                cancel,
            )
        };
        let current = key_for(None)?;
        let baseline = match baseline {
            Some(old) if current.is_some() && old.signature_workspace().is_some() => {
                let key = old.signature_workspace();
                (current == key || key_for(Some(old))? == key).then_some(old)
            }
            _ => None,
        };
        let cache = current.map(|key| WorkspaceCache {
            cache: self.cache.clone(),
            session: self.session.clone(),
            key,
            revised: Default::default(),
        });
        let (facts, pending) = prepare_signatures(
            &self.graph,
            &self.modules,
            cache,
            baseline,
            suppliers,
            cancel,
        )?;
        #[cfg(test)]
        checkpoint(Checkpoint::PublishSignatures);
        cancel.check()?;
        if let Some(pending) = pending
            && let Some(cache) = &facts.cache
        {
            cache.publish_signatures(pending, cancel)?;
        }
        cancel.check()?;
        Ok(self.signatures.get_or_init(|| facts))
    }

    pub(super) fn supplied(&self, id: FileId) -> Option<&ModuleFacts> {
        let module = self.modules.get(&id)?;
        self.suppliers
            .contains(module.source().module_identity().package())
            .then(|| &module.checked.get().expect("supplied module").facts.typed)
    }

    fn claim_modules(
        &self,
        demand: ModuleDemand,
        files: impl IntoIterator<Item = FileId>,
        cancel: &CancellationToken,
    ) -> Result<Option<ModuleClaim<'_>>, AnalysisError> {
        cancel.check()?;
        let mut pending = Vec::new();
        for id in files {
            cancel.check()?;
            if let Some(module) = self.modules.get(&id)
                && demand.pending(module)
            {
                pending.push(module);
            }
        }
        if pending.is_empty() {
            return Ok(None);
        }
        Ok(self.preparation.modules(pending, demand, cancel)?)
    }

    fn analyze_modules(
        &self,
        files: impl IntoIterator<Item = FileId>,
        jobs: NonZeroUsize,
        update: Option<&UpdatePlan<'_>>,
        cancel: &CancellationToken,
    ) -> Result<(), AnalysisError> {
        let Some(claim) = self.claim_modules(ModuleDemand::Analysis, files, cancel)? else {
            return Ok(());
        };
        let completed =
            self.check_selected(&claim.selected, jobs, update, true, cancel, |_, result| {
                result
            })?;
        #[cfg(test)]
        checkpoint(Checkpoint::Publish);
        cancel.check()?;
        for (id, result) in completed {
            assert!(self.modules[&id].checked.set(result).is_ok());
        }
        Ok(())
    }

    fn check_selected<T: Send>(
        &self,
        selected: &HashSet<FileId>,
        jobs: NonZeroUsize,
        update: Option<&UpdatePlan<'_>>,
        retain_bodies: bool,
        cancel: &CancellationToken,
        consume: impl Fn(FileId, AnalysisResult<AnalyzedModule>) -> T + Sync,
    ) -> Result<Vec<(FileId, T)>, AnalysisError> {
        let signatures = self.signature_facts(cancel)?;
        let mut environments = signatures.body_environments(
            selected,
            self.inputs.const_limits(),
            |id| self.supplied(id),
            cancel,
        )?;
        // Keep the bounded memo for edited documents even when the root
        // request arrives first. A cold sweep would evict this working set.
        if !retain_bodies && self.session.is_none() {
            for (id, env) in &mut environments {
                cancel.check()?;
                if !self.modules.edited(id) {
                    env.body_reuse = None;
                }
            }
        }
        let check = |id: FileId, environment| {
            let _stage = observe::span("sema.file");
            cancel.check()?;
            #[cfg(test)]
            checkpoint(Checkpoint::ModuleStart);
            let result = analyze_parsed(
                &signatures.files[&id],
                &self.modules[&id].parsed,
                AnalysisPolicy {
                    prior: update.and_then(|plan| plan.prior(id)),
                    evidence: Some(&self.modules[&id].evidence),
                    const_limits: self.inputs.const_limits(),
                    max_semantic_diagnostics: self.inputs.max_semantic_diagnostics(),
                },
                environment,
                cancel,
            )?;
            Ok(consume(id, result))
        };
        observe::peak("sema.prepared", environments.len());
        let _stage = observe::span("sema.dispatch");
        debug_assert_eq!(environments.len(), selected.len());
        let completed = schedule::run(jobs, environments, check, cancel)?;
        observe::peak("sema.staged", completed.len());
        cancel.check()?;
        Ok(completed)
    }
}

impl ModuleEntry {
    pub(super) fn prepared_source(&self) -> PreparedSource {
        PreparedSource {
            parsed: self.parsed.clone(),
            authored: self.header.declarations.authored(),
            lowering: CachedLowering {
                attributes: self.header.attributes.clone(),
                lowered: self.header.lowered.clone(),
                items_digest: self.items_digest,
            },
        }
    }
}

impl ProjectView {
    pub(super) fn new(
        inputs: Arc<AnalysisInputs>,
        sources: SourceSnapshot,
        graph: ModuleGraph,
        modules: DeclaredModules,
        cache: SemanticCache,
        session: Option<BodySession>,
    ) -> Self {
        Self(Arc::new(ProjectData::new(
            inputs, sources, graph, modules, cache, session,
        )))
    }

    /// Whether all logical modules of this package were bound to an exact checked supplier.
    pub fn supplier_reused(&self, owner: &PackageId) -> bool {
        self.0.suppliers.contains(owner)
    }

    pub(super) fn bind_suppliers(
        &mut self,
        suppliers: &BTreeMap<FileId, &SupplierModule>,
        cancel: &CancellationToken,
    ) -> Result<(), AnalysisError> {
        if suppliers.is_empty() {
            return Ok(());
        }
        // This view has not escaped. A failed bind drops the entire candidate.
        let data = Arc::get_mut(&mut self.0).expect("unpublished supplier snapshot");
        let signatures = data.prepare_signatures(None, Some(suppliers), cancel)?;
        let mut rejected = HashSet::default();
        for id in suppliers.keys() {
            cancel.check()?;
            let signed = &signatures.files[id];
            if !signed.diagnostics().is_empty() {
                rejected.insert(signed.source().module_identity().package());
            }
        }
        let mut owners = HashSet::default();
        for (&id, supplier) in suppliers {
            cancel.check()?;
            let owner = signatures.files[&id].source().module_identity().package();
            if !rejected.contains(owner) {
                let result = supplier.bind(id, signatures, cancel)?;
                assert!(data.modules[&id].checked.set(result).is_ok());
                owners.insert(owner.clone());
                observe::count("sema.supplier_modules", 1);
            }
        }
        cancel.check()?;
        data.suppliers = owners;
        Ok(())
    }

    /// Only a moved anonymous implementation needs different declaration IDs.
    /// Keep exact source arenas, and create one coherent catalog before any
    /// signature, method-selection or body facts are projected into the edit.
    pub(crate) fn with_implementation_orders(
        &self,
        orders: &HashMap<FileId, Vec<u32>>,
        cancel: &CancellationToken,
    ) -> Result<Self, AnalysisError> {
        if orders.is_empty() {
            return Ok(self.clone());
        }
        let modules = self.0.modules.values().map(|file| {
            let header = &file.header;
            (
                header.lowered.as_ref(),
                header.attributes.as_ref().map(|attrs| &attrs.derives),
            )
        });
        let graph = ModuleGraph::build_with_limits(
            modules,
            self.0.sources.packages(),
            cancel,
            None,
            Some(orders),
            Some(&self.0.graph.catalog),
        )?;
        let mut prepared = BTreeMap::new();
        for (&id, module) in self.0.modules.iter() {
            cancel.check()?;
            prepared.insert(id, module.prepared_source());
        }
        let (graph, entries) = finish_declarations(prepared, graph, cancel)?;
        Ok(Self::new(
            self.0.inputs.clone(),
            self.0.sources.clone(),
            graph,
            entries,
            self.0.cache.clone(),
            self.0.session.clone(),
        ))
    }

    /// Settings captured before any lazy query runs.
    pub fn inputs(&self) -> &Arc<AnalysisInputs> {
        &self.0.inputs
    }

    pub(crate) fn claim_root(
        &self,
        cancel: &CancellationToken,
    ) -> Result<impl Drop + '_, AnalysisError> {
        Ok(self.0.preparation.root(cancel)?)
    }

    pub(crate) fn root_check(&self) -> &RootCheck {
        &self.0.root_check
    }

    /// Stream typed results to the verdict or closed-document consumer.
    /// After analysis completes, remember an empty display list only.
    /// Root admission and typed queries still need their own evidence.
    pub(crate) fn check_unopened<T: Send>(
        &self,
        demand: ModuleDemand,
        files: impl Iterator<Item = FileId>,
        jobs: NonZeroUsize,
        cancel: &CancellationToken,
        consume: impl Fn(FileId, AnalysisResult<AnalyzedModule>) -> T + Sync,
    ) -> Result<HashMap<FileId, T>, AnalysisError> {
        let Some(claim) = self.0.claim_modules(demand, files, cancel)? else {
            return Ok(HashMap::default());
        };
        let results =
            self.0
                .check_selected(&claim.selected, jobs, None, false, cancel, |id, result| {
                    (result.diagnostics.is_empty(), consume(id, result))
                })?;
        Ok(results
            .into_iter()
            .map(|(id, (empty, value))| {
                if empty {
                    let _ = self.0.modules[&id].evidence.no_diagnostics.set(());
                }
                (id, value)
            })
            .collect())
    }

    /// Retain one generation of immutable source products, grouped by physical file.
    pub fn source_reuse(&self) -> SourceReuse {
        self.capture_sources(&CancellationToken::default())
            .expect("uncancelled capture")
    }

    /// Capture a physical source generation under the caller's cancellation token.
    pub fn capture_sources(
        &self,
        cancel: &CancellationToken,
    ) -> Result<SourceReuse, AnalysisError> {
        let mut documents = HashMap::<_, Vec<_>>::default();
        for module in self.0.modules.prepared_sources() {
            cancel.check()?;
            documents
                .entry(module.parsed.physical().source().id())
                .or_default()
                .push(module);
        }
        Ok(SourceReuse {
            inputs: self.inputs().clone(),
            sources: self.0.sources.clone(),
            documents: Arc::new(documents),
            catalog: Arc::downgrade(&self.0.graph.catalog),
        })
    }

    /// Shares only bounded, source-independent query products with later analyses.
    pub fn semantic_reuse(&self) -> SemanticReuse {
        SemanticReuse(self.0.cache.clone())
    }

    /// Supplied documents and package bindings, excluding derived inline modules.
    pub fn physical_sources(&self) -> &SourceSnapshot {
        &self.0.sources
    }

    /// Revision of the supplied source snapshot.
    pub fn revision(&self) -> Revision {
        self.0.sources.revision()
    }

    /// The resolved source import graph for this snapshot.
    pub fn module_graph(&self) -> &ModuleGraph {
        &self.0.graph
    }

    /// Checked aggregate and implementation contracts for this exact project.
    /// This prepares signatures without evaluating constants or checking bodies.
    pub fn aggregates(
        &self,
        cancel: &CancellationToken,
    ) -> Result<&AggregateCatalog, AnalysisError> {
        Ok(&self.0.signature_facts(cancel)?.aggregates)
    }

    /// Whether the module was obtained from this snapshot or one of its clones.
    /// Other snapshots may reuse identical file IDs and even a complete lowering
    /// while resolving that module's imports against different declarations.
    pub fn owns_module(&self, module: ModuleView<'_>) -> bool {
        ptr::eq(self.0.as_ref(), module.project)
    }

    /// Selects an exact logical module by its physical or synthetic file ID.
    pub fn module(&self, file: FileId) -> Option<ModuleView<'_>> {
        self.0.modules.get(&file).map(|entry| ModuleView {
            project: &self.0,
            entry,
        })
    }

    /// Selects a logical module by its resolved identity.
    pub fn module_by_identity(&self, identity: &ModuleIdentity) -> Option<ModuleView<'_>> {
        self.module(self.module_graph().node(identity)?.file)
    }

    /// Enumerates the supplied and derived logical modules in file order.
    pub fn modules(&self) -> impl Iterator<Item = ModuleView<'_>> {
        self.0.modules.values().map(|entry| ModuleView {
            project: &self.0,
            entry,
        })
    }

    /// Borrows every inline module originating in this file, including nested
    /// modules and supplied source extents without a physical parent.
    pub fn inline_modules(&self, origin: FileId) -> impl Iterator<Item = ModuleView<'_>> {
        self.0
            .inline_modules
            .get(&origin)
            .into_iter()
            .flatten()
            .map(|&child| self.module(child).expect("indexed inline module"))
    }

    /// Visits the physical module when present, then its inline modules.
    /// Synthetic IDs are not physical origins. Poll cancellation between modules.
    pub fn modules_for_file(&self, file: FileId) -> impl Iterator<Item = ModuleView<'_>> {
        let root = self
            .module(file)
            .filter(|module| module.source().origin_id() == file);
        root.into_iter().chain(self.inline_modules(file))
    }

    /// Selects logical modules of the requested physical documents in file ID order.
    /// Repeated IDs, synthetic IDs and unknown documents add no further modules.
    pub fn modules_for_files(
        &self,
        files: impl IntoIterator<Item = FileId>,
        cancel: &CancellationToken,
    ) -> Result<Vec<ModuleView<'_>>, AnalysisError> {
        let mut seen = HashSet::default();
        let mut selected = Vec::new();
        for file in files {
            cancel.check()?;
            if !seen.insert(file) {
                continue;
            }
            for module in self.modules_for_file(file) {
                cancel.check()?;
                selected.push(module);
            }
        }
        observe::count("sema.requested_files", seen.len());
        observe::count("sema.selected_modules", selected.len());
        selected.sort_unstable_by_key(|module| module.source().id());
        cancel.check()?;
        Ok(selected)
    }

    /// Enumerates resolved graph modules belonging to this package, including inline modules.
    pub fn package_modules(&self, package: &PackageId) -> impl Iterator<Item = ModuleView<'_>> {
        self.module_graph()
            .modules()
            .filter(move |(identity, _)| identity.package() == package)
            .filter_map(|(_, node)| self.module(node.file))
    }

    /// Finds an authored or derived source, including the origin of a copied view.
    pub fn source(&self, id: FileId) -> Option<&SourceFile> {
        self.module(id).map(|module| module.source()).or_else(|| {
            self.modules().find_map(|module| {
                module
                    .source()
                    .copied_sources()
                    .find(|source| source.id() == id)
            })
        })
    }

    /// Finds a named declaration or binder without checking signatures or bodies.
    pub fn declaration(&self, id: &DeclarationId) -> Option<&Declaration> {
        let identity = match id {
            DeclarationId::Definition(id) | DeclarationId::GenericParameter { owner: id, .. } => {
                id.module()
            }
            DeclarationId::Binding(_) => return None,
        };
        self.module(self.module_graph().node(identity)?.file)?
            .declarations()
            .get(id)
    }

    /// Checks all logical modules belonging to the physical file and returns projected
    /// diagnostics. The semantic budget is applied per logical module, not per body.
    pub fn diagnostics(
        &self,
        file: FileId,
        cancel: &CancellationToken,
    ) -> Result<Vec<Diagnostic>, AnalysisError> {
        Ok(self
            .diagnostics_for([file], cancel)?
            .0
            .remove(&file)
            .unwrap_or_default())
    }

    /// Collects diagnostics for several physical files while preparing shared
    /// constant prerequisites once. The returned batch owns no semantic facts.
    pub fn diagnostics_for(
        &self,
        files: impl IntoIterator<Item = FileId>,
        cancel: &CancellationToken,
    ) -> Result<DiagnosticView, AnalysisError> {
        let modules = self.modules_for_files(files, cancel)?;
        Ok(DiagnosticView(self.0.collect_diagnostics(
            modules.iter().map(|module| module.entry),
            BTreeMap::new(),
            cancel,
        )?))
    }

    /// Collect editor diagnostics for closed documents without retaining typed bodies.
    /// A prior empty result is sufficient only for this query. Nonempty results
    /// always use the current view so related locations follow other files.
    pub fn closed_diagnostics_for(
        &self,
        files: impl IntoIterator<Item = FileId>,
        cancel: &CancellationToken,
    ) -> Result<DiagnosticView, AnalysisError> {
        let modules = self.modules_for_files(files, cancel)?;
        let pending = modules.iter().map(|module| module.source().id());
        let mut staged = self.check_unopened(
            ModuleDemand::ClosedDiagnostics,
            pending,
            NonZeroUsize::MIN,
            cancel,
            |_, result| result.diagnostics.into_vec(),
        )?;
        let mut diagnostics = BTreeMap::new();
        for module in modules {
            cancel.check()?;
            let file = module.source();
            let records = diagnostics.entry(file.origin_id()).or_insert_with(Vec::new);
            if let Some(items) = staged.remove(&file.id()) {
                records.extend(items);
            } else if let Some(checked) = module.checked_analysis() {
                records.extend_from_slice(checked.diagnostics());
            } else {
                assert!(module.entry.evidence.no_diagnostics.get().is_some());
            }
        }
        cancel.check()?;
        Ok(DiagnosticView(diagnostics))
    }

    /// Reports reuse from the published signature stage, without starting it.
    pub fn signature_reuse(&self) -> Option<SignatureReuse> {
        self.0.signatures.get().map(|facts| facts.reuse)
    }

    pub(crate) fn signature_facts(
        &self,
        cancel: &CancellationToken,
    ) -> Result<&SignatureFacts, AnalysisError> {
        self.0.signature_facts(cancel)
    }

    pub(crate) fn update_signatures(
        &self,
        baseline: &CheckedProgram,
        cancel: &CancellationToken,
    ) -> Result<&SignatureFacts, AnalysisError> {
        self.0.prepare_signatures(Some(baseline), None, cancel)
    }

    /// Checks these exact logical modules as a batch, preparing shared prerequisites once.
    /// Unknown file IDs are ignored; use `module` to test membership.
    pub fn analyze_modules(
        &self,
        files: impl IntoIterator<Item = FileId>,
        cancel: &CancellationToken,
    ) -> Result<(), AnalysisError> {
        self.0
            .analyze_modules(files, NonZeroUsize::MIN, None, cancel)
    }

    pub(crate) fn analyze_program(
        &self,
        order: &[ModuleIdentity],
        jobs: NonZeroUsize,
        update: Option<&UpdatePlan<'_>>,
        cancel: &CancellationToken,
    ) -> Result<(), AnalysisError> {
        let graph = self.module_graph();
        let files = order
            .iter()
            .map(|id| graph.node(id).expect("ordered graph node").file);
        self.0.analyze_modules(files, jobs, update, cancel)
    }
}

/// Diagnostics grouped by physical file. No semantic or executable evidence is exposed.
#[derive(Debug)]
pub struct DiagnosticView(pub(super) BTreeMap<FileId, Vec<Diagnostic>>);

impl DiagnosticView {
    /// Takes the diagnostics batch, keyed by physical origin.
    pub fn into_diagnostics(self) -> BTreeMap<FileId, Vec<Diagnostic>> {
        self.0
    }
}

impl ProjectData {
    pub(super) fn collect_diagnostics<'a>(
        &self,
        selected: impl Iterator<Item = &'a ModuleEntry> + Clone,
        mut diagnostics: BTreeMap<FileId, Vec<Diagnostic>>,
        cancel: &CancellationToken,
    ) -> Result<BTreeMap<FileId, Vec<Diagnostic>>, AnalysisError> {
        self.analyze_modules(
            selected.clone().map(|module| module.source().id()),
            NonZeroUsize::MIN,
            None,
            cancel,
        )?;
        for module in selected {
            cancel.check()?;
            diagnostics
                .entry(module.source().origin_id())
                .or_default()
                .extend_from_slice(
                    module
                        .checked
                        .get()
                        .expect("completed module")
                        .diagnostics(),
                );
        }
        cancel.check()?;
        Ok(diagnostics)
    }
}

/// Borrow of one logical module. Source, syntax and declaration reads never check signatures.
#[derive(Debug, Clone, Copy)]
pub struct ModuleView<'a> {
    pub(super) project: &'a ProjectData,
    pub(super) entry: &'a ModuleEntry,
}

impl<'a> ModuleView<'a> {
    /// Identity of this logical module, not necessarily its physical origin.
    pub fn identity(&self) -> &'a ModuleIdentity {
        self.source().module_identity()
    }

    /// Exact source view owned by this snapshot.
    pub fn source(&self) -> &'a SourceFile {
        self.entry.source()
    }

    /// Authored syntax with trivia retained at this module's exact parse location.
    pub fn syntax(&self) -> ModuleSyntax {
        self.entry.parsed.syntax()
    }

    /// Structural declaration inventory; no checked semantic facts.
    pub fn items(&self) -> &'a ModuleItems {
        &self.lowered().module.headers
    }

    /// The exact lowering, including the body arenas referred to by this view.
    pub fn lowered(&self) -> &'a LoweredModule {
        &self.entry.header.lowered
    }

    /// Named declaration sites available before signature preparation.
    pub fn declarations(&self) -> &'a Declarations {
        &self.entry.header.declarations
    }

    /// Module-level names and import resolution, without lexical bindings.
    pub fn names(&self) -> &'a DeclarationNames {
        self.entry.header.names.facts()
    }

    /// Checked aggregate contracts visible in this module's current projection.
    pub fn aggregates(
        &self,
        cancel: &CancellationToken,
    ) -> Result<AggregateCatalog, AnalysisError> {
        let catalog = &self.project.signature_facts(cancel)?.aggregates;
        Ok(catalog.for_module(self.identity(), cancel)?)
    }

    /// Whether giving a reachable inherent constant `name` could preempt a
    /// checked trait read in this module, including by making it inaccessible.
    pub fn inherent_const_shadows_trait_read(
        &self,
        member: &DefinitionId,
        name: &str,
        cancel: &CancellationToken,
    ) -> Result<bool, AnalysisError> {
        // A posting may be just a declaration, or even another inline
        // module. Demand body facts only for a potential lookup.
        let nodes = &self.lowered().module.nodes;
        let reads = nodes.expressions().filter_map(|(id, expr)| {
            if let Err(cancelled) = cancel.check() {
                return Some(Err(cancelled));
            }
            let ExprKind::Name { path } = expr.kind else {
                return None;
            };
            if matches!(path, ExprPath::Qualified { .. }) {
                return None;
            }
            let (_, terminal) = path.names(nodes).owner_and_member()?;
            if terminal != name {
                return None;
            }
            // Multi-segment value paths bypass lexical bindings. A resolved
            // value preempts inherent lookup, just as in the body resolver.
            if let ExprPath::Plain(path) = path
                && self.checked_analysis().is_none()
            {
                let names = self.names();
                let lookup =
                    names
                        .catalog
                        .lookup_path(&names.items, path, NameNamespace::Value, cancel);
                let hit = match lookup {
                    Ok(result) => result.hit(),
                    Err(cancelled) => return Some(Err(cancelled)),
                };
                if let Some(hit) = hit
                    && project_name(&names.catalog, &hit.target, names.items.source_unit())
                        .is_some()
                {
                    return None;
                }
            }
            Some(Ok(id))
        });
        let mut reads = reads.peekable();
        if reads.peek().copied().transpose()?.is_none() {
            return Ok(false);
        }
        let aggregates = self.aggregates(cancel)?;
        let catalog = aggregates.scope(cancel)?;
        let Some(item) = catalog.inherent_const_by_id(member) else {
            return Ok(false);
        };
        let facts = self.analyze(cancel)?.facts();
        Ok(associated_consts::may_shadow(
            &catalog, item, facts, reads, cancel,
        )?)
    }

    /// Parse and declaration diagnostics belonging to this logical module.
    pub fn declaration_diagnostics(&self) -> &'a [Diagnostic] {
        &self.entry.diagnostics
    }

    pub(crate) fn signed(
        &self,
        cancel: &CancellationToken,
    ) -> Result<&'a SignedModule, AnalysisError> {
        Ok(&self.project.signature_facts(cancel)?.files[&self.source().id()])
    }

    /// Checks the shared signature environment without evaluating constants or checking bodies.
    pub fn signatures(
        &self,
        cancel: &CancellationToken,
    ) -> Result<&'a ModuleSignatures, AnalysisError> {
        Ok(self.signed(cancel)?.signatures.facts())
    }

    /// Signature-expanded declaration identities, including resolved implementation members.
    pub fn signature_declarations(
        &self,
        cancel: &CancellationToken,
    ) -> Result<&'a Declarations, AnalysisError> {
        Ok(self.signed(cancel)?.declarations())
    }

    /// Finds the written block or the requested protocol name for a local implementation.
    pub fn implementation_location(&self, id: &DefinitionId) -> Option<FileSpan> {
        let lowered = self.lowered();
        let declarations = self.declarations();
        let site = match declarations.impl_target(id) {
            Some(item) => lowered.module.item_site(Item::Impl(item)).full,
            None => declarations.derived_impl(id)?.site,
        };
        lowered.source.span(site)
    }

    /// Parse, declaration and signature diagnostics, without body checks.
    pub fn signature_diagnostics(
        &self,
        cancel: &CancellationToken,
    ) -> Result<&'a [Diagnostic], AnalysisError> {
        Ok(self.signed(cancel)?.diagnostics())
    }

    /// Checks the whole logical module and borrows its recoverable facts.
    /// To obtain compilation evidence use [`ProjectView::check_program`] instead.
    pub fn analyze(
        &self,
        cancel: &CancellationToken,
    ) -> Result<&'a AnalysisResult<AnalyzedModule>, AnalysisError> {
        self.project
            .analyze_modules([self.source().id()], NonZeroUsize::MIN, None, cancel)?;
        Ok(self.entry.checked.get().expect("completed module"))
    }

    /// Borrows the completed module analysis if this exact view has published it.
    pub fn checked_analysis(&self) -> Option<&'a AnalysisResult<AnalyzedModule>> {
        self.entry.checked.get()
    }

    pub(crate) fn semantic_diagnostics<'b>(
        &self,
        result: &'b AnalysisResult<AnalyzedModule>,
    ) -> &'b [Diagnostic] {
        let diagnostics = result.diagnostics();
        &diagnostics[..diagnostics.len() - self.entry.parsed.diagnostics().len()]
    }

    /// Reports whether shared inputs support linting declaration names; no body checks.
    pub fn declarations_eligible(&self, cancel: &CancellationToken) -> Result<bool, AnalysisError> {
        Ok(self.project.signature_facts(cancel)?.shared_valid)
    }

    /// Reports independent completion evidence for a function in this lowering.
    pub fn body_eligibility(
        &self,
        id: FunctionId,
        cancel: &CancellationToken,
    ) -> Result<BodyEligibility, AnalysisError> {
        self.eligibility(BodyOwner::Function(id), cancel)
    }

    /// Reports independent completion evidence for a runtime initializer in this lowering.
    pub fn static_initializer_eligibility(
        &self,
        id: StaticId,
        cancel: &CancellationToken,
    ) -> Result<BodyEligibility, AnalysisError> {
        self.eligibility(BodyOwner::Static(id), cancel)
    }

    fn eligibility(
        &self,
        owner: BodyOwner,
        cancel: &CancellationToken,
    ) -> Result<BodyEligibility, AnalysisError> {
        let complete = self.declarations_eligible(cancel)?
            && self.analyze(cancel)?.facts().typed.body_is_valid(owner);
        Ok(if complete {
            BodyEligibility::Complete
        } else {
            BodyEligibility::Unavailable
        })
    }
}

#[cfg(test)]
impl ProjectView {
    pub(crate) fn replace_test_analysis(
        &mut self,
        id: FileId,
        result: AnalysisResult<AnalyzedModule>,
    ) {
        let data = Arc::get_mut(&mut self.0).expect("uniquely owned test project");
        data.modules.get_mut(&id).expect("test module").checked = OnceLock::from(result);
    }

    pub(super) fn test_signature_facts_mut(
        &mut self,
        cancel: &CancellationToken,
    ) -> &mut SignatureFacts {
        self.signature_facts(cancel).expect("test signatures");
        Arc::get_mut(&mut self.0)
            .expect("uniquely owned test project")
            .signatures
            .get_mut()
            .unwrap()
    }
}
