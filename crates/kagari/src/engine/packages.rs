//! Immutable build-input snapshots and selected-root invalidation, without publication.

use crate::{CompileResult, engine::source::SourceSession, error::EmbeddingError};
use kagari_base::cancellation::CancellationToken;
use kagari_package::{
    identity::PackageFamily,
    project::{ProjectInputs, ProjectOptions},
    snapshot::ProgramInputs,
};
use kagari_sema::analysis::inputs::AnalysisInputs;
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
};

/// One disk acquisition request or a complete, immutable package capture.
#[derive(Clone, Debug)]
pub struct PackageInput<'a> {
    pub(super) source: PackageSource<'a>,
    pub(super) options: Option<&'a ProjectOptions>,
}

#[derive(Clone, Debug)]
pub(super) enum PackageSource<'a> {
    Disk(Cow<'a, Path>),
    Captured(&'a ProgramInputs),
}

impl<'a> PackageInput<'a> {
    /// Select a directory or Kagari.toml with default acquisition options.
    pub fn disk(path: impl AsRef<Path>) -> Self {
        path.as_ref().to_owned().into()
    }

    /// Configure disk acquisition. Captured inputs reject acquisition options.
    pub fn with_options(mut self, options: &'a ProjectOptions) -> Self {
        self.options = Some(options);
        self
    }

    /// Use an existing root without filesystem discovery or disk caching.
    pub fn captured(inputs: &'a ProgramInputs) -> Self {
        Self {
            source: PackageSource::Captured(inputs),
            options: None,
        }
    }
}

impl<'a, P: AsRef<Path> + ?Sized> From<&'a P> for PackageInput<'a> {
    fn from(path: &'a P) -> Self {
        Self {
            source: PackageSource::Disk(Cow::Borrowed(path.as_ref())),
            options: None,
        }
    }
}

impl From<PathBuf> for PackageInput<'_> {
    fn from(path: PathBuf) -> Self {
        Self {
            source: PackageSource::Disk(Cow::Owned(path)),
            options: None,
        }
    }
}

/// Captured sources and the compilation environment expected for one Program.
/// This is input identity, not successful source checking or executable evidence.
#[derive(Debug, Clone)]
pub struct PackageBuildInput {
    source: ProgramInputs,
    fingerprint: String,
    environment: Arc<AnalysisInputs>,
}

impl PackageBuildInput {
    pub(super) fn require_normal(source: &ProgramInputs) -> CompileResult<()> {
        if source.is_test() {
            return Err(EmbeddingError::Source {
                message: "a test root requires test suite preparation".into(),
            });
        }
        Ok(())
    }

    pub(super) fn capture(
        session: &SourceSession,
        source: &ProgramInputs,
        cancel: &CancellationToken,
    ) -> CompileResult<Self> {
        Self::require_normal(source)?;
        Ok(Self {
            fingerprint: session.package_fingerprint(source, cancel)?,
            source: source.clone(),
            environment: session.analysis_inputs(),
        })
    }

    /// Declaration-only environment captured alongside this package input identity.
    pub fn environment(&self) -> &Arc<AnalysisInputs> {
        &self.environment
    }

    pub fn sources(&self) -> &ProgramInputs {
        &self.source
    }

    /// Complete source/provider/query identity; output options and bytes remain separate.
    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }
}

/// Compiler inputs for the selected roots of one captured project.
///
/// Each root's fingerprint contains its full transitive source closure and importer
/// aliases. Comparing snapshots propagates dependency changes to all selected
/// dependent roots, including changes hidden by unchanged signatures (generic bodies,
/// constants and ordinary implementations). This uses the immutable closure keys;
/// there is no second mutable reverse-dependency cache to keep synchronized.
///
/// A host associates these root families with its own installations. Multiple
/// installations of a family still have independent generations. This type never
/// compiles, loads, unloads or publishes them, and grants no multi-Program atomicity.
#[derive(Debug, Clone)]
pub struct PackageBuildSet {
    programs: BTreeMap<PackageFamily, PackageBuildInput>,
}

/// Selected root families requiring work relative to an earlier input snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageChanges {
    /// New or changed roots in the current snapshot, with exact inputs in `programs()`.
    pub rebuild: BTreeSet<PackageFamily>,
    /// Previously selected families absent now. No installation is automatically unloaded.
    pub removed: BTreeSet<PackageFamily>,
}

impl PackageBuildSet {
    /// Captures the source session's provider/settings identity for every selected Program.
    ///
    /// Returns cancellation or malformed provider inputs. Does not check source
    /// bodies. Keep the session environment unchanged while compiling candidates;
    /// each `CheckedModule::package_fingerprint` records what was actually checked.
    /// Only advance a host's installed baseline after its explicit reload/publication
    /// succeeds; failures leave existing installed generations usable.
    pub fn capture(
        session: &SourceSession,
        project: &ProjectInputs,
        cancel: &CancellationToken,
    ) -> CompileResult<Self> {
        let mut programs = BTreeMap::new();
        for source in project.programs().values() {
            let input = PackageBuildInput::capture(session, source, cancel)?;
            if programs
                .insert(source.root().family.clone(), input)
                .is_some()
            {
                return Err(EmbeddingError::Source {
                    message: "duplicate selected root family".into(),
                });
            }
        }
        if cancel.check().is_err() {
            return Err(EmbeddingError::Cancelled);
        }
        Ok(Self { programs })
    }

    pub fn programs(&self) -> &BTreeMap<PackageFamily, PackageBuildInput> {
        &self.programs
    }

    /// Compares exact closures/provider settings; an unchanged sibling never adds imports.
    /// Selection changes are distinguished from rebuilding a still-selected family.
    pub fn changes_since(&self, previous: &Self) -> PackageChanges {
        PackageChanges {
            rebuild: self
                .programs
                .iter()
                .filter(|(family, input)| {
                    previous
                        .programs
                        .get(*family)
                        .is_none_or(|old| old.fingerprint != input.fingerprint)
                })
                .map(|(family, _)| family.clone())
                .collect(),
            removed: previous
                .programs
                .keys()
                .filter(|family| !self.programs.contains_key(*family))
                .cloned()
                .collect(),
        }
    }
}
