//! One admission and lowering for every output of a checked source request.

pub mod incremental;

use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity, observe};
use kagari_bytecode::{artifact::CompactArtifact, verify::VerifiedCompactProgram};
use kagari_compiler::{
    bytecode::compact_emit::emit_with_jobs,
    source::{admission::CheckedCompilation, lower::instances::MirLoweringOptions},
};
use kagari_mir::program::VerifiedMirProgram;
use kagari_package::snapshot::ProgramInputs;
use kagari_sema::db::{ProjectView, persistence::BodySession, supplier::CheckedSupplier};
use kagari_source::{
    identity::FileId,
    source::SourceFile,
    source_database::{SourceLayer, SourceSnapshot},
};

use std::num::NonZeroUsize;

use crate::{CompileResult, engine::packages::PackageBuildInput, error::EmbeddingError};

use super::{
    ArtifactOptions, CheckedModule, SourceSession,
    analysis::SourceAnalysis,
    analysis_error,
    compilation::{prepare_mir, verify_mir},
    exports::{artifact, compact_error, source_documents},
    inputs::{self, CheckedInputs},
    observer::{CompileObserver, CompileStage},
};

/// A source profile supplies defaults. Effective arithmetic policy survives
/// independently in the verified program and every exported artifact.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Profile {
    #[default]
    Dev,
    Release,
}

/// Drives a single compilation using an optional borrowed progress sink.
/// The session and each input remain owned by the caller.
#[derive(Default, Clone, Copy)]
pub struct Driver<'a> {
    observer: Option<&'a dyn CompileObserver>,
    discovery_parsed: bool,
    jobs: Option<NonZeroUsize>,
    bodies: Option<&'a BodySession>,
    prior: Option<&'a CheckedInputs>,
    suppliers: &'a [&'a CheckedSupplier],
}

impl<'a> Driver<'a> {
    pub fn new(observer: Option<&'a dyn CompileObserver>) -> Self {
        Self {
            observer,
            discovery_parsed: false,
            jobs: None,
            bodies: None,
            prior: None,
            suppliers: &[],
        }
    }

    pub(super) fn replay(prior: &'a CheckedInputs) -> Self {
        Self {
            prior: Some(prior),
            ..Self::default()
        }
    }

    /// Bound parallel checking and independent MIR work in a single root.
    /// Defaults to one worker. This does not change the capture, semantic
    /// environment, diagnostics or delivery identity.
    #[must_use]
    pub fn with_jobs(mut self, jobs: NonZeroUsize) -> Self {
        self.jobs = Some(jobs);
        self
    }

    pub(super) fn with_suppliers(self, suppliers: &'a [&'a CheckedSupplier]) -> Self {
        Self { suppliers, ..self }
    }

    pub(super) fn with_bodies(self, bodies: Option<&'a BodySession>) -> Self {
        Self { bodies, ..self }
    }

    /// Notify the observer at a stage boundary, including caller-owned linking.
    /// A cancelled request admits no further stages.
    pub fn stage(self, stage: CompileStage, cancel: &CancellationToken) -> CompileResult<()> {
        cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
        if let Some(observer) = self.observer {
            observer.observe(stage);
            cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
        }
        Ok(())
    }

    pub(super) fn parsed(&mut self, cancel: &CancellationToken) -> CompileResult<()> {
        self.stage(CompileStage::Parsing, cancel)?;
        self.discovery_parsed = true;
        Ok(())
    }

    // A speculative dependency and its full retry form one operation.
    // Progress callbacks can reenter the session and change analysis limits.
    pub(super) fn snapshots(
        self,
        session: &SourceSession,
        cancel: &CancellationToken,
    ) -> impl FnMut(SourceSnapshot) -> CompileResult<ProjectView> {
        let mut parsed = self.discovery_parsed;
        let mut lowered = false;
        let mut original = None;
        move |source| {
            let _stage = observe::span("driver.analyze");
            let mut state = session.analysis.borrow_mut();
            let mut isolated;
            let db = if self.observer.is_some() {
                let current = state.inputs();
                let captured = original.get_or_insert_with(|| current.clone());
                if *captured != current {
                    isolated = captured
                        .database()
                        .map_err(|err| inputs::source_error(err.to_string()))?;
                    &mut isolated
                } else {
                    &mut *state
                }
            } else {
                &mut *state
            };
            let before = self.observer.map(|_| db.source_cache_stats());
            let snapshot = match self.prior {
                Some(prior) => prior.source_reuse.snapshot(db, source, cancel),
                None if !self.suppliers.is_empty() => {
                    db.snapshot_with_suppliers(source, self.suppliers, self.bodies, cancel)
                }
                None => db.snapshot_with_session(source, self.bodies, cancel),
            };
            // Per-document parsing and HIR lowering interleave during preparation.
            // Only report actual work, after giving up the session's exclusive borrow.
            if let Some(before) = before {
                let after = db.source_cache_stats();
                drop(state);
                if !parsed && after.misses != before.misses {
                    parsed = true;
                    self.stage(CompileStage::Parsing, cancel)?;
                }
                if !lowered && after.lowerings != before.lowerings {
                    lowered = true;
                    self.stage(CompileStage::HirLowering, cancel)?;
                }
            }
            snapshot.map_err(analysis_error)
        }
    }

    /// Retain an in-memory document's analysis for checking and optional tools.
    pub fn analyze_source(
        self,
        session: &SourceSession,
        source: SourceFile,
        cancel: &CancellationToken,
    ) -> CompileResult<SourceAnalysis> {
        let text = inputs::copy_source_text(source.text(), cancel)?;
        self.analyze_document(session, source.name(), text, cancel)
    }

    pub(super) fn analyze_document(
        self,
        session: &SourceSession,
        name: &str,
        text: String,
        cancel: &CancellationToken,
    ) -> CompileResult<SourceAnalysis> {
        let root = session.set_source(name, text, SourceLayer::Base)?;
        let source = session.prepare_session_snapshot(cancel)?;
        session.analyze_snapshot(source, root, self, cancel)
    }

    /// Analyze a complete package closure with its acquisition provenance.
    pub fn analyze_package(
        self,
        session: &SourceSession,
        inputs: &ProgramInputs,
        cancel: &CancellationToken,
    ) -> CompileResult<SourceAnalysis> {
        // Freeze the matching environment before any progress callback.
        let provenance = PackageBuildInput::capture(session, inputs, cancel)?;
        self.analyze_capture(session, provenance, cancel)
    }

    /// Consume a capture made under this session's unchanged compiler environment.
    pub(super) fn analyze_capture(
        self,
        session: &SourceSession,
        provenance: PackageBuildInput,
        cancel: &CancellationToken,
    ) -> CompileResult<SourceAnalysis> {
        let (snapshot, file) = self.package_snapshot(session, provenance.sources(), cancel)?;
        SourceAnalysis::capture(
            snapshot,
            file,
            Some(provenance),
            session.source_providers.clone(),
            None,
        )
    }

    pub(super) fn package_snapshot(
        self,
        session: &SourceSession,
        inputs: &ProgramInputs,
        cancel: &CancellationToken,
    ) -> CompileResult<(ProjectView, FileId)> {
        let (source, file) = self.package_sources(session, inputs, cancel)?;
        Ok((self.snapshots(session, cancel)(source)?, file))
    }

    fn package_sources(
        self,
        session: &SourceSession,
        inputs: &ProgramInputs,
        cancel: &CancellationToken,
    ) -> CompileResult<(SourceSnapshot, FileId)> {
        let _stage = observe::span("driver.sources");
        let files = self
            .prior
            .into_iter()
            .flat_map(CheckedInputs::documents)
            .chain(
                self.suppliers
                    .iter()
                    .flat_map(|supplier| supplier.documents()),
            );
        let source = inputs.source_snapshot_with_documents(
            &mut session.sources.borrow_mut(),
            files,
            cancel,
        )?;
        let root = ModuleIdentity::root(inputs.root().family.package_id());
        let file = source
            .module(&root)
            .ok_or_else(|| EmbeddingError::Source {
                message: format!("captured package root is absent: {root}"),
            })?
            .id();
        let recipients = inputs.default_import_recipients();
        let source = session.prepare_for_root(source, &recipients, Some(root.package()), cancel)?;
        Ok((session.assemble_source(source, true, cancel)?, file))
    }

    /// Require a fully checked graph before lowering or exporting the package.
    pub fn compile_package(
        self,
        session: &SourceSession,
        inputs: &ProgramInputs,
        cancel: &CancellationToken,
    ) -> CompileResult<CheckedModule> {
        let analysis = self.analyze_package(session, inputs, cancel)?;
        self.check(&analysis, cancel)
    }

    /// Check the reachable program using the retained analysis.
    pub fn check(
        self,
        analysis: &SourceAnalysis,
        cancel: &CancellationToken,
    ) -> CompileResult<CheckedModule> {
        let _stage = observe::span("driver.check");
        self.stage(CompileStage::TypeChecking, cancel)?;
        analysis.check_with_jobs(self.jobs.unwrap_or(NonZeroUsize::MIN), cancel)
    }

    /// Lower once, retaining the observer only until emission.
    pub fn lower<'input>(
        self,
        checked: &'input CheckedModule,
        options: &'input MirLoweringOptions,
    ) -> CompileResult<Lowered<'input>>
    where
        'a: 'input,
    {
        let _stage = observe::span("driver.lower");
        Lowered::new(checked, options, self)
    }

    /// Prepare a verified executable directly, without encoding a file.
    pub fn prepare(
        self,
        checked: &CheckedModule,
        lowering: &MirLoweringOptions,
    ) -> CompileResult<VerifiedCompactProgram> {
        self.lower(checked, lowering)?.into_program()
    }

    /// Build an artifact with the selected source retention policy.
    pub fn export(
        self,
        checked: &CheckedModule,
        options: ArtifactOptions,
    ) -> CompileResult<CompactArtifact> {
        self.lower(checked, &options.lowering)?
            .into_artifact(options.retain_source)
    }
}

/// A verified MIR product tied to the inputs that supplied its declarations.
/// Optional text and executable outputs always refer to this exact lowering.
pub struct Lowered<'a> {
    pub(super) compilation: CheckedCompilation<'a>,
    mir: VerifiedMirProgram,
    options: &'a MirLoweringOptions,
    driver: Driver<'a>,
}

impl CheckedModule {
    /// Lower a closed source graph, retaining the verified MIR for inspection
    /// before consuming it for a program or a portable artifact.
    pub fn lower<'a>(&'a self, options: &'a MirLoweringOptions) -> CompileResult<Lowered<'a>> {
        Driver::default().lower(self, options)
    }
}

impl<'a> Lowered<'a> {
    fn new(
        checked: &'a CheckedModule,
        options: &'a MirLoweringOptions,
        driver: Driver<'a>,
    ) -> CompileResult<Self> {
        let jobs = driver.jobs.unwrap_or(NonZeroUsize::MIN);
        let compilation = checked.compilation_input(jobs, &options.cancel)?;
        let prepared = prepare_mir(checked, &compilation, options, jobs)?;
        let mir = verify_mir(prepared, driver.observer)?;
        Ok(Self {
            compilation,
            mir,
            options,
            driver,
        })
    }

    /// Render the verified bodies without repeating source work.
    pub fn render_mir(&self) -> CompileResult<String> {
        self.mir
            .render(&self.options.cancel)
            .map_err(|_| EmbeddingError::Cancelled)
    }

    /// Emit and verify bytecode without constructing a file.
    pub fn into_program(self) -> CompileResult<VerifiedCompactProgram> {
        emit(self.mir, self.options, self.driver)
    }

    /// Attach exact source text only when requested by the caller.
    pub fn into_artifact(self, retain_source: bool) -> CompileResult<CompactArtifact> {
        let cancel = &self.options.cancel;
        let sources = retain_source
            .then(|| {
                source_documents(
                    &self.compilation,
                    self.mir.update_evidence().source_manifest.as_ref(),
                    cancel,
                )
            })
            .transpose()?;
        let verified = emit(self.mir, self.options, self.driver)?;
        artifact(verified, sources, cancel)
    }
}

pub(super) fn emit(
    mir: VerifiedMirProgram,
    options: &MirLoweringOptions,
    driver: Driver<'_>,
) -> CompileResult<VerifiedCompactProgram> {
    let _stage = observe::span("driver.emit");
    let cancel = &options.cancel;
    driver.stage(CompileStage::BytecodeEmission, cancel)?;
    let program = emit_with_jobs(
        &mir,
        options.optimization.level,
        driver.jobs.unwrap_or(NonZeroUsize::MIN),
        cancel,
    )
    .map_err(|error| compact_error("emission", error, cancel))?;
    {
        let _release = observe::span("driver.release_mir");
        drop(mir);
    }
    // Only fresh emission owns the dedicated lexical slot assignment. Never
    // infer this permission when admitting a delivery, even a local cache hit.
    VerifiedCompactProgram::with_jobs(program, driver.jobs.unwrap_or(NonZeroUsize::MIN), cancel)
        .and_then(|product| product.authorize_dedicated_debug_homes(cancel))
        .map_err(|error| compact_error("verification", error, cancel))
}
