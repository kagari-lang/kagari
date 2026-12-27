//! Compile a package and a sequence of portable changes for a separate host.

use super::{
    ArtifactOptions, CheckedModule, SourceSession,
    compilation::Change,
    driver::Driver,
    exports::{compact_error, exact_packages},
    inputs::source_error,
    is_foundation_package,
};
use crate::{
    CompileResult, PackageBytes, engine::packages::PackageBuildInput, error::EmbeddingError,
};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_bytecode::{
    patch::{Authority, Directory, Patch},
    program::contract::Row,
};
use kagari_compiler::source::{admission::Baseline, lower::instances::MirLoweringOptions};
use kagari_exec::ids::FunctionRef;
use kagari_package::snapshot::ProgramInputs;
use std::num::NonZeroUsize;

/// Source and executable baselines for one externally published patch chain.
/// The compiler holds no runtime installation or Rust callbacks.
pub struct PatchCompiler {
    checked: CheckedModule,
    admission: Baseline,
    directory: Directory,
    options: MirLoweringOptions,
}

impl PatchCompiler {
    /// Compile a patchable package and its exact companions, root first.
    /// Returns a compilation error if the closure cannot be delivered with
    /// the same executable graph or lacks the required reload contracts.
    pub fn start(
        session: &SourceSession,
        inputs: &ProgramInputs,
        options: ArtifactOptions,
        jobs: NonZeroUsize,
    ) -> CompileResult<(Self, Vec<PackageBytes>)> {
        let cancel = &options.lowering.cancel;
        let driver = Driver::default().with_jobs(jobs);
        let checked = driver.compile_package(session, inputs, cancel)?;
        let lowered = driver.lower(&checked, &options.lowering)?;
        let admission = lowered
            .compilation
            .baseline(cancel)
            .map_err(CheckedModule::admission_error)?;
        let artifact = lowered.into_artifact(options.retain_source)?;
        let files = exact_packages(&artifact, cancel)?;
        let directory = Directory::new(artifact.program(), cancel)
            .map_err(|error| compact_error("patch directory", error, cancel))?
            .ok_or_else(|| source_error("watch requires a patchable package"))?;
        Ok((
            Self {
                checked,
                admission,
                directory,
                options: options.lowering,
            },
            files,
        ))
    }

    /// Prepare a successor and its patch, or return `None` for unchanged inputs.
    /// Replace the current compiler only after publishing the returned bytes.
    /// Failed checks, incompatible changes and cancellation preserve this base.
    pub fn prepare(
        &self,
        session: &SourceSession,
        inputs: &ProgramInputs,
        cancel: &CancellationToken,
    ) -> CompileResult<Option<(Self, Vec<u8>)>> {
        cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
        let prior = self.checked.inputs();
        if self.checked.module_identity().package() != &inputs.root().family.package_id()
            || prior.source_providers.fingerprint() != session.source_providers.fingerprint()
        {
            return Err(source_error(
                "watch root or providers changed. Restart the host and compiler",
            ));
        }
        let capture = PackageBuildInput::capture(session, inputs, cancel)?;
        if self.checked.package_fingerprint() == Some(capture.fingerprint()) {
            return Ok(None);
        }
        let analysis = Driver::replay(prior).analyze_capture(session, capture, cancel)?;
        let (checked, changes) = analysis.check_update(self.checked.program(), cancel)?;
        let options = MirLoweringOptions {
            cancel: cancel.clone(),
            ..self.options.clone()
        };
        let compilation = checked.admit_change(&self.admission, &changes, &options)?;
        let Change { emitted, next, .. } =
            checked.emit_change(&compilation, &changes, &self.directory, &options)?;
        let bytes = emitted
            .patch
            .encode(self.directory.predecessor(), cancel)
            .map_err(|error| compact_error("patch encoding", error, cancel))?;
        // Decode the bytes the host will see. No extra relationship, lexical,
        // dependency or optional Buffer grants travel with a binary patch.
        let verified = self
            .directory
            .verify_bytes(&bytes, &ScriptOwners(&self.checked), false, cancel)
            .map_err(|error| compact_error("binary patch verification", error, cancel))?;
        let mut directory = self.directory.clone();
        directory
            .commit(verified.extension, cancel)
            .map_err(|error| compact_error("patch successor", error, cancel))?;
        Ok(Some((
            Self {
                checked,
                admission: next,
                directory,
                options,
            },
            bytes,
        )))
    }
}

/// Only script owners of the installed graph can participate. The consuming
/// host still supplies its own writable subset during patch preparation.
struct ScriptOwners<'a>(&'a CheckedModule);

impl Authority for ScriptOwners<'_> {
    fn writable(&self, owner: &ModuleIdentity) -> bool {
        let checked = self.0;
        checked.program().dependencies(owner).is_some()
            && !is_foundation_package(owner.package())
            && !checked
                .inputs()
                .source_providers
                .owns_package(owner.package())
    }

    fn relationship(&self, _: &Patch, _: Row) -> bool {
        false
    }

    fn lexical(&self, _: &Patch, _: Row, _: &[FunctionRef]) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ArtifactInput, Engine, Error, Executable, Result};
    use kagari_bytecode::artifact::CompactArtifactError;
    use kagari_package::{modules::VirtualSources, project::ProjectInputs};
    use std::collections::HashSet;

    #[test]
    fn only_the_host_can_authorize_a_watched_dependency_edit() -> Result<()> {
        let cancel = CancellationToken::default();
        let graph = |id: &str, rules: &str| {
            let source = VirtualSources::new([
                ("Kagari.toml".into(), "[package]\nname='combat'\nversion='1.0.0'\n[dependencies]\nrules={path='rules'}".into()),
                ("src/lib.kgr".into(), include_str!("../../../tests/fixtures/sdk/graph/combat/src/lib.kgr").into()),
                ("rules/Kagari.toml".into(), include_str!("../../../tests/fixtures/sdk/graph/rules/Kagari.toml").into()),
                ("rules/src/lib.kgr".into(), rules.into()),
            ], &cancel).unwrap().with_source_id(id).unwrap();
            let project = ProjectInputs::load(&source, "", &Default::default(), &cancel).unwrap();
            project.programs().values().next().unwrap().clone()
        };
        let initial = include_str!("../../../tests/fixtures/sdk/graph/rules/src/lib.kgr");
        let inputs = graph("watch", initial);
        let engine = Engine::builder().require_patch_support().build()?;
        let session = engine.source_session(Some("/"))?;
        let (compiler, files) = PatchCompiler::start(
            &session,
            &inputs,
            ArtifactOptions::default(),
            NonZeroUsize::MIN,
        )?;
        let [root, rules] = files.as_slice() else {
            panic!("missing split package")
        };
        let program = engine
            .load(ArtifactInput::bytes(&root.bytes).with_dependencies(&[&rules.bytes]))?
            .into_shared();
        let points = program.bind::<(), i32>("points")?;
        let mut actor = program.actor();
        assert_eq!(actor.call(points, ())?, 20);
        let session = session.new_session();
        assert!(compiler.prepare(&session, &inputs, &cancel)?.is_none());
        let other = Engine::builder()
            .module("game", |m| m.func("points", || 0_i32))?
            .build()?
            .source_session(Some("/"))?;
        for result in [
            compiler.prepare(&other, &inputs, &cancel),
            compiler.prepare(&session, &graph("foreign", initial), &cancel),
        ] {
            assert!(
                matches!(result, Err(EmbeddingError::Source { message }) if message.contains("watch root or providers"))
            );
        }
        let edited = graph(
            "watch",
            include_str!("../../../tests/fixtures/sdk/rules-v2.kgr"),
        );
        let (_, bytes) = compiler.prepare(&session, &edited, &cancel)?.unwrap();
        assert!(matches!(
            program.prepare_patch(&bytes, &HashSet::new(), &cancel),
            Err(Error::Artifact(error)) if matches!(*error, CompactArtifactError::Verification(_))
        ));
        let dependency = inputs
            .packages()
            .keys()
            .find(|package| package.family.name() == "rules")
            .unwrap();
        let owners = HashSet::from([ModuleIdentity::root(dependency.family.package_id())]);
        program.publish(program.prepare_patch(&bytes, &owners, &cancel)?)?;
        assert_eq!(actor.call(points, ())?, 21);
        Ok(())
    }
}
