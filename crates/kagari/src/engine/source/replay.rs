//! Short-lived checking sessions and immutable inputs for the next publication.
mod package;
mod patch;
use super::{
    ArtifactOptions, CheckedModule, SourceSession,
    analysis::SourceAnalysis,
    cache::Request,
    driver::Driver,
    exports,
    inputs::{CheckedInputs, SourceEdit, copy_source_text, source_error},
};
use crate::{
    Engine, Error, Program, Result,
    engine::{input::read_bounded, packages::PackageBuildInput, source_providers::SourceProviders},
    module,
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::artifact::{CompactArtifact, PackageBytes};
use kagari_compiler::source::admission::Baseline;
use kagari_sema::{db::ProjectView, program::CheckedProgram};
use kagari_source::source::{MAX_SOURCE_DOCUMENT_BYTES, SourceFile};
use kagari_types::arithmetic::OverflowPolicy;
use package::Location;
use std::{
    num::NonZeroUsize,
    path::{self, Path},
    sync::Arc,
};

#[derive(Clone)]
enum Origin {
    Loose(String),
    Package(Location),
}

/// Source authority follows one installed revision. Only a hit from the
/// captured package request can defer checking until the first edit.
#[derive(Clone)]
pub(crate) enum SourceState {
    Checked(Arc<Replay>),
    Captured(Arc<Capture>),
}

pub(crate) struct Capture {
    location: Location,
    inputs: PackageBuildInput,
    providers: Arc<SourceProviders>,
}

impl SourceState {
    pub(crate) fn checked(replay: Replay) -> Self {
        Self::Checked(Arc::new(replay))
    }
}

impl Capture {
    pub(crate) fn recover(&self, cancel: &CancellationToken) -> Result<Arc<Replay>> {
        let session = SourceSession::new(Some("/"), self.providers.clone())?;
        let analysis = Driver::default().analyze_capture(&session, self.inputs.clone(), cancel)?;
        let mut candidate = Edit(analysis, Origin::Package(self.location.clone())).check(cancel)?;
        candidate.2 = candidate.2.into_edit_base(cancel)?;
        let admission = candidate
            .0
            .compilation_input(NonZeroUsize::MIN, cancel)?
            .baseline(cancel)
            .map_err(CheckedModule::admission_error)?;
        Ok(Arc::new(candidate.installed(admission)))
    }
}

pub(crate) struct Replay {
    inputs: Arc<CheckedInputs>,
    origin: Origin,
    program: CheckedProgram,
    snapshot: ProjectView,
    admission: Baseline,
}

pub(crate) struct Edit(SourceAnalysis, Origin);

impl Edit {
    fn check(self, cancel: &CancellationToken) -> Result<Candidate> {
        Ok(Candidate(self.0.check(cancel)?, self.1, self.0.snapshot))
    }
}

struct Candidate(CheckedModule, Origin, ProjectView);

impl Engine {
    /// Open an independent analysis session with this engine's provider profile.
    pub fn source_session(&self, root: Option<&str>) -> Result<SourceSession> {
        Ok(SourceSession::new(root, self.0.providers.clone())?)
    }

    fn loose(&self, name: &str, text: String, cancel: &CancellationToken) -> Result<Candidate> {
        cancel.check()?;
        let analysis = self
            .source_session(Some("/"))?
            .analyze_source(SourceFile::new(name, text), cancel)?;
        let checked = analysis.check(cancel)?;
        let origin = Origin::Loose(checked.source_name.clone());
        Ok(Candidate(checked, origin, analysis.snapshot))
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
        self.loose(
            "memory:///main.kgr",
            copy_source_text(text, cancel)?,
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
        let analysis = session.analyze_source(
            SourceFile::new(name, copy_source_text(text, cancel)?),
            cancel,
        )?;
        let checked = analysis.check(cancel)?;
        let origin = Origin::Loose(checked.source_name.clone());
        Candidate(checked, origin, analysis.snapshot).install(self, None, cancel)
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
        cancel.check()?;
        let path = path::absolute(path)?;
        let text = String::from_utf8(read_bounded(&path, MAX_SOURCE_DOCUMENT_BYTES, cancel)?)
            .map_err(|e| Error::Configuration(e.to_string()))?;
        self.loose(package::utf8(&path)?, text, cancel)?
            .install(self, None, cancel)
    }

    /// Compile one selected package and its dependencies from a directory
    /// or its `Kagari.toml`. Explicitly configured disk reuse preserves source updates.
    pub fn compile_package(&self, path: impl AsRef<Path>) -> Result<Program> {
        self.compile_package_with_cancel(path, &CancellationToken::default())
    }

    /// Acquire exactly one root under the manifest directory and link it.
    pub fn compile_package_with_cancel(
        &self,
        path: impl AsRef<Path>,
        cancel: &CancellationToken,
    ) -> Result<Program> {
        cancel.check()?;
        let location = Location::project(path.as_ref())?;
        let session = self.source_session(Some("/"))?;
        let inputs =
            PackageBuildInput::capture(&session, &location.capture(None, cancel)?, cancel)?;
        let mut cache = Request::open(self, &location.directory, &session, &inputs, cancel)?;
        if let Some(verified) = cache.as_mut().and_then(|entry| entry.load(cancel)) {
            let inner = self.0.engine.link(verified, cancel)?;
            return Ok(Program {
                inner,
                limits: self.0.limits,
                replay: Some(SourceState::Captured(Arc::new(Capture {
                    location,
                    inputs,
                    providers: session.source_providers,
                }))),
            });
        }
        cancel.check()?;
        let analysis = Driver::default().analyze_capture(&session, inputs, cancel)?;
        Edit(analysis, Origin::Package(location))
            .check(cancel)?
            .install(self, cache, cancel)
    }

    fn project(&self, manifest: &Path, cancel: &CancellationToken) -> Result<Candidate> {
        cancel.check()?;
        let location = Location::new(manifest, None)?;
        location
            .acquire(&self.source_session(Some("/"))?, None, cancel)?
            .check(cancel)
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
            .artifact(self.0.overflow, cancel)?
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
            .artifact(self.0.overflow, cancel)?
            .to_application_bytes(cancel)?)
    }

    /// Export each package selected by one manifest root, with the root first.
    /// Supply the remaining package bytes explicitly when loading that root.
    pub fn export_package(&self, manifest: impl AsRef<Path>) -> Result<Vec<PackageBytes>> {
        self.export_package_with_cancel(manifest, &CancellationToken::default())
    }

    /// Acquire and emit the selected package graph under one cancellation token.
    pub fn export_package_with_cancel(
        &self,
        manifest: impl AsRef<Path>,
        cancel: &CancellationToken,
    ) -> Result<Vec<PackageBytes>> {
        Ok(self
            .project(manifest.as_ref(), cancel)?
            .artifact(self.0.overflow, cancel)?
            .to_packages(cancel)?)
    }

    /// Pack one runnable manifest root and its script dependencies into an application.
    pub fn export_app(&self, manifest: impl AsRef<Path>) -> Result<Vec<u8>> {
        self.export_app_with_cancel(manifest, &CancellationToken::default())
    }

    /// Acquire, check and pack an application with cooperative cancellation.
    pub fn export_app_with_cancel(
        &self,
        manifest: impl AsRef<Path>,
        cancel: &CancellationToken,
    ) -> Result<Vec<u8>> {
        Ok(self
            .project(manifest.as_ref(), cancel)?
            .artifact(self.0.overflow, cancel)?
            .to_application_bytes(cancel)?)
    }
}

impl Candidate {
    fn artifact(
        self,
        overflow: OverflowPolicy,
        cancel: &CancellationToken,
    ) -> Result<CompactArtifact> {
        drop(self.2);
        Ok(exports::export(
            &self.0,
            ArtifactOptions::with_policy(overflow, cancel),
        )?)
    }
}

impl Replay {
    fn edited(
        &self,
        edits: impl IntoIterator<Item = SourceEdit>,
        cancel: &CancellationToken,
    ) -> Result<Edit> {
        let analysis = self
            .inputs
            .with_edits(edits, cancel)?
            .analyze_after(Some(&self.snapshot), cancel)?;
        Ok(Edit(analysis, self.origin.clone()))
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
        let mut slots = self.inputs.replacement_slots(cancel);
        for (path, text) in edits {
            cancel.check()?;
            if slots.next().transpose()?.is_none() {
                return Err(
                    source_error("more replacements than editable physical documents").into(),
                );
            }
            let text = text.as_ref();
            let name = match &self.origin {
                Origin::Loose(_) => path.as_ref().to_owned(),
                Origin::Package(location) => location.directory.join(path),
            };
            batch.push(SourceEdit::Replace {
                name: package::utf8(&name)?.to_owned(),
                text: copy_source_text(text, cancel)?,
            });
        }
        self.edited(batch, cancel)
    }

    pub(crate) fn package(
        &self,
        manifest: Option<&Path>,
        cancel: &CancellationToken,
    ) -> Result<Edit> {
        let Origin::Package(base) = &self.origin else {
            return Err(Error::Configuration("expected a package".into()));
        };
        let location = match manifest {
            Some(path) => Location::new(path, Some(base))?,
            None => base.clone(),
        };
        let mut session = SourceSession::new(Some("/"), self.inputs.source_providers.clone())?;
        session
            .analysis
            .get_mut()
            .set_semantic_reuse(&self.inputs.semantic_reuse);
        let candidate = location.acquire(&session, Some(&self.inputs), cancel)?;
        if candidate.0.inputs().root() != self.inputs.root() {
            return Err(Error::Configuration(
                "staged package changed the selected root".into(),
            ));
        }
        Ok(candidate)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{error::EmbeddingError, program::Executable};
    use kagari_hir::hir::ids::BodyOwner;
    use kagari_sema::{program::CheckedProgram, typeck::table::BodyCheckResult};
    use std::{env, fs, process::Command, ptr, thread};

    #[test]
    fn split_cache_across_processes() -> Result<()> {
        const CHILD: &str = "KAGARI_TEST_CHILD_CACHE_ID";
        let workspace = Path::new(env!("CARGO_MANIFEST_DIR"));
        let graph = workspace.join("tests/fixtures/sdk/graph");
        let child = env::var(CHILD).ok().and_then(|id| id.parse::<u64>().ok());
        let id = child.unwrap_or_else(|| fastrand::u64(..));
        let cache = workspace
            .ancestors()
            .nth(2)
            .unwrap()
            .join("target")
            .join(format!("sdk-hit-{id}"));
        let engine = Engine::builder().with_compile_cache_dir(&cache).build()?;
        if child.is_some() {
            let warm = engine.compile_package(&graph)?;
            assert!(matches!(warm.replay, Some(SourceState::Captured(_))));
            let score = warm.bind::<(), i32>("score")?;
            assert_eq!(warm.actor().call(score, ())?, 42);
            return Ok(());
        }
        let stopped = CancellationToken::default();
        stopped.cancel();
        assert!(matches!(
            engine.compile_package_with_cancel(&graph, &stopped),
            Err(Error::Cancelled)
        ));
        assert!(!cache.exists());
        let cold = engine.compile_package(graph.join("Kagari.toml"))?;
        assert!(matches!(cold.replay, Some(SourceState::Checked(_))));
        assert!(
            Command::new(env::current_exe()?)
                .args(["--exact", thread::current().name().unwrap()])
                .env(CHILD, id.to_string())
                .status()?
                .success()
        );
        let wrapping = Engine::builder()
            .with_compile_cache_dir(&cache)
            .with_overflow_checks(false)
            .build()?
            .compile_package(&graph)?;
        assert!(!wrapping.overflow_checks());
        assert!(matches!(wrapping.replay, Some(SourceState::Checked(_))));
        fs::remove_dir_all(cache)?;
        Ok(())
    }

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
        let runtime = initial.inner.into_shared();
        let mut actor = runtime.runtime(Default::default());
        let policy = runtime.overflow_policy();
        let Some(SourceState::Checked(first)) = initial.replay else {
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
        let file = edit.0.snapshot().physical_sources().edited_file().unwrap();
        let location =
            |snapshot: &ProjectView| snapshot.physical_sources().file(file).unwrap().revision();
        assert_ne!(location(&first.snapshot), location(edit.0.snapshot()));
        assert_ne!(location(other.0.snapshot()), location(edit.0.snapshot()));
        let (update, second) = first.prepare_change(edit, runtime.patch_base(), policy, &cancel)?;
        runtime.publish(update)?;
        assert_eq!(actor.call(score, ())?, 43);
        let edit = second.package(None, &cancel)?;
        let (update, acquired) =
            second.prepare_change(edit, runtime.patch_base(), policy, &cancel)?;
        runtime.publish(update)?;
        assert_eq!(actor.call(score, ())?, 42);
        // A separately captured edit still exercises cross-arena body reuse.
        let mut session = engine.source_session(Some("/"))?;
        session
            .analysis
            .get_mut()
            .set_semantic_reuse(&acquired.inputs.semantic_reuse);
        let fresh = Location::new(&manifest, None)?.acquire(&session, None, &cancel)?;
        let (_, independent) =
            acquired.prepare_change(fresh, runtime.patch_base(), policy, &cancel)?;
        let first = &first.program;
        let second = &second.program;
        let acquired = &acquired.program;
        let independent = &independent.program;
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
