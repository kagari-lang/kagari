//! Optional source analysis, direct executable preparation and artifact export.

pub mod analysis;
pub(super) mod cache;
pub(crate) mod compilation;
mod contracts;
mod declarations;
mod discovery;
pub mod driver;
mod exports;
pub(crate) mod inputs;
pub mod observer;
pub(crate) mod replay;
pub mod standalone;
pub mod testing;
pub mod units;
pub mod watch;

#[cfg(feature = "stdlib")]
pub use exports::standard;
pub use exports::{ArtifactOptions, export, prepare};

use crate::{
    CompileResult,
    engine::{
        packages::PackageBuildInput,
        source::{analysis::SourceAnalysis, driver::Driver, inputs::CheckedInputs},
        source_providers::SourceProviders,
    },
    error::{CompilationPhase, EmbeddingError},
};

use blake3::Hasher;
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, PackageId},
};
use kagari_compiler::source::{
    COMPILER_FINGERPRINT,
    admission::{AdmissionError, CheckedCompilation},
};
use kagari_core_source::{LIBRARY as FOUNDATION, packaged_modules};
use kagari_package::snapshot::ProgramInputs;
use kagari_sema::{
    analysis::{error::AnalysisError, inputs::AnalysisInputs},
    db::{ProjectView, SemanticDb},
    program::CheckedProgram,
    typeck::const_budget::ConstLimits,
};
use kagari_source::{
    identity::FileId,
    source::SourceFile,
    source_database::{
        SourceAssemblyError, SourceDatabase, SourceDatabaseError, SourceLayer, SourceSnapshot,
    },
};
use kagari_syntax::parser::{Parse, ParseLimits};
use std::{cell::RefCell, collections::BTreeSet, env, num::NonZeroUsize, sync::Arc};

pub(super) fn analysis_error(error: AnalysisError) -> EmbeddingError {
    match error {
        AnalysisError::Cancelled => EmbeddingError::Cancelled,
        AnalysisError::InvalidSourceRange(file) => EmbeddingError::Source {
            message: format!("invalid inline source extent for {file:?}"),
        },
        AnalysisError::Identity(error) => EmbeddingError::Source {
            message: format!("invalid analysis definition: {error}"),
        },
        AnalysisError::ModuleIdentity(error) => EmbeddingError::Source {
            message: error.to_string(),
        },
        AnalysisError::Imports(error) => EmbeddingError::Source {
            message: error.to_string(),
        },
        AnalysisError::NativeApi(error) => EmbeddingError::Source {
            message: error.to_string(),
        },
    }
}

pub(super) fn assembly_error(error: SourceAssemblyError) -> EmbeddingError {
    match error {
        SourceAssemblyError::Documents(SourceDatabaseError::CaptureCancelled) => {
            EmbeddingError::Cancelled
        }
        error => EmbeddingError::Source {
            message: error.to_string(),
        },
    }
}

pub(super) fn is_foundation_file(file: &SourceFile) -> bool {
    packaged_modules()
        .iter()
        .any(|builtin| builtin.id() == file.id())
}

fn is_foundation_package(package: &PackageId) -> bool {
    packaged_modules()
        .iter()
        .any(|builtin| builtin.module_identity().package() == package)
}

#[derive(Debug)]
pub struct CheckedModule {
    pub source_name: String,
    program: CheckedProgram,
    inputs: Arc<CheckedInputs>,
}

impl CheckedModule {
    pub fn module_identity(&self) -> &ModuleIdentity {
        self.program.root().lowered.source.module_identity()
    }

    pub fn program(&self) -> &CheckedProgram {
        &self.program
    }

    /// Require a runnable script entry, preserving the source selection error.
    pub fn require_entry(&self) -> CompileResult<()> {
        self.program
            .exports()
            .require_entry()
            .map(|_| ())
            .map_err(|error| EmbeddingError::InvalidEntry {
                name: self.source_name.clone(),
                error,
            })
    }

    /// Admit the complete checked closure for one compilation or source inspection.
    pub(crate) fn compilation_input(
        &self,
        jobs: NonZeroUsize,
        cancel: &CancellationToken,
    ) -> CompileResult<CheckedCompilation<'_>> {
        let admitted = self
            .inputs
            .source_providers
            .admit(&self.program, jobs, cancel);
        admitted.map_err(Self::admission_error)
    }

    fn admission_error(error: AdmissionError) -> EmbeddingError {
        match error {
            AdmissionError::Cancelled => EmbeddingError::Cancelled,
            error => EmbeddingError::Compilation {
                phase: CompilationPhase::MirLowering,
                message: format!("checked compilation admission: {error:?}"),
            },
        }
    }

    pub(crate) fn inputs(&self) -> &Arc<CheckedInputs> {
        &self.inputs
    }

    /// Acquisition provenance when compiled through `compile_package`.
    ///
    /// Retains the original acquisition bytes, aliases and selections independently
    /// of later edits. Detached candidates retain this provenance; their capsule's
    /// physical sources own the edited bytes. Explicit snapshots return `None`.
    pub fn package_inputs(&self) -> Option<&ProgramInputs> {
        self.inputs.provenance().map(PackageBuildInput::sources)
    }

    /// The checked package's source, provider and query-setting input identity.
    /// Lowering options and emitted bytes are separate artifact-storage inputs.
    /// Detached edits return `None`, never the original acquisition's stale identity.
    pub fn package_fingerprint(&self) -> Option<&str> {
        self.inputs.package_fingerprint()
    }
}

/// Source and analysis state with callback-free provider contracts. It owns no
/// runtime installation or actor, and preparing one does not create either.
#[derive(Debug)]
pub struct SourceSession {
    source_providers: Arc<SourceProviders>,
    sources: RefCell<SourceDatabase>,
    analysis: RefCell<SemanticDb>,
}

impl SourceSession {
    pub(super) fn new(
        root: Option<&str>,
        source_providers: Arc<SourceProviders>,
    ) -> CompileResult<Self> {
        let sources = match root {
            Some(root) => SourceDatabase::new(root)?,
            None => {
                let cwd = env::current_dir().map_err(|error| EmbeddingError::Source {
                    message: error.to_string(),
                })?;
                SourceDatabase::new(cwd.to_str().ok_or_else(|| EmbeddingError::Source {
                    message: "non-UTF-8 working directory".into(),
                })?)?
            }
        };
        let analysis = SemanticDb::new(sources.root())?;
        Ok(Self {
            source_providers,
            sources: RefCell::new(sources),
            analysis: RefCell::new(analysis),
        })
    }

    /// Use a single acquisition with no later interactive revisions.
    /// Live snapshots and checked suppliers still share their results.
    pub fn configure_batch(&mut self, jobs: NonZeroUsize, parses: Vec<Parse>) {
        self.analysis.get_mut().configure_batch(jobs, parses);
    }

    /// Start with fresh source and query state under the same root, limits and providers.
    pub fn new_session(&self) -> Self {
        let inputs = self.analysis_inputs();
        Self {
            source_providers: self.source_providers.clone(),
            sources: RefCell::new(
                SourceDatabase::new(inputs.source_root()).expect("captured source root"),
            ),
            analysis: RefCell::new(inputs.database().expect("captured analysis root")),
        }
    }

    pub(super) fn analysis_inputs(&self) -> Arc<AnalysisInputs> {
        self.analysis.borrow().inputs()
    }

    /// Identifies captured package inputs in this session's compilation environment.
    ///
    /// Includes exact source selections, bytes and aliases, library defaults, checked
    /// provider evidence, query limits and the compiler contract identifier. It excludes
    /// runtime state/callback captures and physical tooling origins. This does not check
    /// source or validate an executable product.
    /// Lowering options and emitted artifact bytes must also participate in product
    /// storage; the identifier alone never authorizes skipping artifact validation.
    pub fn package_fingerprint(
        &self,
        inputs: &ProgramInputs,
        cancel: &CancellationToken,
    ) -> CompileResult<String> {
        let environment = self
            .analysis
            .borrow()
            .environment_fingerprint(cancel)
            .map_err(analysis_error)?;
        let mut hash = Hasher::new_derive_key("kagari package compiler input v3");
        hash.update(self.source_providers.fingerprint());
        for field in [
            inputs.fingerprint(),
            environment.as_str(),
            COMPILER_FINGERPRINT,
        ] {
            hash.update(&(field.len() as u64).to_le_bytes());
            hash.update(field.as_bytes());
        }
        Ok(hash.finalize().to_hex().to_string())
    }

    pub fn set_const_limits(&self, limits: ConstLimits) {
        self.analysis.borrow_mut().set_const_limits(limits);
    }

    pub fn set_parse_limits(&self, limits: ParseLimits) {
        self.analysis.borrow_mut().set_parse_limits(limits);
    }

    pub fn set_max_semantic_diagnostics(&self, limit: usize) {
        self.analysis
            .borrow_mut()
            .set_max_semantic_diagnostics(limit);
    }

    pub fn compile_source(&self, source: SourceFile) -> CompileResult<CheckedModule> {
        self.analyze_source(source, &CancellationToken::default())?
            .check(&CancellationToken::default())
    }

    /// Retains source facts and diagnostics for checking and optional source tools.
    pub fn analyze_source(
        &self,
        source: SourceFile,
        cancel: &CancellationToken,
    ) -> CompileResult<SourceAnalysis> {
        Driver::default().analyze_source(self, source, cancel)
    }

    /// Checks one captured package and its complete declared dependency closure.
    ///
    /// Local and host virtual packages share this entrypoint. Acquisition and lock
    /// publication belong to `kagari-package`; this method reads no filesystem and
    /// performs no execution. It replaces this session's sources atomically, reusing
    /// unchanged file identities. Earlier checked results and source snapshots keep
    /// their original inputs. The engine's sealed native declarations remain
    /// inputs of this engine. Use separate sessions for independently edited roots.
    ///
    /// Returns cancellation, invalid captured-source input or ordinary source
    /// diagnostics. Captured-source validation or cancellation publishes no partial
    /// batch; semantic diagnostics leave the captured sources available for tooling.
    pub fn compile_package(
        &self,
        inputs: &ProgramInputs,
        cancel: &CancellationToken,
    ) -> CompileResult<CheckedModule> {
        Driver::default().compile_package(self, inputs, cancel)
    }

    /// Captures a complete package closure and retains recoverable semantic facts.
    /// Source completeness remains a package-owned prerequisite; errors in bodies
    /// remain diagnostics in the returned analysis rather than executable evidence.
    pub fn analyze_package(
        &self,
        inputs: &ProgramInputs,
        cancel: &CancellationToken,
    ) -> CompileResult<SourceAnalysis> {
        Driver::default().analyze_package(self, inputs, cancel)
    }

    pub fn set_source(
        &self,
        name: &str,
        text: String,
        layer: SourceLayer,
    ) -> CompileResult<FileId> {
        self.sources
            .borrow_mut()
            .set(name, text, layer)
            .map_err(Into::into)
    }

    pub fn load_source(&self, path: &str) -> CompileResult<FileId> {
        self.sources
            .borrow_mut()
            .load_file(path)
            .map_err(Into::into)
    }

    pub fn bind_module(&self, name: &str, module: ModuleIdentity) -> CompileResult<FileId> {
        if packaged_modules()
            .iter()
            .any(|builtin| builtin.module_identity() == &module)
        {
            return Err(EmbeddingError::Source {
                message: format!("cannot bind packaged foundation module: {module}"),
            });
        }
        self.sources
            .borrow_mut()
            .bind_module(name, module)
            .map_err(Into::into)
    }

    pub fn close_overlay(&self, name: &str) -> CompileResult<()> {
        self.sources
            .borrow_mut()
            .close_overlay(name)
            .map_err(Into::into)
    }

    /// Snapshot the session's editable input, before adding library and provider sources.
    pub fn source_snapshot(&self) -> SourceSnapshot {
        self.sources.borrow().snapshot()
    }

    /// Apply this engine's installed convenience library documents and import defaults
    /// to the selected recipient packages.
    ///
    /// General analysis (`analyze`, `compile_snapshot`, `declarations`, `signatures`, `body`)
    /// honors the snapshot's package scopes without applying convenience defaults.
    pub fn prepare_snapshot<'a>(
        &self,
        source: SourceSnapshot,
        recipients: impl IntoIterator<Item = &'a PackageId>,
        cancel: &CancellationToken,
    ) -> CompileResult<SourceSnapshot> {
        self.prepare_for_root(source, recipients, None, cancel)
    }

    fn prepare_for_root<'a>(
        &self,
        source: SourceSnapshot,
        recipients: impl IntoIterator<Item = &'a PackageId>,
        root: Option<&PackageId>,
        cancel: &CancellationToken,
    ) -> CompileResult<SourceSnapshot> {
        cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
        let providers = &self.source_providers;
        let captured = providers.capture_bundle(&source, cancel)?;
        let mut importers = BTreeSet::new();
        for package in recipients {
            cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
            if !providers.owns_package(package) && !is_foundation_package(package) {
                importers.insert(package.clone());
            }
        }
        let mut assembly = source.assembly();
        if root.is_some() {
            for (owner, aliases) in &captured.bundle.scoped {
                cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
                if assembly.input_packages().scope(owner).is_some() {
                    assembly.add_aliases([owner], aliases);
                }
            }
        }
        if !captured.bundle.explicit.is_empty() && (!importers.is_empty() || root.is_some()) {
            let owner = root
                .or_else(|| {
                    if importers.len() == 1 {
                        importers.first()
                    } else {
                        None
                    }
                })
                .filter(|owner| importers.contains(*owner))
                .ok_or_else(|| inputs::source_error("Host contracts require one script root"))?;
            assembly.add_aliases([owner], &captured.bundle.explicit);
        }
        for file in &captured.documents {
            let owner = file.module_identity().package();
            if let Some(scope) = providers.package_environment().scope(owner) {
                assembly.add_aliases([owner], scope.dependency_aliases.clone());
            }
        }
        assembly.add_files(captured.documents);
        if !importers.is_empty() {
            assembly.add_aliases(&importers, &captured.bundle.aliases);
            if let Some(prelude) = &captured.bundle.prelude {
                assembly.add_prelude(&importers, prelude);
            }
        }
        assembly.finish(cancel).map_err(assembly_error)
    }

    /// Snapshot the session's editable input and apply this engine's installed
    /// convenience library defaults to its loose caller packages.
    pub fn prepare_session_snapshot(
        &self,
        cancel: &CancellationToken,
    ) -> CompileResult<SourceSnapshot> {
        let source = self.source_snapshot();
        let recipients = source.package_ids();
        self.prepare_snapshot(source, &recipients, cancel)
    }

    fn assemble_source(
        &self,
        source: SourceSnapshot,
        strict: bool,
        cancel: &CancellationToken,
    ) -> CompileResult<SourceSnapshot> {
        let additional = self.source_providers.capture(&source, strict, cancel)?;
        let mut assembly = source.assembly();
        assembly.add_common_aliases(&FOUNDATION.aliases());
        assembly.add_files(additional);
        assembly.finish(cancel).map_err(assembly_error)
    }

    fn analyze_inputs(
        &self,
        source: SourceSnapshot,
        strict: bool,
        driver: Driver<'_>,
        cancel: &CancellationToken,
    ) -> CompileResult<ProjectView> {
        let source = self.assemble_source(source, strict, cancel)?;
        driver.snapshots(self, cancel)(source)
    }

    /// Analyze all logical modules after assembling foundation and selected providers.
    /// Use [`Self::declarations`] to open a project and deepen only the queries you need.
    pub fn analyze(
        &self,
        source: SourceSnapshot,
        cancel: &CancellationToken,
    ) -> CompileResult<ProjectView> {
        let project = self.declarations(source, cancel)?;
        project
            .analyze_modules(project.modules().map(|module| module.source().id()), cancel)
            .map_err(analysis_error)?;
        Ok(project)
    }

    /// Parse and collect module declarations without checking signatures or bodies.
    pub fn declarations(
        &self,
        source: SourceSnapshot,
        cancel: &CancellationToken,
    ) -> CompileResult<ProjectView> {
        self.analyze_inputs(source, false, Driver::default(), cancel)
    }

    pub fn compile_snapshot(
        &self,
        source: SourceSnapshot,
        file: FileId,
        cancel: &CancellationToken,
    ) -> CompileResult<CheckedModule> {
        self.analyze_snapshot(source, file, Driver::default(), cancel)?
            .check(cancel)
    }

    fn analyze_snapshot(
        &self,
        source: SourceSnapshot,
        file: FileId,
        driver: Driver<'_>,
        cancel: &CancellationToken,
    ) -> CompileResult<SourceAnalysis> {
        if source.packages().scopes().values().any(|scope| scope.test) {
            return Err(inputs::source_error(
                "a test snapshot requires test suite preparation",
            ));
        }
        let snapshot = self.analyze_inputs(source, false, driver, cancel)?;
        SourceAnalysis::capture(snapshot, file, None, self.source_providers.clone(), None)
    }
}
