//! A checked, snapshot-owned source dependency closure for compilation and linking.

use crate::{
    program::exports::ProgramExports, resolver::resolved::ResolvedName,
    semantic::signatures::TypedFunction, typeck::const_budget::ConstLimits,
};
use kagari_hir::{
    collections::{HashMap, HashSet, PersistentMap},
    hir::ids::BodyOwner,
};

pub mod exports;
mod root;
pub mod update;

use update::{SourceChanges, UpdatePlan};

use {
    kagari_base::{
        identity::{ModuleIdentity, definition::DefinitionId},
        observe,
    },
    kagari_source::{
        diagnostic::{Diagnostic, Severity},
        identity::{FileId, Revision},
    },
};

use {
    crate::{
        AnalysisResult, AnalyzedModule, CheckedAnalysis,
        analysis::error::AnalysisError,
        db::{ProjectView, semantic_cache::Fingerprint, signatures::SignatureFacts},
    },
    kagari_base::cancellation::{CancellationToken, Cancelled},
    kagari_hir::imports::{ModuleNode, ModuleOrderError, SourceDeclRef, SourceUnit},
    rpds::RedBlackTreeSetSync,
    std::{
        num::NonZeroUsize,
        ptr,
        sync::{Arc, OnceLock},
    },
};

/// Completion of a fixed root's semantic check, before client projection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RootVerdict {
    /// Logical root in the queried view.
    pub root: FileId,
    /// Revision of the entire source snapshot, including dependencies.
    pub revision: Revision,
    /// Error diagnostics in the closure, or blocking import diagnostics if
    /// the graph rejected participation before body checking.
    pub errors: usize,
}

/// Retain evidence for one root per immutable editor view. A body-only
/// successor can inherit the unaffected total without retaining the view.
#[derive(Debug, Default)]
pub(crate) struct RootCheck {
    completed: OnceLock<RootScope>,
    pending: Option<(RootScope, RedBlackTreeSetSync<FileId>)>,
}

#[derive(Debug, Clone)]
struct RootScope {
    root: FileId,
    members: Arc<HashSet<FileId>>,
    errors: usize,
    // Only logical modules with errors. A successor may release their old
    // lowering arenas before the next edit needs to replace their counts.
    errors_by_file: PersistentMap<FileId, usize>,
}

/// An error diagnostic paired with the source file revision that produced it.
#[derive(Debug, Clone)]
pub struct ProgramDiagnostic {
    /// Physical or synthetic file owning the diagnostic.
    pub file: FileId,
    /// Analyzed revision of that file.
    pub revision: Revision,
    /// Source diagnostic retained from analysis.
    pub diagnostic: Diagnostic,
}

/// Failure to form an error-free checked source dependency closure.
#[derive(Debug)]
pub enum ProgramCheckError {
    /// The root or a reachable graph node has no file analysis in the snapshot.
    MissingFile(FileId),
    /// The import graph cannot provide a valid reachable module closure.
    Graph(ModuleOrderError),
    /// Reachable file analyses contain error-severity diagnostics.
    Diagnostics(Vec<ProgramDiagnostic>),
    /// Semantic preparation failed before a checked closure could be built.
    Preparation(AnalysisError),
    /// Cooperative cancellation interrupted closure validation.
    Cancelled,
    /// Checked module facts do not belong to the graph source unit.
    InvalidSourceUnit(FileId),
    /// A prepared signature contains a recovery type despite having no error diagnostics.
    UnresolvedTypes(FileId),
    /// Checked public namespace records are ambiguous, incomplete or exceed their bound.
    Exports(String),
    /// The checked edit would replace an installed source contract.
    Update(String),
}

/// An error-free, immutable source dependency closure for compilation and linking.
///
/// ```text
/// CheckedProgram
///   root: FileId --by_file index--> modules: Vec<CheckedAnalysis>
///   dependencies: ModuleIdentity -> direct imported module identities
/// SourceDeclRef --file + complete SourceUnit check--> module -> TypedFunction
/// ```
///
/// Built by [`ProjectView::check_program`]. Module ordering is deterministic,
/// not a topological execution order; cycles and diamonds contain each member once.
/// Members cannot be replaced with facts from another snapshot after checking.
/// The next compiler stage consumes checked HIR; this value is not executable code.
#[derive(Debug, Clone)]
pub struct CheckedProgram {
    root: FileId,
    modules: Vec<CheckedAnalysis>,
    by_file: Arc<HashMap<FileId, usize>>,
    // Sorted member slots whose lexical facts reference the current catalog.
    catalog_bound: Vec<usize>,
    dependencies: Arc<HashMap<ModuleIdentity, Vec<ModuleIdentity>>>,
    exports: Arc<ProgramExports>,
    const_limits: ConstLimits,
    workspace: Option<Fingerprint>,
    // CheckedAnalysis omits the presentation buffer. Preserve eligibility for
    // detaching only those members that will not lose a warning on adoption.
    pub(crate) diagnostics: HashSet<FileId>,
    // Set only by compiler admission after all reachable checks succeed.
    pub(crate) admitted: OnceLock<()>,
    // Current-lowering owners whose admission did not carry over from the
    // immutable predecessor. Never copy a caller-provided lowering selection.
    pub(crate) pending: Option<HashMap<FileId, Vec<BodyOwner>>>,
}

enum Check<'a> {
    Initial,
    Compare(&'a CheckedProgram),
    ReplaceBody(&'a CheckedProgram, FileId),
}

impl CheckedProgram {
    // Lexical namespace references cannot be detached. Select them in the
    // installed order so a later error never overtakes an earlier one.
    fn select_replacement(
        &self,
        file: FileId,
        cancel: &CancellationToken,
    ) -> Result<Vec<ModuleIdentity>, ProgramCheckError> {
        let edited = self.by_file[&file];
        let mut selected = Vec::new();
        let split = self.catalog_bound.partition_point(|&slot| slot < edited);
        let (before, after) = self.catalog_bound.split_at(split);
        let after = after.strip_prefix(&[edited]).unwrap_or(after);
        for &slot in before.iter().chain([&edited]).chain(after) {
            cancel.check().map_err(|_| ProgramCheckError::Cancelled)?;
            selected.push(self.modules[slot].lowered.source.module_identity().clone());
        }
        observe::count("sema.update_selected", selected.len());
        Ok(selected)
    }

    // The compiler consumes a dense, current catalog. Rebind addresses only
    // after the changed members succeed, without reopening other environments.
    fn rebind_members(
        &self,
        checked: Vec<CheckedAnalysis>,
        signatures: &SignatureFacts,
        diagnostics: &mut HashSet<FileId>,
        cancel: &CancellationToken,
    ) -> Result<Vec<CheckedAnalysis>, ProgramCheckError> {
        let mut rebound = Vec::with_capacity(self.modules.len());
        let mut selected = checked.into_iter().peekable();
        for old in self.modules() {
            cancel.check().map_err(|_| ProgramCheckError::Cancelled)?;
            let id = old.lowered.source.id();
            if let Some(module) = selected.next_if(|m| m.lowered.source.id() == id) {
                rebound.push(module);
                continue;
            }
            let signed = &signatures.files[&id];
            let names = old
                .names
                .rebind(signed.names.facts())
                .expect("selected catalog-dependent names");
            let declarations = signed.declarations.retained_bindings(&old.declarations);
            let mut facts = signatures
                .bind_module(
                    id,
                    names,
                    declarations,
                    old.typed.clone(),
                    old.imported_constants.clone(),
                    cancel,
                )
                .map_err(|_| ProgramCheckError::Cancelled)?;
            facts.source_diagnostics = old.source_diagnostics.clone();
            if self.diagnostics.contains(&id) {
                diagnostics.insert(id);
            }
            rebound.push(CheckedAnalysis(facts));
        }
        assert!(selected.next().is_none());
        Ok(rebound)
    }

    /// Public namespace, function and type bindings, plus the separate root CLI entry.
    pub fn exports(&self) -> &ProgramExports {
        &self.exports
    }

    /// Borrows the checked root requested when this closure was built.
    pub fn root(&self) -> &CheckedAnalysis {
        &self.modules[self.by_file[&self.root]]
    }

    /// Deterministic order. Diamonds and cycles contain each module once.
    pub fn modules(&self) -> &[CheckedAnalysis] {
        &self.modules
    }

    /// Returns direct dependencies of a member module; `None` means the module is outside this closure.
    pub fn dependencies(&self, module: &ModuleIdentity) -> Option<&[ModuleIdentity]> {
        self.dependencies.get(module).map(Vec::as_slice)
    }

    /// Looks up a canonical source function inside this checked closure.
    ///
    /// Checks the complete source unit (file, revision, arena and module identity) before
    /// using the function index. Returns `None` for a stale/foreign unit, a non-function
    /// reference or a function absent from the checked module.
    pub fn source_function(
        &self,
        id: &SourceDeclRef,
    ) -> Option<(&CheckedAnalysis, &TypedFunction)> {
        let module = self.source_module(id.unit)?;
        let function = module.typed.signatures().function(id.function()?)?;
        Some((module, function))
    }

    /// Resolve a canonical export or entry against this snapshot's signatures.
    /// Unlike a source-unit reference, the declaration can outlive a reparse.
    pub fn function_definition(&self, id: &DefinitionId) -> Option<&TypedFunction> {
        let module = self.member(id.module())?;
        let ResolvedName::Function(function) = module.declarations.definition_target(id)? else {
            return None;
        };
        module.typed.signatures().function(function)
    }

    /// Returns a read-only declaration membership check for an exact program member.
    ///
    /// A separately owned analysis, even a clone for the same source unit, is not a
    /// member. The definition must belong to the member's reachable module scope.
    ///
    /// Returns `Cancelled` if preparing the scope is cancelled.
    pub fn definition_scope_from<'a>(
        &'a self,
        owner: &'a CheckedAnalysis,
        cancel: &CancellationToken,
    ) -> Result<impl Fn(&DefinitionId) -> bool + 'a, Cancelled> {
        let member = self
            .by_file
            .get(&owner.lowered.source.id())
            .is_some_and(|&index| ptr::eq(&self.modules[index], owner));
        let catalog = member.then(|| owner.aggregates.scope(cancel)).transpose()?;
        cancel.check()?;
        Ok(move |id: &DefinitionId| {
            catalog
                .as_ref()
                .is_some_and(|view| view.includes_module(id.module()))
                && self.declares(id)
        })
    }

    fn declares(&self, id: &DefinitionId) -> bool {
        self.root()
            .names
            .catalog
            .source_unit(id.module())
            .and_then(|unit| self.source_module(unit))
            .is_some_and(|module| module.declarations.owns_definition(id))
    }

    /// Borrows a member only when its complete source unit matches this program.
    ///
    /// Returns `None` for a stale revision, foreign file, lowering or namespace catalog.
    pub fn source_module(&self, unit: SourceUnit) -> Option<&CheckedAnalysis> {
        let module = self.modules.get(*self.by_file.get(&unit.file)?)?;
        unit.matches(&module.lowered, &self.root().names.catalog)
            .then_some(module)
    }
}

impl ProjectView {
    /// Validates and captures the root's reachable source dependency closure.
    ///
    /// Prepares signatures and checks reachable bodies if needed. It neither executes scripts nor verifies MIR.
    /// Every returned member is error-free and retains this snapshot's checked facts.
    ///
    /// # Errors
    ///
    /// Returns [`ProgramCheckError`] for a missing file, invalid graph, error diagnostics,
    /// cancellation or inconsistent source ownership. Warnings alone do not reject a program.
    ///
    /// # Example: follow an imported alias to its source function
    ///
    /// ```
    /// use kagari_base::identity::ModuleIdentity;
    /// use kagari_hir::imports::ResolvedTarget;
    /// use kagari_sema::db::SemanticDb;
    /// use kagari_source::source_database::{SourceDatabase, SourceLayer};
    ///
    /// let mut sources = SourceDatabase::default();
    /// sources.bind_module("math.kgr", ModuleIdentity::new("pkg", ["math"]).unwrap()).unwrap();
    /// let math = sources.set("math.kgr",
    ///     "pub fn sum(x: i32) -> i32 { x + 1 }".into(), SourceLayer::Base).unwrap();
    /// sources.bind_module("api.kgr", ModuleIdentity::new("pkg", ["api"]).unwrap()).unwrap();
    /// sources.set("api.kgr", "pub use pkg::math::*;".into(), SourceLayer::Base).unwrap();
    /// sources.bind_module("app.kgr", ModuleIdentity::new("pkg", ["app"]).unwrap()).unwrap();
    /// let app = sources.set("app.kgr",
    ///     "use pkg::api::sum as add; fn main() -> i32 { add(41) }".into(),
    ///     SourceLayer::Base).unwrap();
    /// let mut database = SemanticDb::default();
    /// let snapshot = database.snapshot(sources.snapshot(), &Default::default()).unwrap();
    /// let analysis = snapshot.module(app).unwrap();
    /// let target = analysis.names().imports.directives[0]
    ///     .resolution.target().unwrap();
    /// let ResolvedTarget::Source(target) = target else { panic!("expected a source function") };
    /// assert_eq!(target.unit.file, math);
    /// let program = snapshot.check_program(app, &Default::default()).unwrap();
    /// let (module, function) = program.source_function(target).unwrap();
    /// assert_eq!(module.lowered.source.id(), math);
    /// assert_eq!(module.lowered.module.headers.functions[function.id.index()].name, "sum");
    /// ```
    pub fn check_program(
        &self,
        root: FileId,
        cancel: &CancellationToken,
    ) -> Result<CheckedProgram, ProgramCheckError> {
        self.check_program_with_jobs(root, NonZeroUsize::MIN, cancel)
    }

    /// Check the same participating closure with up to `jobs` body workers,
    /// including the caller. Modules of ready packages may run concurrently
    /// after signature and constant preparation. Diagnostics retain logical module
    /// order, including errors from uncalled bodies and failed dependencies.
    /// Returns the same graph, preparation, diagnostic or cancellation errors
    /// as [Self::check_program].
    pub fn check_program_with_jobs(
        &self,
        root: FileId,
        jobs: NonZeroUsize,
        cancel: &CancellationToken,
    ) -> Result<CheckedProgram, ProgramCheckError> {
        self.check_candidate(root, jobs, Check::Initial, cancel)
            .map(|(program, _)| program)
    }

    /// Check a source edit against the winning source publication, independent
    /// of session eviction. No candidate is installed by this operation.
    pub fn check_update(
        &self,
        root: FileId,
        baseline: &CheckedProgram,
        cancel: &CancellationToken,
    ) -> Result<(CheckedProgram, SourceChanges), ProgramCheckError> {
        if root == baseline.root
            && let Some(file) = self.body_replacement(&baseline.root().names.catalog)
            && baseline.by_file.contains_key(&file)
            && baseline.workspace.is_some()
            && self
                .signature_facts(cancel)
                .map_err(preparation_error)?
                .workspace()
                == baseline.workspace
        {
            return self.check_candidate(
                root,
                NonZeroUsize::MIN,
                Check::ReplaceBody(baseline, file),
                cancel,
            );
        }
        self.align_implementations(baseline, cancel)?
            .check_candidate(root, NonZeroUsize::MIN, Check::Compare(baseline), cancel)
    }

    fn program_order(
        &self,
        root: FileId,
        cancel: &CancellationToken,
    ) -> Result<Vec<ModuleIdentity>, ProgramCheckError> {
        cancel.check().map_err(|_| ProgramCheckError::Cancelled)?;
        let root_source = self
            .module(root)
            .ok_or(ProgramCheckError::MissingFile(root))?;
        let order = self
            .module_graph()
            .reachable_order(root_source.source().module_identity(), cancel)
            .map_err(|error| match error {
                ModuleOrderError::Cancelled => ProgramCheckError::Cancelled,
                error => ProgramCheckError::Graph(error),
            })?;
        observe::count("sema.reached_modules", order.len());
        Ok(order)
    }

    /// Consume a completed batch. A physical parse contributes errors once,
    /// including ones assigned to a different inline view for display.
    fn checked_member(
        &self,
        node: &ModuleNode,
        result: &AnalysisResult<AnalyzedModule>,
        include_source: bool,
        cancel: &CancellationToken,
        mut report: impl FnMut(FileId, Revision, &Diagnostic),
    ) -> Result<(), ProgramCheckError> {
        cancel.check().map_err(|_| ProgramCheckError::Cancelled)?;
        let file = self
            .module(node.file)
            .ok_or(ProgramCheckError::MissingFile(node.file))?;
        let facts = result.facts();
        let unit = facts.names.items.source_unit();
        if file.source().revision() != node.revision
            || unit.is_none_or(|unit| {
                unit.file != node.file
                    || !unit.matches(&facts.lowered, &self.module_graph().catalog)
            })
        {
            return Err(ProgramCheckError::InvalidSourceUnit(node.file));
        }
        let origin = file.source().origin_id();
        let semantic = file.semantic_diagnostics(result);
        let source = facts.source_diagnostics.as_slice();
        let mut visit = |owner, diagnostics: &[Diagnostic]| {
            for diagnostic in diagnostics {
                cancel.check().map_err(|_| ProgramCheckError::Cancelled)?;
                if diagnostic.severity == Severity::Error {
                    report(owner, node.revision, diagnostic);
                }
            }
            Ok(())
        };
        if include_source {
            visit(origin, source)?;
        }
        visit(node.file, semantic)?;
        if facts.typed.signatures().has_unresolved_types()
            && !source
                .iter()
                .chain(semantic)
                .any(|d| d.severity == Severity::Error)
        {
            return Err(ProgramCheckError::UnresolvedTypes(node.file));
        }
        Ok(())
    }

    fn check_candidate(
        &self,
        root: FileId,
        jobs: NonZeroUsize,
        check: Check<'_>,
        cancel: &CancellationToken,
    ) -> Result<(CheckedProgram, SourceChanges), ProgramCheckError> {
        let _stage = observe::span("sema.program");
        let (baseline, inherited, order) = match check {
            Check::Initial => (None, None, self.program_order(root, cancel)?),
            Check::Compare(old) => (Some(old), None, self.program_order(root, cancel)?),
            Check::ReplaceBody(old, file) => {
                (Some(old), Some(old), old.select_replacement(file, cancel)?)
            }
        };
        let plan = baseline
            .map(|prior| UpdatePlan::prepare(prior, self, &order, inherited.is_some(), cancel))
            .transpose()?;
        self.analyze_program(&order, jobs, plan.as_ref(), cancel)
            .map_err(preparation_error)?;
        let signatures = self.signature_facts(cancel).map_err(preparation_error)?;
        let mut modules = Vec::with_capacity(order.len());
        let mut by_file = HashMap::default();
        let mut catalog_bound = Vec::new();
        let mut dependencies = HashMap::default();
        let mut diagnostics = Vec::new();
        let mut diagnostic_files = HashSet::default();
        let mut physical_parses = HashSet::default();
        for identity in &order {
            let node = self
                .module_graph()
                .node(identity)
                .expect("ordered graph node");
            let result = self
                .module(node.file)
                .ok_or(ProgramCheckError::MissingFile(node.file))?
                .checked_analysis()
                .expect("analyzed program member");
            self.checked_member(
                node,
                result,
                physical_parses.insert((result.facts().lowered.source.origin_id(), node.revision)),
                cancel,
                |file, revision, diagnostic| {
                    diagnostics.push(ProgramDiagnostic {
                        file,
                        revision,
                        diagnostic: diagnostic.clone(),
                    })
                },
            )?;
            let facts = result.facts();
            if !facts.source_diagnostics.is_empty() || !result.diagnostics().is_empty() {
                diagnostic_files.insert(node.file);
            }
            if diagnostics.is_empty() {
                if inherited.is_none() {
                    by_file.insert(node.file, modules.len());
                    dependencies.insert(identity.clone(), node.dependencies().to_vec());
                }
                if facts.names.detached().is_none() {
                    catalog_bound.push(
                        inherited.map_or_else(|| modules.len(), |old| old.by_file[&node.file]),
                    );
                }
                modules.push(CheckedAnalysis::from_analyzed(facts));
            }
        }
        cancel.check().map_err(|_| ProgramCheckError::Cancelled)?;
        if !diagnostics.is_empty() {
            return Err(ProgramCheckError::Diagnostics(diagnostics));
        }
        let (by_file, dependencies) = if let Some(prior) = inherited {
            modules = prior.rebind_members(modules, signatures, &mut diagnostic_files, cancel)?;
            (prior.by_file.clone(), prior.dependencies.clone())
        } else {
            (Arc::new(by_file), Arc::new(dependencies))
        };
        let mut program = CheckedProgram {
            root,
            modules,
            by_file,
            catalog_bound,
            dependencies,
            exports: Arc::default(),
            diagnostics: diagnostic_files,
            const_limits: self.inputs().const_limits(),
            workspace: signatures.workspace(),
            admitted: OnceLock::new(),
            pending: None,
        };
        // Namespace membership, normalized aliases and the entry depend
        // only on checked headers and the selected root. Export targets are
        // canonical declarations and cannot carry stale source-unit indices.
        program.exports = match baseline {
            Some(old)
                if old.workspace.is_some()
                    && old.workspace == program.workspace
                    && old.root().lowered.source.module_identity()
                        == program.root().lowered.source.module_identity() =>
            {
                Arc::clone(&old.exports)
            }
            _ => Arc::new(ProgramExports::collect(
                self,
                root,
                |id| program.by_file.contains_key(&id),
                plan.as_ref(),
                cancel,
            )?),
        };
        // A fresh authored impl arena needs header admission even with no
        // changed body. Generated methods borrow sealed signatures directly
        // and have neither authored ImplId nor BodyOwner slots.
        let mut pending = HashMap::<_, Vec<_>>::default();
        if let Some(edit) = &plan
            && baseline.is_some_and(|prior| prior.admitted.get().is_some())
        {
            for identity in &order {
                cancel.check().map_err(|_| ProgramCheckError::Cancelled)?;
                let module = program.member(identity).expect("checked selection");
                let file = module.lowered.source.id();
                if !module.lowered.module.headers.impls.is_empty()
                    && !edit.reuses_implementations(file, module)
                {
                    pending.insert(file, Vec::new());
                }
            }
        }
        let changes = match plan {
            Some(plan) => plan.finish(&program, &order, cancel)?,
            None => SourceChanges::default(),
        };
        if baseline.is_some_and(|prior| prior.admitted.get().is_some()) {
            for id in &changes.changed {
                cancel.check().map_err(|_| ProgramCheckError::Cancelled)?;
                let module = program.member(id.module()).expect("checked edit owner");
                let owner = match module.declarations.definition_target(id) {
                    Some(ResolvedName::Function(f)) => BodyOwner::Function(f),
                    Some(ResolvedName::Static(s)) => BodyOwner::Static(s),
                    Some(ResolvedName::Const(c)) => BodyOwner::Const(c),
                    _ => continue,
                };
                pending
                    .entry(module.lowered.source.id())
                    .or_default()
                    .push(owner);
            }
            program.pending = Some(pending);
        }
        Ok((program, changes))
    }
}

fn preparation_error(error: AnalysisError) -> ProgramCheckError {
    match error {
        AnalysisError::Cancelled => ProgramCheckError::Cancelled,
        error => ProgramCheckError::Preparation(error),
    }
}
