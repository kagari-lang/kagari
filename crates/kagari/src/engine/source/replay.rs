//! Short-lived checking sessions and immutable inputs for the next publication.
mod package;
use super::{
    ArtifactOptions, CheckedModule, SourceSession, exports,
    inputs::{CheckedInputs, SourceEdit, SourceTextBudget, copy_source_text, source_error},
};
use crate::{Engine, Error, Program, Result, engine::input::read_bounded, module};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    artifact::{CompactArtifact, PackageBytes},
    verify::VerifiedCompactProgram,
};
use kagari_exec::{
    exec_types::named::NamedDeclaration, source::MAX_SOURCE_BYTES, updates::DemandEnvelope,
};
use kagari_source::source::SourceFile;
use kagari_types::arithmetic::OverflowPolicy;
use package::Location;
use std::{
    path::{self, Path},
    sync::Arc,
};

#[derive(Clone)]
enum Origin {
    Loose(String),
    Package(Location),
}

pub(crate) struct Replay {
    inputs: Arc<CheckedInputs>,
    origin: Origin,
}

pub(crate) struct Candidate(CheckedModule, Origin);

impl Engine {
    /// Open an independent analysis session with this engine's provider profile.
    pub fn source_session(&self, root: Option<&str>) -> Result<SourceSession> {
        Ok(SourceSession::new(root, self.0.providers.clone())?)
    }

    fn loose(&self, name: &str, text: String, cancel: &CancellationToken) -> Result<Candidate> {
        cancel.check()?;
        let checked = self
            .source_session(Some("/"))?
            .analyze_source(SourceFile::new(name, text), cancel)?
            .check(cancel)?;
        let origin = Origin::Loose(checked.source_name.clone());
        Ok(Candidate(checked, origin))
    }

    fn link_source(&self, candidate: Candidate, cancel: &CancellationToken) -> Result<Program> {
        let verified = exports::prepare(
            &candidate.0,
            &ArtifactOptions::with_policy(self.0.overflow, cancel).lowering,
        )?;
        let inner = self.0.engine.link(verified, cancel)?;
        Ok(Program {
            inner,
            limits: self.0.limits,
            replay: Some(candidate.capture()),
        })
    }

    /// Check and link a single in-memory document.
    pub fn compile(&self, text: &str) -> Result<Program> {
        self.compile_with_cancel(text, &CancellationToken::default())
    }

    /// Compile one document using the supplied cancellation token throughout.
    pub fn compile_with_cancel(&self, text: &str, cancel: &CancellationToken) -> Result<Program> {
        self.link_source(self.document(text, cancel)?, cancel)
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
        let checked = session
            .analyze_source(
                SourceFile::new(name, copy_source_text(text, cancel)?),
                cancel,
            )?
            .check(cancel)?;
        let origin = Origin::Loose(checked.source_name.clone());
        self.link_source(Candidate(checked, origin), cancel)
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
        let text = String::from_utf8(read_bounded(&path, MAX_SOURCE_BYTES, cancel)?)
            .map_err(|e| Error::Configuration(e.to_string()))?;
        self.link_source(self.loose(package::utf8(&path)?, text, cancel)?, cancel)
    }

    /// Compile the selected manifest and its dependency closure.
    pub fn compile_package(&self, manifest: impl AsRef<Path>) -> Result<Program> {
        self.compile_package_with_cancel(manifest, &CancellationToken::default())
    }

    /// Acquire exactly one root under the manifest directory and link it.
    pub fn compile_package_with_cancel(
        &self,
        manifest: impl AsRef<Path>,
        cancel: &CancellationToken,
    ) -> Result<Program> {
        self.link_source(self.project(manifest.as_ref(), cancel)?, cancel)
    }

    fn project(&self, manifest: &Path, cancel: &CancellationToken) -> Result<Candidate> {
        cancel.check()?;
        let location = Location::new(manifest, None)?;
        location.acquire(&self.source_session(Some("/"))?, cancel)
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
        Ok(exports::export(
            &self.0,
            ArtifactOptions::with_policy(overflow, cancel),
        )?)
    }

    fn capture(self) -> Replay {
        Replay {
            inputs: self.0.inputs().clone(),
            origin: self.1,
        }
    }

    pub(crate) fn prepare(
        self,
        demands: &DemandEnvelope,
        headers: &[NamedDeclaration],
        overflow: OverflowPolicy,
        cancel: &CancellationToken,
    ) -> Result<(VerifiedCompactProgram, Replay)> {
        let product = exports::prepare_retained(
            &self.0,
            &ArtifactOptions::with_policy(overflow, cancel).lowering,
            demands,
            headers,
        )?;
        Ok((product, self.capture()))
    }
}

impl Replay {
    fn edited(&self, edits: &[SourceEdit], cancel: &CancellationToken) -> Result<Candidate> {
        let checked = self.inputs.with_edits(edits, cancel)?.recheck(cancel)?;
        Ok(Candidate(checked, self.origin.clone()))
    }

    pub(crate) fn replace(&self, text: &str, cancel: &CancellationToken) -> Result<Candidate> {
        let Origin::Loose(name) = &self.origin else {
            return Err(Error::Configuration("expected a loose document".into()));
        };
        self.edited(
            &[SourceEdit::Replace {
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
    ) -> Result<Candidate> {
        let mut batch = Vec::new();
        let mut budget = SourceTextBudget::default();
        let count = self.inputs.editable_count();
        for (path, text) in edits {
            cancel.check()?;
            if batch.len() == count {
                return Err(
                    source_error("more replacements than editable physical documents").into(),
                );
            }
            let text = text.as_ref();
            budget.add_document(text.len())?;
            let name = match &self.origin {
                Origin::Loose(_) => path.as_ref().to_owned(),
                Origin::Package(location) => location.directory.join(path),
            };
            batch.push(SourceEdit::Replace {
                name: package::utf8(&name)?.to_owned(),
                text: copy_source_text(text, cancel)?,
            });
        }
        self.edited(&batch, cancel)
    }

    pub(crate) fn package(
        &self,
        manifest: Option<&Path>,
        cancel: &CancellationToken,
    ) -> Result<Candidate> {
        let Origin::Package(base) = &self.origin else {
            return Err(Error::Configuration("expected a package".into()));
        };
        let location = match manifest {
            Some(path) => Location::new(path, Some(base))?,
            None => base.clone(),
        };
        let mut session =
            SourceSession::new(Some("/"), self.inputs.source_providers.providers.clone())?;
        session
            .analysis
            .get_mut()
            .set_semantic_reuse(&self.inputs.semantic_reuse);
        let candidate = location.acquire(&session, cancel)?;
        if candidate.0.module_identity() != self.inputs.root() {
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
    use crate::program::Executable;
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
        let initial = engine.project(&manifest, &cancel)?;
        let first = initial.0.program().clone();
        let edited = initial.capture().files(
            [("combat/src/lib.kgr", combat.replace("19", "20"))],
            &cancel,
        )?;
        let second = edited.0.program().clone();
        let changed = engine.link_source(edited, &cancel)?;
        assert_eq!(
            changed
                .actor()
                .call(changed.bind::<(), i32>("score")?, ())?,
            43
        );
        let acquired = changed.replay.as_ref().unwrap().package(None, &cancel)?;
        for (old, new) in [(&first, &second), (&second, acquired.0.program())] {
            let before = &old.root().lowered;
            let after = &new.root().lowered;
            assert_ne!(before.source.id(), after.source.id());
            assert_ne!(before.module.nodes.arena(), after.module.nodes.arena());
            // Recomputing an equal result would give it a different allocation.
            assert!(ptr::eq(score_body(old), score_body(new)));
        }
        let restored = engine.link_source(acquired, &cancel)?;
        assert_eq!(
            restored
                .actor()
                .call(restored.bind::<(), i32>("score")?, ())?,
            42
        );
        Ok(())
    }
}
