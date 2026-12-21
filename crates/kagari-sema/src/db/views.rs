mod schedule;
mod signature_preparation;

use self::{schedule::Schedule, signature_preparation::SignaturePreparation};
use super::{
    SemanticReuse, SignatureReuse, SourceReuse,
    declarations::{ModuleEntry, finish_declarations},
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
    program::{CheckedProgram, update::UpdatePlan},
    semantic::body::ModuleFacts,
    typeck::ModuleSignatures,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, PackageId, definition::DefinitionId},
    observe,
};
use kagari_hir::{
    collections::{HashMap, HashSet},
    hir::{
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
use std::{
    collections::BTreeMap,
    num::NonZeroUsize,
    sync::{Arc, OnceLock},
};

/// An owned, immutable semantic snapshot. Queries use its exact source and HIR arenas.
/// Lazy results are computed without holding a publication lock and are only retained
/// after completing successfully under the caller's cancellation token.
#[derive(Debug, Clone)]
pub struct ProjectView(Arc<ProjectData>);

#[derive(Debug)]
pub(super) struct ProjectData {
    pub(super) inputs: Arc<AnalysisInputs>,
    sources: SourceSnapshot,
    pub(super) graph: ModuleGraph,
    modules: BTreeMap<FileId, ModuleEntry>,
    signatures: OnceLock<SignatureFacts>,
    suppliers: HashSet<PackageId>,
    signature_preparation: Arc<SignaturePreparation>,
    cache: SemanticCache,
    session: Option<BodySession>,
}

impl ProjectData {
    pub(super) fn new(
        inputs: Arc<AnalysisInputs>,
        sources: SourceSnapshot,
        graph: ModuleGraph,
        modules: BTreeMap<FileId, ModuleEntry>,
        cache: SemanticCache,
        session: Option<BodySession>,
    ) -> Self {
        Self {
            inputs,
            sources,
            graph,
            modules,
            signatures: OnceLock::new(),
            suppliers: HashSet::default(),
            signature_preparation: Arc::default(),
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
        let Some(_claim) = self
            .signature_preparation
            .claim(|| self.signatures.get().is_some(), cancel)?
        else {
            return Ok(self
                .signatures
                .get()
                .expect("published while claiming signatures"));
        };
        let key_for = |installed| {
            workspace_key(
                &self.modules,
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

    fn analyze_modules(
        &self,
        files: impl IntoIterator<Item = FileId>,
        schedule: Option<Schedule<'_>>,
        update: Option<&UpdatePlan<'_>>,
        cancel: &CancellationToken,
    ) -> Result<(), AnalysisError> {
        cancel.check()?;
        let mut selected = HashSet::default();
        for id in files {
            cancel.check()?;
            if self
                .modules
                .get(&id)
                .is_some_and(|module| module.checked.get().is_none())
            {
                selected.insert(id);
            }
        }
        if selected.is_empty() {
            return Ok(());
        }
        let signatures = self.signature_facts(cancel)?;
        let mut environments = signatures.body_environments(
            &selected,
            self.inputs.const_limits(),
            |id| self.supplied(id),
            cancel,
        )?;
        let check = |id: FileId, environment| {
            let _stage = observe::span("sema.file");
            cancel.check()?;
            analyze_parsed(
                &signatures.files[&id],
                &self.modules[&id].parsed,
                AnalysisPolicy {
                    prior: update.and_then(|plan| plan.prior(id)),
                    const_limits: self.inputs.const_limits(),
                    max_semantic_diagnostics: self.inputs.max_semantic_diagnostics(),
                },
                environment,
                cancel,
            )
        };
        observe::peak("sema.prepared", environments.len());
        let _stage = observe::span("sema.dispatch");
        let completed = if let Some(schedule) = schedule.filter(|_| selected.len() > 1) {
            schedule.run(environments, check, cancel)?
        } else {
            let mut completed = Vec::with_capacity(selected.len());
            for id in selected {
                let environment = environments
                    .remove(&id)
                    .expect("requested module environment");
                completed.push((id, check(id, environment)?));
            }
            completed
        };
        observe::peak("sema.staged", completed.len());
        #[cfg(test)]
        checkpoint(Checkpoint::Publish);
        cancel.check()?;
        for (id, result) in completed {
            let _ = self.modules[&id].checked.set(result);
        }
        Ok(())
    }
}

impl ModuleEntry {
    fn prepared_source(&self) -> PreparedSource {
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
        modules: BTreeMap<FileId, ModuleEntry>,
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
        for (&id, module) in &self.0.modules {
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

    /// Retain one generation of immutable source products, grouped by physical file.
    pub fn source_reuse(&self) -> SourceReuse {
        let mut documents = HashMap::<_, Vec<_>>::default();
        for module in self.0.modules.values() {
            documents
                .entry(module.source().origin_id())
                .or_default()
                .push(module.prepared_source());
        }
        SourceReuse {
            inputs: self.inputs().clone(),
            sources: self.0.sources.clone(),
            documents: Arc::new(documents),
            catalog: Arc::downgrade(&self.0.graph.catalog),
        }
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
        self.0
            .collect_diagnostics(|origin| origin == file, BTreeMap::new(), cancel)
            .map(|mut batch| batch.remove(&file).unwrap_or_default())
    }

    /// Collects diagnostics for several physical files while preparing shared
    /// constant prerequisites once. The returned batch owns no semantic facts.
    pub fn diagnostics_for(
        &self,
        files: impl IntoIterator<Item = FileId>,
        cancel: &CancellationToken,
    ) -> Result<DiagnosticView, AnalysisError> {
        cancel.check()?;
        let files = files.into_iter().collect::<HashSet<_>>();
        Ok(DiagnosticView(self.0.collect_diagnostics(
            |origin| files.contains(&origin),
            BTreeMap::new(),
            cancel,
        )?))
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
        self.0.analyze_modules(files, None, None, cancel)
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
        let schedule = Schedule::new(graph, order, jobs);
        self.0.analyze_modules(files, schedule, update, cancel)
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
    pub(super) fn collect_diagnostics(
        &self,
        include: impl Fn(FileId) -> bool,
        mut diagnostics: BTreeMap<FileId, Vec<Diagnostic>>,
        cancel: &CancellationToken,
    ) -> Result<BTreeMap<FileId, Vec<Diagnostic>>, AnalysisError> {
        let selected = self
            .modules
            .iter()
            .filter(|(_, module)| include(module.source().origin_id()));
        self.analyze_modules(selected.clone().map(|(id, _)| *id), None, None, cancel)?;
        for (_, module) in selected {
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
            .analyze_modules([self.source().id()], None, None, cancel)?;
        Ok(self.entry.checked.get().expect("completed module"))
    }

    /// Borrows the completed module analysis if this exact view has published it.
    pub fn checked_analysis(&self) -> Option<&'a AnalysisResult<AnalyzedModule>> {
        self.entry.checked.get()
    }

    pub(crate) fn semantic_diagnostics(
        &self,
        result: &'a AnalysisResult<AnalyzedModule>,
    ) -> &'a [Diagnostic] {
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
