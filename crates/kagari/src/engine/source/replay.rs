//! Short-lived checking sessions and immutable inputs for the next publication.
#[cfg(test)]
mod host_tests;
#[cfg(test)]
mod loose_tests;
mod package;
mod patch;
use super::{
    ArtifactOptions, CheckedModule, SourceSession,
    analysis::SourceAnalysis,
    cache::{Policy, Request},
    driver::Driver,
    exports,
    inputs::{SourceEdit, copy_source_text, source_error},
    testing::{self, TestSuite},
};
use crate::{
    Engine, Error, PackageInput, Program, Result,
    engine::{input::read_bounded, packages::PackageBuildInput, source_providers::SourceProviders},
    module,
};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_bytecode::{
    artifact::{AdmissionMode, CompactArtifact, PackageBytes},
    verify::VerifiedCompactProgram,
};
use kagari_compiler::source::admission::Baseline;
use kagari_mir::passes::OptLevel;
use kagari_package::path::join;
use kagari_sema::db::ProjectView;
use kagari_source::source::MAX_SOURCE_DOCUMENT_BYTES;
#[cfg(all(feature = "debug-server", not(target_family = "wasm")))]
use kagari_source::source_database::SourceSnapshot;
use kagari_types::arithmetic::OverflowPolicy;
use package::Location;
use std::{
    borrow::Cow,
    collections::BTreeMap,
    num::NonZeroUsize,
    path::{self, Path},
    sync::Arc,
};

#[derive(Clone)]
enum Origin {
    Loose(String),
    Package(Location),
    Inputs,
}

/// Source authority follows one installed revision. Only a hit from the
/// captured source request can defer checking until the first edit.
#[derive(Clone)]
pub(crate) enum SourceState {
    Checked(Arc<Replay>),
    Captured(Arc<Capture>),
}

pub(crate) struct Capture {
    input: CapturedInput,
    providers: Arc<SourceProviders>,
}

enum CapturedInput {
    Loose(LooseFile),
    Package {
        location: Location,
        inputs: Box<PackageBuildInput>,
    },
}

struct LooseFile {
    name: String,
    text: String,
}

impl LooseFile {
    fn read(path: &Path, cancel: &CancellationToken) -> Result<Self> {
        cancel.check()?;
        let path = path::absolute(path)?;
        let text = String::from_utf8(read_bounded(&path, MAX_SOURCE_DOCUMENT_BYTES, cancel)?)
            .map_err(|e| Error::Configuration(e.to_string()))?;
        Ok(Self {
            name: package::utf8(&path)?.into(),
            text,
        })
    }

    fn compile(self, engine: &Engine, cancel: &CancellationToken) -> Result<Program> {
        let session = engine.source_session(Some("/"))?;
        let mut cache = Request::loose(
            engine.cache_policy(),
            &engine.artifact_options(cancel),
            &session,
            &self.name,
            &self.text,
            AdmissionMode::Tooling,
        )?;
        if let Some(verified) = cache.as_mut().and_then(|entry| entry.load(cancel)) {
            return engine.install_cached(verified, CapturedInput::Loose(self), cancel);
        }
        Candidate::loose(&session, &self.name, Cow::Owned(self.text), cancel)?
            .install(engine, cache, cancel)
    }
}

impl SourceState {
    pub(crate) fn checked(replay: Replay) -> Self {
        Self::Checked(Arc::new(replay))
    }
}

impl Capture {
    pub(crate) fn recover(&self, cancel: &CancellationToken) -> Result<Arc<Replay>> {
        let session = SourceSession::new(Some("/"), self.providers.clone())?;
        let mut candidate = match &self.input {
            CapturedInput::Loose(file) => {
                Candidate::loose(&session, &file.name, Cow::Borrowed(&file.text), cancel)?
            }
            CapturedInput::Package { location, inputs } => {
                let analysis =
                    Driver::default().analyze_capture(&session, inputs.as_ref().clone(), cancel)?;
                Edit::new(analysis, Origin::Package(location.clone())).check(cancel)?
            }
        };
        candidate.2 = candidate.2.into_edit_base(cancel)?;
        let admission = candidate
            .0
            .compilation_input(NonZeroUsize::MIN, cancel)?
            .baseline(cancel)
            .map_err(CheckedModule::admission_error)?;
        let level = ArtifactOptions::default().lowering.optimization.level;
        Ok(Arc::new(candidate.installed(admission, level)))
    }
}

pub(crate) struct Replay {
    checked: CheckedModule,
    origin: Origin,
    snapshot: ProjectView,
    admission: Baseline,
    level: OptLevel,
}

pub(crate) struct Edit {
    analysis: SourceAnalysis,
    origin: Origin,
    pub(crate) refresh: Option<Request>,
}

impl Edit {
    fn new(analysis: SourceAnalysis, origin: Origin) -> Self {
        Self {
            analysis,
            origin,
            refresh: None,
        }
    }

    fn check(self, cancel: &CancellationToken) -> Result<Candidate> {
        Ok(Candidate(
            self.analysis.check(cancel)?,
            self.origin,
            self.analysis.snapshot,
        ))
    }
}

struct Candidate(CheckedModule, Origin, ProjectView);

impl Engine {
    fn artifact_options(&self, cancel: &CancellationToken) -> ArtifactOptions {
        let options = ArtifactOptions::with_policy(self.0.overflow, cancel);
        #[cfg(all(feature = "debug-server", not(target_family = "wasm")))]
        if self.0.debug_server.is_some() {
            return options.debuggable();
        }
        options
    }

    /// Open an independent analysis session with this engine's provider profile.
    pub fn source_session(&self, root: Option<&str>) -> Result<SourceSession> {
        Ok(SourceSession::new(root, self.0.providers.clone())?)
    }

    fn cache_policy(&self) -> &Policy {
        // Serialized deliveries cannot carry compiler-authorized local edits.
        #[cfg(all(feature = "debug-server", not(target_family = "wasm")))]
        if self.0.debug_server.is_some() {
            return &Policy::Disabled;
        }
        &self.0.cache
    }

    fn install_cached(
        &self,
        verified: VerifiedCompactProgram,
        input: CapturedInput,
        cancel: &CancellationToken,
    ) -> Result<Program> {
        let inner = self.0.engine.link(verified, cancel)?;
        let source = SourceState::Captured(Arc::new(Capture {
            input,
            providers: self.0.providers.clone(),
        }));
        Ok(Program::new(
            inner,
            self,
            Some(source),
            #[cfg(all(feature = "debug-server", not(target_family = "wasm")))]
            None,
        ))
    }

    /// Check and link a single in-memory document.
    pub fn compile(&self, text: &str) -> Result<Program> {
        self.compile_with_cancel(text, &CancellationToken::default())
    }

    /// Compile one document using the supplied cancellation token throughout.
    pub fn compile_with_cancel(&self, text: &str, cancel: &CancellationToken) -> Result<Program> {
        self.document(text, cancel)?.install(self, None, cancel)
    }

    fn document(&self, text: &str, cancel: &CancellationToken) -> Result<Candidate> {
        Candidate::loose(
            &self.source_session(Some("/"))?,
            "memory:///main.kgr",
            Cow::Borrowed(text),
            cancel,
        )
    }

    /// Compile a loose document under an explicit nominal module path.
    /// Use the same path when authorizing script-owned data conversions.
    pub fn compile_module(&self, path: &str, text: &str) -> Result<Program> {
        self.compile_module_with_cancel(path, text, &CancellationToken::default())
    }

    /// Pin a host-specified module identity before analysis.
    pub fn compile_module_with_cancel(
        &self,
        path: &str,
        text: &str,
        cancel: &CancellationToken,
    ) -> Result<Program> {
        cancel.check()?;
        let owner = module::owner(path)?;
        let session = self.source_session(Some("/"))?;
        let name = format!("memory:///{}/main.kgr", path.replace("::", "/"));
        session.bind_module(&name, owner.module().clone())?;
        Candidate::loose(&session, &name, Cow::Borrowed(text), cancel)?.install(self, None, cancel)
    }

    /// Compile a loose file, preserving its absolute name across replacements.
    pub fn compile_file(&self, path: impl AsRef<Path>) -> Result<Program> {
        self.compile_file_with_cancel(path, &CancellationToken::default())
    }

    /// Read, check and link a loose file with cooperative cancellation.
    pub fn compile_file_with_cancel(
        &self,
        path: impl AsRef<Path>,
        cancel: &CancellationToken,
    ) -> Result<Program> {
        LooseFile::read(path.as_ref(), cancel)?.compile(self, cancel)
    }

    /// Compile one selected package and its dependencies from disk or a capture.
    /// Only disk requests use a configured compile cache.
    pub fn compile_package<'a>(&self, input: impl Into<PackageInput<'a>>) -> Result<Program> {
        self.compile_package_with_cancel(input, &CancellationToken::default())
    }

    /// Check and link one package's tests in memory, from disk or a test capture.
    /// Dependencies remain ordinary. Ignores disk caches and retains no replay state.
    /// Returns acquisition, checking, compilation or binding errors before any run.
    pub fn compile_tests<'a>(&self, input: impl Into<PackageInput<'a>>) -> Result<TestSuite> {
        self.compile_tests_with_cancel(input, &CancellationToken::default())
    }

    /// Prepare a suite with cooperative cancellation through discovery and linking.
    /// The token does not affect subsequent invocations.
    pub fn compile_tests_with_cancel<'a>(
        &self,
        input: impl Into<PackageInput<'a>>,
        cancel: &CancellationToken,
    ) -> Result<TestSuite> {
        let (inputs, _) = input.into().acquire(true, cancel)?;
        testing::check(self, &inputs, NonZeroUsize::MIN, Vec::new(), cancel)?.prepare(cancel)
    }

    /// Check and link one package with cooperative cancellation.
    pub fn compile_package_with_cancel<'a>(
        &self,
        input: impl Into<PackageInput<'a>>,
        cancel: &CancellationToken,
    ) -> Result<Program> {
        let (sources, origin) = input.into().acquire(false, cancel)?;
        let session = self.source_session(Some("/"))?;
        let Origin::Package(mut location) = origin else {
            let analysis = Driver::default().analyze_package(&session, &sources, cancel)?;
            return Edit::new(analysis, origin)
                .check(cancel)?
                .install(self, None, cancel);
        };
        location.cache = self.cache_policy().clone();
        let inputs = PackageBuildInput::capture(&session, &sources, cancel)?;
        drop(sources);
        let mut cache = Request::open(
            &location.cache,
            &self.artifact_options(cancel),
            &location.directory,
            &session,
            &inputs,
            AdmissionMode::Tooling,
        )?;
        if let Some(verified) = cache.as_mut().and_then(|entry| entry.load(cancel)) {
            return self.install_cached(
                verified,
                CapturedInput::Package {
                    location,
                    inputs: Box::new(inputs),
                },
                cancel,
            );
        }
        cancel.check()?;
        let queries = cache
            .as_ref()
            .map(|request| request.queries(&session, &inputs, cancel))
            .transpose()?;
        let analysis = Driver::default()
            .with_bodies(queries.as_ref())
            .analyze_capture(&session, inputs, cancel)?;
        let candidate = Edit::new(analysis, Origin::Package(location)).check(cancel)?;
        if let (Some(request), Some(bodies)) = (&mut cache, queries) {
            request.record(bodies, cancel)?;
        }
        candidate.install(self, cache, cancel)
    }

    fn project(&self, input: PackageInput<'_>, cancel: &CancellationToken) -> Result<Candidate> {
        let (inputs, origin) = input.acquire(false, cancel)?;
        let analysis =
            Driver::default().analyze_package(&self.source_session(Some("/"))?, &inputs, cancel)?;
        Edit::new(analysis, origin).check(cancel)
    }

    /// Export a stripped package for one loose document. An entry is optional.
    pub fn export_bytes(&self, text: &str) -> Result<Vec<u8>> {
        self.export_bytes_with_cancel(text, &CancellationToken::default())
    }

    /// Use one cancellation token for checking, emission and serialization.
    pub fn export_bytes_with_cancel(
        &self,
        text: &str,
        cancel: &CancellationToken,
    ) -> Result<Vec<u8>> {
        Ok(self
            .document(text, cancel)?
            .artifact(self.artifact_options(cancel))?
            .to_bytes(cancel)?)
    }

    /// Pack a standalone application from one loose document. Requires a
    /// runnable entry and rejects dependencies on custom host services.
    pub fn export_app_bytes(&self, text: &str) -> Result<Vec<u8>> {
        self.export_app_bytes_with_cancel(text, &CancellationToken::default())
    }

    /// Check, emit and pack a loose application with cooperative cancellation.
    pub fn export_app_bytes_with_cancel(
        &self,
        text: &str,
        cancel: &CancellationToken,
    ) -> Result<Vec<u8>> {
        Ok(self
            .document(text, cancel)?
            .artifact(self.artifact_options(cancel))?
            .to_application_bytes(cancel)?)
    }

    /// Export each package selected by one manifest root, with the root first.
    /// Supply the remaining package bytes explicitly when loading that root.
    pub fn export_package<'a>(
        &self,
        input: impl Into<PackageInput<'a>>,
    ) -> Result<Vec<PackageBytes>> {
        self.export_package_with_cancel(input, &CancellationToken::default())
    }

    /// Acquire and emit the selected package graph under one cancellation token.
    pub fn export_package_with_cancel<'a>(
        &self,
        input: impl Into<PackageInput<'a>>,
        cancel: &CancellationToken,
    ) -> Result<Vec<PackageBytes>> {
        Ok(self
            .project(input.into(), cancel)?
            .artifact(self.artifact_options(cancel))?
            .to_packages(cancel)?)
    }

    /// Pack one runnable manifest root and its script dependencies into an application.
    pub fn export_app<'a>(&self, input: impl Into<PackageInput<'a>>) -> Result<Vec<u8>> {
        self.export_app_with_cancel(input, &CancellationToken::default())
    }

    /// Acquire, check and pack an application with cooperative cancellation.
    pub fn export_app_with_cancel<'a>(
        &self,
        input: impl Into<PackageInput<'a>>,
        cancel: &CancellationToken,
    ) -> Result<Vec<u8>> {
        Ok(self
            .project(input.into(), cancel)?
            .artifact(self.artifact_options(cancel))?
            .to_application_bytes(cancel)?)
    }
}

impl Candidate {
    fn loose(
        session: &SourceSession,
        name: &str,
        text: Cow<'_, str>,
        cancel: &CancellationToken,
    ) -> Result<Self> {
        cancel.check()?;
        let text = match text {
            Cow::Borrowed(text) => copy_source_text(text, cancel)?,
            Cow::Owned(text) => text,
        };
        let analysis = Driver::default().analyze_document(session, name, text, cancel)?;
        let checked = analysis.check(cancel)?;
        let origin = Origin::Loose(checked.source_name.clone());
        Ok(Self(checked, origin, analysis.snapshot))
    }

    fn artifact(self, options: ArtifactOptions) -> Result<CompactArtifact> {
        drop(self.2);
        Ok(exports::export(&self.0, options)?)
    }
}

impl Replay {
    #[cfg(all(feature = "debug-server", not(target_family = "wasm")))]
    pub(crate) fn debug_sources(&self) -> &SourceSnapshot {
        self.snapshot.physical_sources()
    }

    fn edited(
        &self,
        edits: impl IntoIterator<Item = SourceEdit>,
        cancel: &CancellationToken,
    ) -> Result<Edit> {
        let analysis = self
            .checked
            .inputs
            .with_edits(edits, cancel)?
            .analyze_after(Some(&self.snapshot), cancel)?;
        Ok(Edit::new(analysis, self.origin.clone()))
    }

    pub(crate) fn replace(&self, text: &str, cancel: &CancellationToken) -> Result<Edit> {
        let Origin::Loose(name) = &self.origin else {
            return Err(Error::Configuration("expected a loose document".into()));
        };
        self.edited(
            [SourceEdit::Replace {
                name: name.clone(),
                text: copy_source_text(text, cancel)?,
            }],
            cancel,
        )
    }

    pub(crate) fn files<P: AsRef<Path>, S: AsRef<str>>(
        &self,
        edits: impl IntoIterator<Item = (P, S)>,
        cancel: &CancellationToken,
    ) -> Result<Edit> {
        let mut batch = Vec::new();
        let mut paths = BTreeMap::new();
        let project = match self.origin {
            Origin::Loose(_) => None,
            Origin::Package(_) | Origin::Inputs => Some(
                self.checked
                    .inputs()
                    .provenance()
                    .ok_or(Error::MissingCompilationContext)?
                    .sources(),
            ),
        };
        // Count and resolve against the same input-relative trees. Each host
        // dependency has a private, immutable tree outside the editable set.
        let editable = project
            .into_iter()
            .flat_map(|inputs| inputs.packages())
            .filter_map(|(selection, package)| {
                if cancel.check().is_err() {
                    return Some(Err(Error::Cancelled));
                }
                selection
                    .family
                    .host_source()
                    .is_none()
                    .then(|| Ok((&selection.family, package.tree())))
            });
        // Consume capacity one tree at a time, before copying untrusted edits.
        // A loose compilation owns exactly one document.
        let mut capacity = editable.clone();
        let mut remaining = usize::from(project.is_none());
        for (path, text) in edits {
            cancel.check()?;
            while remaining == 0 {
                let Some((_, tree)) = capacity.next().transpose()? else {
                    return Err(
                        source_error("more replacements than editable physical documents").into(),
                    );
                };
                remaining = tree.modules.len();
            }
            remaining -= 1;
            let name = package::utf8(path.as_ref())?;
            let text = copy_source_text(text.as_ref(), cancel)?;
            if project.is_none() {
                batch.push(SourceEdit::Replace {
                    name: name.into(),
                    text,
                });
            } else {
                #[cfg(windows)]
                let name = &name.replace('\\', "/");
                let key = join("", name, name).map_err(|error| source_error(error.to_string()))?;
                paths.entry(key).or_insert_with(Vec::new).push(text);
            }
        }
        if !paths.is_empty() {
            for entry in editable {
                let (family, tree) = entry?;
                for (module, location) in &tree.modules {
                    cancel.check()?;
                    let Some(replacements) = paths.get_mut(&location.file) else {
                        continue;
                    };
                    if replacements.is_empty() {
                        return Err(source_error(format!(
                            "ambiguous captured document: {}",
                            location.file
                        ))
                        .into());
                    }
                    let owner = ModuleIdentity::new(family.package_id(), module)
                        .map_err(|error| source_error(error.to_string()))?;
                    let file = self
                        .snapshot
                        .physical_sources()
                        .module(&owner)
                        .ok_or_else(|| source_error(format!("missing captured module: {owner}")))?
                        .id();
                    for text in replacements.drain(..) {
                        batch.push(SourceEdit::Document { file, text });
                    }
                }
            }
            if let Some((path, _)) = paths.iter().find(|(_, edits)| !edits.is_empty()) {
                return Err(source_error(format!("unknown captured document: {path}")).into());
            }
        }
        self.edited(batch, cancel)
    }

    /// Publication already succeeded. A failed optional export cannot roll
    /// back live code or turn a successful reload into an error.
    pub(crate) fn refresh(
        &self,
        cache: Request,
        overflow: OverflowPolicy,
        cancel: &CancellationToken,
    ) {
        for module in self.checked.program().modules() {
            if cancel.check().is_err() || module.declarations.reordered_impls() {
                return;
            }
        }
        if let Ok(artifact) = exports::export(
            &self.checked,
            ArtifactOptions::with_policy(overflow, cancel),
        ) {
            let _ = cache.refresh(&artifact, cancel);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::EmbeddingError;
    use kagari_hir::hir::ids::BodyOwner;
    use kagari_sema::{program::CheckedProgram, typeck::table::BodyCheckResult};
    use std::ptr;

    fn score_body(program: &CheckedProgram) -> &BodyCheckResult {
        let root = program.root();
        let score = root
            .lowered
            .module
            .headers
            .functions
            .iter()
            .find(|function| function.name == "score")
            .unwrap();
        root.typed.body(BodyOwner::Function(score.id)).unwrap()
    }

    #[test]
    fn combat_edit_and_package_reacquisition_reuse_the_checked_server_score() -> Result<()> {
        let combat = include_str!("../../../tests/fixtures/sdk/graph/combat/src/lib.kgr");
        let cancel = CancellationToken::default();
        let manifest =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sdk/graph/Kagari.toml");
        let engine = Engine::builder().build()?;
        let initial = engine.compile_package_with_cancel(&manifest, &cancel)?;
        let score = initial.bind::<(), i32>("score")?;
        let (runtime, replay) = initial.into_replay_parts();
        let mut actor = runtime.runtime(Default::default());
        let policy = runtime.overflow_policy();
        let Some(SourceState::Checked(first)) = replay else {
            panic!("expected a source build")
        };
        // This fixture has four authored files. No provider document may
        // admit another replacement or force the Host iterator to finish.
        let excess = std::iter::repeat_n(("combat/src/lib.kgr", combat), 5).chain(
            std::iter::once_with(|| panic!("read past the editable set")),
        );
        let Err(Error::Preparation(error)) = first.files(excess, &cancel) else {
            panic!("expected the replacement bound");
        };
        assert!(matches!(error.as_ref(),EmbeddingError::Source{message}
            if message=="more replacements than editable physical documents"));
        let edit = first.files(
            [("combat/src/lib.kgr", combat.replace("19", "20"))],
            &cancel,
        )?;
        // Two drafts can branch from the same installed text. They share the
        // document slot, never a diagnostic revision or a publication right.
        let other = first.files(
            [("combat/src/lib.kgr", combat.replace("19", "21"))],
            &cancel,
        )?;
        let file = edit
            .analysis
            .snapshot()
            .physical_sources()
            .edited_file()
            .unwrap();
        let location =
            |snapshot: &ProjectView| snapshot.physical_sources().file(file).unwrap().revision();
        assert_ne!(
            location(&first.snapshot),
            location(edit.analysis.snapshot())
        );
        assert_ne!(
            location(other.analysis.snapshot()),
            location(edit.analysis.snapshot())
        );
        let (update, second) = first.prepare_change(edit, runtime.patch_base(), policy, &cancel)?;
        runtime.publish(update)?;
        assert_eq!(actor.call(score, ())?, 43);
        let state = SourceState::checked(second);
        let edit = state.disk(None, false, policy, &cancel)?.unwrap();
        let SourceState::Checked(second) = state else {
            unreachable!()
        };
        let (update, acquired) =
            second.prepare_change(edit, runtime.patch_base(), policy, &cancel)?;
        runtime.publish(update)?;
        assert_eq!(actor.call(score, ())?, 42);
        // A separately captured edit still exercises cross-arena body reuse.
        let mut session = engine.source_session(Some("/"))?;
        session
            .analysis
            .get_mut()
            .set_semantic_reuse(&acquired.checked.inputs.semantic_reuse);
        let (inputs, origin) = PackageInput::from(&manifest).acquire(false, &cancel)?;
        let fresh = Edit::new(
            Driver::default().analyze_package(&session, &inputs, &cancel)?,
            origin,
        );
        let (_, independent) =
            acquired.prepare_change(fresh, runtime.patch_base(), policy, &cancel)?;
        let first = first.checked.program();
        let second = second.checked.program();
        let acquired = acquired.checked.program();
        let independent = independent.checked.program();
        assert!(Arc::ptr_eq(&first.root().lowered, &second.root().lowered));
        assert!(Arc::ptr_eq(
            &second.root().lowered,
            &acquired.root().lowered
        ));
        let before = &acquired.root().lowered;
        let after = &independent.root().lowered;
        assert_ne!(before.source.id(), after.source.id());
        assert_ne!(before.module.nodes.arena(), after.module.nodes.arena());
        for (old, new) in [(first, second), (second, acquired), (acquired, independent)] {
            // Recomputing an equal result would give it a different allocation.
            assert!(ptr::eq(score_body(old), score_body(new)));
            assert!(ptr::eq(old.exports(), new.exports()));
            let id = new
                .exports()
                .function(new.root().lowered.source.module_identity(), "score")
                .unwrap();
            assert_eq!(new.function_definition(id).unwrap().name, "score");
        }
        Ok(())
    }
}
