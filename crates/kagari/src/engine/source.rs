//! Optional source analysis, direct executable preparation and artifact export.

pub mod analysis;
pub(crate) mod compilation;
pub(crate) mod inputs;

use crate::{
    BytecodeArtifact, CompileResult,
    engine::{
        KagariEngine,
        packages::PackageBuildInput,
        source::{analysis::SourceAnalysis, compilation::Compilation, inputs::CheckedInputs},
        source_providers::ProviderSelection,
    },
    error::{CompilationPhase, EmbeddingError},
    program::{Compilation as PreparedCompilation, Program},
};

use blake3::Hasher;
use kagari_bytecode::artifact::{ArtifactBuildOptions, KAGARI_COMPILER_FINGERPRINT};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, PackageId, metadata::DefinitionMetadata, table::DefinitionId},
};
use kagari_compiler::source::lower::instances::MirLoweringOptions;
use kagari_core_source::{add_foundation, foundation_fingerprint, packaged_modules};
use kagari_hir::{
    analysis::{
        AnalysisSnapshot, body::FunctionAnalysis, declarations::DeclarationSnapshot,
        error::AnalysisError, signatures::SignatureSnapshot,
    },
    compile_input::program::{AdmissionError, CheckedCompilation},
    program::CheckedProgram,
    typeck::const_budget::ConstLimits,
};
use kagari_mir::passes::PassOptions;
use kagari_package::snapshot::ProgramInputs;
use kagari_source::{
    identity::FileId,
    source::SourceFile,
    source_database::{SourceAssemblyError, SourceDatabaseError, SourceLayer, SourceSnapshot},
};
use kagari_syntax::parser::ParseLimits;
use std::{collections::BTreeSet, sync::Arc};

pub(super) fn analysis_error(error: AnalysisError) -> EmbeddingError {
    match error {
        AnalysisError::Cancelled => EmbeddingError::Cancelled,
        AnalysisError::InvalidSourceRange(file) => EmbeddingError::Source {
            message: format!("invalid inline source extent for {file:?}"),
        },
        AnalysisError::Identity(error) => EmbeddingError::Source {
            message: format!("invalid analysis definition metadata: {error}"),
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
            None => CheckedCompilation::from_program(&self.program, cancel),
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
#[derive(Debug, Clone)]
pub struct PreparationOptions {
    pub lowering: MirLoweringOptions,
    #[cfg(feature = "native")]
    pub retain_native_input: bool,
}

impl Default for PreparationOptions {
    fn default() -> Self {
        Self {
            lowering: MirLoweringOptions {
                optimization: Some(PassOptions::default()),
                ..MirLoweringOptions::default()
            },
            #[cfg(feature = "native")]
            retain_native_input: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ArtifactOptions {
    /// Explicitly export the exact authored source package. Independent of debug/MIR options.
    /// Editor declaration export is independent of this source package.
    pub retain_source: bool,
    pub build: ArtifactBuildOptions,
    pub lowering: MirLoweringOptions,
    /// Controls native input generated from the same verified MIR as bytecode.
    /// Supersedes any opaque payload in `build.portable_mir`.
    pub native_input: NativeInputExport,
}

impl Default for ArtifactOptions {
    fn default() -> Self {
        Self {
            retain_source: false,
            build: ArtifactBuildOptions::default(),
            lowering: MirLoweringOptions {
                optimization: Some(PassOptions::default()),
                ..MirLoweringOptions::default()
            },
            native_input: NativeInputExport::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NativeInputExport {
    #[default]
    PortableMir,
    /// This artifact cannot be compiled natively without fresh compiler input.
    BytecodeOnly,
}

impl KagariEngine {
    /// Identifies captured package inputs in this engine's compilation environment.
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
        for field in [
            inputs.fingerprint(),
            foundation_fingerprint(),
            environment.as_str(),
            KAGARI_COMPILER_FINGERPRINT,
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
        add_foundation(&mut assembly);
        assembly.add_files(additional);
        let source = assembly.finish(cancel).map_err(assembly_error)?;
        Ok((source, providers))
    }

    fn analyze_inputs(
        &self,
        source: SourceSnapshot,
        strict: bool,
        cancel: &CancellationToken,
    ) -> CompileResult<(AnalysisSnapshot, Option<ProviderSelection>)> {
        let (source, providers) = self.assemble_source(source, strict, cancel)?;
        let snapshot = self
            .analysis
            .borrow_mut()
            .snapshot(source, cancel)
            .map_err(analysis_error)?;
        Ok((snapshot, providers))
    }

    /// Analyze an authored input snapshot after assembling foundation and selected providers.
    pub fn analyze(
        &self,
        source: SourceSnapshot,
        cancel: &CancellationToken,
    ) -> CompileResult<AnalysisSnapshot> {
        self.analyze_inputs(source, false, cancel)
            .map(|(snapshot, _)| snapshot)
    }

    /// Parse and collect module declarations without resolving or checking bodies.
    pub fn declarations(
        &self,
        source: SourceSnapshot,
        cancel: &CancellationToken,
    ) -> CompileResult<DeclarationSnapshot> {
        let (source, _) = self.assemble_source(source, false, cancel)?;
        self.analysis
            .borrow_mut()
            .declarations(source, cancel)
            .map_err(analysis_error)
    }

    /// Check declaration signatures without resolving or checking function bodies.
    pub fn signatures(
        &self,
        source: SourceSnapshot,
        cancel: &CancellationToken,
    ) -> CompileResult<SignatureSnapshot> {
        let (source, _) = self.assemble_source(source, false, cancel)?;
        self.analysis
            .borrow_mut()
            .signatures(source, cancel)
            .map_err(analysis_error)
    }

    /// Query one function body and module-constant prerequisites by declaration identity.
    pub fn body(
        &self,
        source: SourceSnapshot,
        function: &DefinitionId,
        cancel: &CancellationToken,
    ) -> CompileResult<Option<Arc<FunctionAnalysis>>> {
        let (source, _) = self.assemble_source(source, false, cancel)?;
        self.analysis
            .borrow_mut()
            .body(source, function, cancel)
            .map_err(analysis_error)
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

    /// Explicitly export checked source as an editable portable artifact.
    ///
    /// As with [`Self::prepare`], an importer must carry its captured installation's
    /// exact source-trait ABI even when the program calls none of its methods.
    pub fn emit_artifact(
        &self,
        checked: &CheckedModule,
        options: ArtifactOptions,
    ) -> CompileResult<DefinitionMetadata<BytecodeArtifact>> {
        Compilation::lower(checked, &options.lowering)?.export(options)
    }

    pub fn compile_to_artifact(
        &self,
        source: SourceFile,
        artifact_options: ArtifactOptions,
    ) -> CompileResult<DefinitionMetadata<BytecodeArtifact>> {
        let checked = self
            .analyze_source(source, &artifact_options.lowering.cancel)?
            .check(&artifact_options.lowering.cancel)?;
        self.emit_artifact(&checked, artifact_options)
    }
}
