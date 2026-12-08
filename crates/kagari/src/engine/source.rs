//! Optional source analysis, direct executable preparation and artifact export.

pub mod analysis;
pub(crate) mod compilation;
mod exports;
pub(crate) mod inputs;

#[cfg(feature = "stdlib")]
pub use exports::standard;
pub use exports::{ArtifactOptions, SourceUpdateError, export, prepare};

use crate::{
    CompileResult,
    engine::{
        packages::PackageBuildInput,
        source::{analysis::SourceAnalysis, inputs::CheckedInputs},
        source_providers::{ProviderSelection, SourceProviders},
    },
    error::{CompilationPhase, EmbeddingError},
};

#[cfg(test)]
use crate::{
    BytecodeArtifact,
    engine::{KagariEngine, source::compilation::Compilation},
    program::{Compilation as PreparedCompilation, Program},
};
use blake3::Hasher;
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, PackageId},
};
#[cfg(test)]
use kagari_bytecode::artifact::ArtifactBuildOptions;
use kagari_bytecode::artifact::KAGARI_COMPILER_FINGERPRINT;
use kagari_compiler::source::admission::{AdmissionError, CheckedCompilation};
#[cfg(test)]
use kagari_compiler::source::lower::instances::MirLoweringOptions;
use kagari_core_source::{
    LIBRARY as FOUNDATION, add_foundation, foundation_fingerprint, packaged_modules,
};
#[cfg(test)]
use kagari_mir::passes::PassOptions;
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
use kagari_syntax::parser::ParseLimits;
use std::{cell::RefCell, collections::BTreeSet, sync::Arc};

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

    /// Admit the complete checked closure for one compilation or source inspection.
    pub(crate) fn compilation_input(
        &self,
        cancel: &CancellationToken,
    ) -> CompileResult<CheckedCompilation<'_>> {
        let admitted = match &self.inputs.source_providers {
            Some(selection) => selection.providers.admit(&self.program, cancel),
            #[cfg(test)]
            None => CheckedCompilation::from_program(&self.program, cancel),
            #[cfg(not(test))]
            None => return Err(EmbeddingError::MissingCompilationContext),
        };
        admitted.map_err(|error| match error {
            AdmissionError::Cancelled => EmbeddingError::Cancelled,
            error => EmbeddingError::Compilation {
                phase: CompilationPhase::MirLowering,
                message: format!("checked compilation admission: {error:?}"),
            },
        })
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

/// Controls one source preparation request independently of Cargo features.
///
/// Bounded MIR simplification is enabled by default. Native support being built
/// into the SDK does not retain compiler input unless this request asks for it.
#[cfg(test)]
#[derive(Debug, Clone)]
pub struct PreparationOptions {
    pub lowering: MirLoweringOptions,
    #[cfg(feature = "native")]
    pub retain_native_input: bool,
}

#[cfg(test)]
impl Default for PreparationOptions {
    fn default() -> Self {
        Self {
            lowering: MirLoweringOptions {
                optimization: PassOptions::default(),
                ..MirLoweringOptions::default()
            },
            #[cfg(feature = "native")]
            retain_native_input: false,
        }
    }
}

/// Options for bytecode export with optional debug and source attachments.
#[cfg(test)]
#[derive(Debug, Clone)]
pub struct LegacyArtifactOptions {
    /// Export the exact authored source package, independently of debug information
    /// and editor declaration export.
    pub retain_source: bool,
    pub build: ArtifactBuildOptions,
    pub lowering: MirLoweringOptions,
}

#[cfg(test)]
impl Default for LegacyArtifactOptions {
    fn default() -> Self {
        Self {
            retain_source: false,
            build: ArtifactBuildOptions::default(),
            lowering: MirLoweringOptions {
                optimization: PassOptions::default(),
                ..MirLoweringOptions::default()
            },
        }
    }
}

/// Source and analysis state with callback-free provider contracts. It owns no
/// runtime installation or actor, and preparing one does not create either.
#[derive(Debug)]
pub struct SourceSession {
    source_providers: Option<Arc<SourceProviders>>,
    sources: RefCell<SourceDatabase>,
    analysis: RefCell<SemanticDb>,
}

impl SourceSession {
    pub(super) fn new(
        root: Option<&str>,
        source_providers: Option<Arc<SourceProviders>>,
    ) -> CompileResult<Self> {
        let sources = match root {
            Some(root) => SourceDatabase::new(root)?,
            None => SourceDatabase::default(),
        };
        let analysis = SemanticDb::new(sources.root())?;
        Ok(Self {
            source_providers,
            sources: RefCell::new(sources),
            analysis: RefCell::new(analysis),
        })
    }

    /// Start with fresh source and query state at the same root and provider selection.
    pub fn new_session(&self) -> Self {
        Self::new(
            Some(self.sources.borrow().root()),
            self.source_providers.clone(),
        )
        .expect("captured source root")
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
        if let Some(providers) = &self.source_providers {
            hash.update(providers.fingerprint());
        }
        // The effective imports are derived from the acquired aliases, the bundled
        // provider profile (if any), and the fixed foundation inputs.
        let packaged_foundation = !self
            .source_providers
            .as_ref()
            .is_some_and(|providers| providers.uses_compact_foundation());
        for field in [
            Some(inputs.fingerprint()),
            packaged_foundation.then(foundation_fingerprint),
            Some(environment.as_str()),
            Some(KAGARI_COMPILER_FINGERPRINT),
        ]
        .into_iter()
        .flatten()
        {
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
        let root = self.set_source(source.name(), source.text().to_owned(), SourceLayer::Base)?;
        let source = self.prepare_session_snapshot(cancel)?;
        let (snapshot, providers) = self.analyze_inputs(source, false, cancel)?;
        SourceAnalysis::capture(snapshot, root, None, providers)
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
        self.analyze_package(inputs, cancel)?.check(cancel)
    }

    /// Captures a complete package closure and retains recoverable semantic facts.
    /// Source completeness remains a package-owned prerequisite; errors in bodies
    /// remain diagnostics in the returned analysis rather than executable evidence.
    pub fn analyze_package(
        &self,
        inputs: &ProgramInputs,
        cancel: &CancellationToken,
    ) -> CompileResult<SourceAnalysis> {
        let source = inputs.source_snapshot(&mut self.sources.borrow_mut(), cancel)?;
        let root = ModuleIdentity::root(inputs.root().family.package_id());
        let file = source
            .module(&root)
            .ok_or_else(|| EmbeddingError::Source {
                message: format!("captured package root is absent: {root}"),
            })?
            .id();
        let recipients = inputs.default_import_recipients();
        let source = self.prepare_snapshot(source, &recipients, cancel)?;
        let (snapshot, providers) = self.analyze_inputs(source, true, cancel)?;
        SourceAnalysis::capture(
            snapshot,
            file,
            Some(PackageBuildInput::capture(self, inputs, cancel)?),
            providers,
        )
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
        cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
        let Some(providers) = &self.source_providers else {
            return Ok(source);
        };
        let Some(captured) = providers.capture_bundle(&source, cancel)? else {
            return Ok(source);
        };
        let mut importers = BTreeSet::new();
        for package in recipients {
            cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
            if !providers.owns_package(package) && !is_foundation_package(package) {
                importers.insert(package.clone());
            }
        }
        let mut assembly = source.assembly();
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
    ) -> CompileResult<(SourceSnapshot, Option<ProviderSelection>)> {
        let (additional, providers) = match &self.source_providers {
            Some(providers) => {
                let (additional, selected) = providers.capture(&source, strict, cancel)?;
                (additional, Some(selected))
            }
            None => (Vec::new(), None),
        };
        let mut assembly = source.assembly();
        if providers
            .as_ref()
            .is_some_and(|selection| selection.providers.uses_compact_foundation())
        {
            assembly.add_common_aliases(&FOUNDATION.aliases());
        } else {
            add_foundation(&mut assembly);
        }
        assembly.add_files(additional);
        let source = assembly.finish(cancel).map_err(assembly_error)?;
        Ok((source, providers))
    }

    fn analyze_inputs(
        &self,
        source: SourceSnapshot,
        strict: bool,
        cancel: &CancellationToken,
    ) -> CompileResult<(ProjectView, Option<ProviderSelection>)> {
        let (source, providers) = self.assemble_source(source, strict, cancel)?;
        let snapshot = self
            .analysis
            .borrow_mut()
            .snapshot(source, cancel)
            .map_err(analysis_error)?;
        Ok((snapshot, providers))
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
        self.analyze_inputs(source, false, cancel)
            .map(|(project, _)| project)
    }

    pub fn compile_snapshot(
        &self,
        source: SourceSnapshot,
        file: FileId,
        cancel: &CancellationToken,
    ) -> CompileResult<CheckedModule> {
        let (snapshot, providers) = self.analyze_inputs(source, false, cancel)?;
        SourceAnalysis::capture(snapshot, file, None, providers)?.check(cancel)
    }
}

#[cfg(test)]
impl KagariEngine {
    /// Identifies captured package inputs without checking source bodies.
    pub fn package_fingerprint(
        &self,
        inputs: &ProgramInputs,
        cancel: &CancellationToken,
    ) -> CompileResult<String> {
        self.source_session().package_fingerprint(inputs, cancel)
    }

    pub fn set_const_limits(&self, limits: ConstLimits) {
        self.source_session().set_const_limits(limits);
    }

    pub fn set_parse_limits(&self, limits: ParseLimits) {
        self.source_session().set_parse_limits(limits);
    }

    pub fn set_max_semantic_diagnostics(&self, limit: usize) {
        self.source_session().set_max_semantic_diagnostics(limit);
    }

    pub fn compile_source(&self, source: SourceFile) -> CompileResult<CheckedModule> {
        self.source_session().compile_source(source)
    }

    /// Retains source facts and diagnostics for checking and optional source tools.
    pub fn analyze_source(
        &self,
        source: SourceFile,
        cancel: &CancellationToken,
    ) -> CompileResult<SourceAnalysis> {
        self.source_session().analyze_source(source, cancel)
    }

    /// Checks one captured package and its complete declared dependency closure.
    pub fn compile_package(
        &self,
        inputs: &ProgramInputs,
        cancel: &CancellationToken,
    ) -> CompileResult<CheckedModule> {
        self.source_session().compile_package(inputs, cancel)
    }

    /// Captures a complete package closure and retains recoverable semantic facts.
    pub fn analyze_package(
        &self,
        inputs: &ProgramInputs,
        cancel: &CancellationToken,
    ) -> CompileResult<SourceAnalysis> {
        self.source_session().analyze_package(inputs, cancel)
    }

    pub fn set_source(
        &self,
        name: &str,
        text: String,
        layer: SourceLayer,
    ) -> CompileResult<FileId> {
        self.source_session().set_source(name, text, layer)
    }

    pub fn load_source(&self, path: &str) -> CompileResult<FileId> {
        self.source_session().load_source(path)
    }

    pub fn bind_module(&self, name: &str, module: ModuleIdentity) -> CompileResult<FileId> {
        self.source_session().bind_module(name, module)
    }

    pub fn close_overlay(&self, name: &str) -> CompileResult<()> {
        self.source_session().close_overlay(name)
    }

    /// Snapshot editable input before adding library and provider sources.
    pub fn source_snapshot(&self) -> SourceSnapshot {
        self.source_session().source_snapshot()
    }

    /// Apply installed library documents and import defaults to the selected packages.
    pub fn prepare_snapshot<'a>(
        &self,
        source: SourceSnapshot,
        recipients: impl IntoIterator<Item = &'a PackageId>,
        cancel: &CancellationToken,
    ) -> CompileResult<SourceSnapshot> {
        self.source_session()
            .prepare_snapshot(source, recipients, cancel)
    }

    /// Snapshot editable input and apply convenience library defaults.
    pub fn prepare_session_snapshot(
        &self,
        cancel: &CancellationToken,
    ) -> CompileResult<SourceSnapshot> {
        self.source_session().prepare_session_snapshot(cancel)
    }

    /// Analyze all logical modules after assembling foundation and selected providers.
    pub fn analyze(
        &self,
        source: SourceSnapshot,
        cancel: &CancellationToken,
    ) -> CompileResult<ProjectView> {
        self.source_session().analyze(source, cancel)
    }

    /// Parse and collect module declarations without checking signatures or bodies.
    pub fn declarations(
        &self,
        source: SourceSnapshot,
        cancel: &CancellationToken,
    ) -> CompileResult<ProjectView> {
        self.source_session().declarations(source, cancel)
    }

    pub fn compile_snapshot(
        &self,
        source: SourceSnapshot,
        file: FileId,
        cancel: &CancellationToken,
    ) -> CompileResult<CheckedModule> {
        self.source_session().compile_snapshot(source, file, cancel)
    }

    /// Lower captured checked source directly into reusable executable input.
    ///
    /// Checks the emitted source-trait references against the installation captured
    /// with `checked`, even if called on a different engine. The result retains
    /// those expectations for updates. Runtime loading independently validates
    /// the executable against the destination installation.
    pub fn prepare(
        &self,
        checked: &CheckedModule,
        options: PreparationOptions,
    ) -> CompileResult<PreparedCompilation> {
        let compilation = Compilation::lower(checked, &options.lowering)?;
        let prepared = PreparedCompilation::from_compilation(compilation, &options, None)?;
        options
            .lowering
            .cancel
            .check()
            .map_err(|_| EmbeddingError::Cancelled)?;
        Ok(prepared)
    }

    /// Check source and retain explicit preparation inputs for updates/native code.
    pub fn compile(
        &self,
        source: SourceFile,
        options: PreparationOptions,
    ) -> CompileResult<PreparedCompilation> {
        let checked = self
            .analyze_source(source, &options.lowering.cancel)?
            .check(&options.lowering.cancel)?;
        self.prepare(&checked, options)
    }

    /// Compile an executable product, discarding source/MIR preparation inputs.
    pub fn compile_to_program(
        &self,
        source: SourceFile,
        options: PreparationOptions,
    ) -> CompileResult<Program> {
        self.compile(source, options)
            .map(PreparedCompilation::into_program)
    }

    /// Export checked source as portable bytecode, without native compilation input.
    ///
    /// As with [`Self::prepare`], an importer must carry its captured installation's
    /// exact source-trait ABI even when the program calls none of its methods.
    pub fn emit_artifact(
        &self,
        checked: &CheckedModule,
        options: LegacyArtifactOptions,
    ) -> CompileResult<BytecodeArtifact> {
        Compilation::lower(checked, &options.lowering)?.export(options)
    }

    pub fn compile_to_artifact(
        &self,
        source: SourceFile,
        artifact_options: LegacyArtifactOptions,
    ) -> CompileResult<BytecodeArtifact> {
        let checked = self
            .analyze_source(source, &artifact_options.lowering.cancel)?
            .check(&artifact_options.lowering.cancel)?;
        self.emit_artifact(&checked, artifact_options)
    }
}
