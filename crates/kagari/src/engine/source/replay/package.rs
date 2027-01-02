//! A staged directory supplies new bytes for the same logical manifest tree.
use super::{ArtifactOptions, CapturedInput, Edit, Origin, Replay, SourceSession, SourceState};
use crate::{
    Error, PackageInput, Result,
    engine::{
        packages::PackageSource,
        source::{
            cache::{Policy, Request},
            discovery::{self, Sources, display_name},
            driver::Driver,
            inputs::CheckedInputs,
        },
        source_providers::SourceProviders,
    },
    error::EmbeddingError,
};
use blake3::Hasher;
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::artifact::AdmissionMode;
use kagari_package::{
    error::PackageError,
    filesystem::FilesystemSources,
    identity::PackageFamily,
    input::InputTree,
    manifest::MANIFEST_NAME,
    modules::{SourceInput, SourceText},
    project::{ProjectDiscovery, ProjectOptions},
    snapshot::{ProgramCapture, ProgramInputs},
};
use kagari_syntax::parser::Parse;
use kagari_types::arithmetic::OverflowPolicy;
use std::{
    borrow::Cow,
    collections::BTreeMap,
    path::{self, Path, PathBuf},
    result::Result as RustResult,
    sync::Arc,
};

pub(super) fn utf8(path: &Path) -> Result<&str> {
    path.to_str()
        .map(display_name)
        .ok_or_else(|| Error::Configuration("non-UTF-8 source path".into()))
}

#[derive(Clone)]
pub(super) struct Location {
    pub(super) directory: PathBuf,
    original: PathBuf,
    options: Arc<ProjectOptions>,
    pub(super) cache: Policy,
}

impl<'a> PackageInput<'a> {
    pub(super) fn acquire(
        self,
        tests: bool,
        cancel: &CancellationToken,
    ) -> Result<(Cow<'a, ProgramInputs>, Origin)> {
        cancel.check()?;
        match self.source {
            PackageSource::Disk(path) => {
                let mut location = Location::project(&path)?;
                if let Some(options) = self.options {
                    location.options = Arc::new(options.clone());
                }
                if tests {
                    Arc::make_mut(&mut location.options).test = true;
                }
                let inputs = location.capture(None, cancel)?;
                Ok((Cow::Owned(inputs), Origin::Package(location)))
            }
            PackageSource::Captured(inputs) => {
                if self.options.is_some() {
                    return Err(Error::Configuration(
                        "project options require a disk input".into(),
                    ));
                }
                Ok((Cow::Borrowed(inputs), Origin::Inputs))
            }
        }
    }
}

impl Location {
    fn project(path: &Path) -> Result<Self> {
        if path.is_dir() {
            Self::new(&path.join(MANIFEST_NAME), None)
        } else {
            Self::new(path, None)
        }
    }

    fn new(manifest: &Path, base: Option<&Self>) -> Result<Self> {
        if manifest
            .file_name()
            .is_none_or(|name| name != MANIFEST_NAME)
        {
            return Err(Error::Configuration(format!("expected {MANIFEST_NAME}")));
        }
        let manifest = path::absolute(manifest)?;
        let directory = manifest
            .parent()
            .expect("absolute manifest path")
            .canonicalize()?;
        let original = base.map_or_else(|| directory.clone(), |base| base.original.clone());
        Ok(Self {
            directory,
            original,
            options: base.map(|base| base.options.clone()).unwrap_or_default(),
            cache: base.map(|base| base.cache.clone()).unwrap_or_default(),
        })
    }

    fn capture(
        &self,
        prior: Option<&CheckedInputs>,
        cancel: &CancellationToken,
    ) -> Result<ProgramInputs> {
        let mut parses = BTreeMap::new();
        if let Some(installed) = prior {
            for parse in installed.source_reuse.physical_parses() {
                cancel.check()?;
                parses.insert(parse.source().name(), parse);
            }
        }
        let tree = Tree {
            parses,
            files: FilesystemSources::new(&self.directory).map_err(EmbeddingError::from)?,
            original: &self.original,
        };
        let project = ProjectDiscovery::load(&tree, "", &self.options, cancel)
            .map_err(EmbeddingError::from)?;
        let mut roots = project.roots.into_values();
        let (Some(root), None) = (roots.next(), roots.next()) else {
            return Err(Error::Configuration(
                "expected one package root, select workspace members explicitly with ProjectInputs"
                    .into(),
            ));
        };
        complete(root, cancel)
    }
}

impl Replay {
    pub(crate) fn inputs(
        &self,
        inputs: &ProgramInputs,
        cancel: &CancellationToken,
    ) -> Result<Edit> {
        if !matches!(self.origin, Origin::Inputs) {
            return Err(Error::Configuration("expected a captured package".into()));
        }
        let prior = self.checked.inputs();
        let previous = prior
            .provenance()
            .ok_or(Error::MissingCompilationContext)?
            .sources();
        if inputs.root().family != previous.root().family {
            return Err(Error::Configuration(
                "captured package changed the selected root".into(),
            ));
        }
        inputs
            .validate_host_revisions(previous, cancel)
            .map_err(EmbeddingError::from)?;
        let session = replay_session(&prior.source_providers, Some(prior))?;
        let analysis = Driver::replay(prior).analyze_package(&session, inputs, cancel)?;
        Ok(Edit::new(analysis, Origin::Inputs))
    }
}

fn replay_session(
    providers: &Arc<SourceProviders>,
    prior: Option<&CheckedInputs>,
) -> Result<SourceSession> {
    let mut session = SourceSession::new(Some("/"), providers.clone())?;
    if let Some(prior) = prior {
        session
            .analysis
            .get_mut()
            .set_semantic_reuse(&prior.semantic_reuse);
    }
    Ok(session)
}

impl SourceState {
    /// Compare with disk provenance before recovering a deferred source view.
    /// Memory-only replacements keep that provenance even after multiple edits.
    pub(crate) fn disk(
        &self,
        manifest: Option<&Path>,
        changed_only: bool,
        overflow: OverflowPolicy,
        cancel: &CancellationToken,
    ) -> Result<Option<Edit>> {
        let (base, previous, providers, prior) = match self {
            Self::Captured(capture) => {
                let CapturedInput::Package { location, inputs } = &capture.input else {
                    return Err(Error::Configuration("expected a disk package".into()));
                };
                (location, inputs.as_ref(), &capture.providers, None)
            }
            Self::Checked(replay) => {
                let Origin::Package(location) = &replay.origin else {
                    return Err(Error::Configuration("expected a disk package".into()));
                };
                let inputs = replay.checked.inputs();
                (
                    location,
                    inputs
                        .provenance()
                        .ok_or(Error::MissingCompilationContext)?,
                    &inputs.source_providers,
                    Some(inputs.as_ref()),
                )
            }
        };
        let location = match manifest {
            Some(path) => Location::new(path, Some(base))?,
            None => base.clone(),
        };
        let inputs = location.capture(prior, cancel)?;
        if inputs.root().family != previous.sources().root().family {
            return Err(Error::Configuration(
                "staged package changed the selected root".into(),
            ));
        }
        if changed_only && inputs.fingerprint() == previous.sources().fingerprint() {
            // Retargeting an in-tree link can change the editable path while
            // preserving every byte in the portable package fingerprint.
            let mut old = Hasher::new();
            let mut new = Hasher::new();
            previous.sources().hash_origins(&mut old, cancel)?;
            inputs.hash_origins(&mut new, cancel)?;
            if old.finalize() == new.finalize() {
                return Ok(None);
            }
        }
        let session = replay_session(providers, prior)?;
        let analysis = prior
            .map_or_else(Driver::default, Driver::replay)
            .analyze_package(&session, &inputs, cancel)?;
        let provenance = analysis
            .inputs()
            .provenance()
            .ok_or(Error::MissingCompilationContext)?;
        // Staging preserves the original logical family, which differs from
        // the family a fresh process would select at the staged directory.
        let cache = if location.directory == location.original {
            Request::open(
                &location.cache,
                &ArtifactOptions::with_policy(overflow, cancel),
                &location.directory,
                &session,
                provenance,
                AdmissionMode::Tooling,
            )?
        } else {
            None
        };
        Ok(Some(Edit {
            analysis,
            origin: Origin::Package(location),
            refresh: cache.filter(Request::needs_refresh),
        }))
    }
}

fn complete(capture: ProgramCapture, cancel: &CancellationToken) -> Result<ProgramInputs> {
    if capture.program.is_none() && capture.errors.is_empty() {
        discovery::validate(capture.discoveries.values().map(AsRef::as_ref), cancel)?;
    }
    Ok(capture.into_complete().map_err(EmbeddingError::from)?)
}

struct Tree<'a> {
    parses: BTreeMap<&'a str, &'a Parse>,
    files: FilesystemSources,
    original: &'a Path,
}

impl SourceInput for Tree<'_> {
    fn previous_parse(&self, origin: &str) -> Option<&Parse> {
        self.parses.get(origin).copied()
    }

    fn read(
        &self,
        path: &str,
        max_bytes: usize,
        cancel: &CancellationToken,
    ) -> RustResult<Option<SourceText>, PackageError> {
        Sources(&self.files).read(path, max_bytes, cancel)
    }
}

impl InputTree for Tree<'_> {
    fn stable_during_capture(&self) -> bool {
        self.files.stable_during_capture()
    }

    fn package_family(&self, key: &str, name: &str) -> RustResult<PackageFamily, PackageError> {
        // Only family identity uses the initial installation path. Keep canonical
        // physical keys and diagnostics tied to the files actually read.
        let invalid = || PackageError::Input {
            origin: key.to_owned(),
            range: None,
            message: "manifest key outside the selected UTF-8 tree".into(),
        };
        let relative = Path::new(key)
            .strip_prefix(self.files.root())
            .map_err(|_| invalid())?;
        let logical = self.original.join(relative);
        self.files
            .package_family(logical.to_str().ok_or_else(invalid)?, name)
    }

    fn directories(
        &self,
        directory: &str,
        max_entries: usize,
        cancel: &CancellationToken,
    ) -> RustResult<Vec<String>, PackageError> {
        self.files.directories(directory, max_entries, cancel)
    }
}
