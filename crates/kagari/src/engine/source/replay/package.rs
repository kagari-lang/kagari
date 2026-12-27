//! A staged directory supplies new bytes for the same logical manifest tree.
use super::{Edit, Origin, SourceSession};
use crate::{
    Error, Result,
    engine::source::{
        discovery::{self, Sources, display_name},
        driver::Driver,
        inputs::CheckedInputs,
    },
    error::EmbeddingError,
};
use kagari_base::cancellation::CancellationToken;
use kagari_package::{
    error::PackageError,
    filesystem::FilesystemSources,
    identity::PackageFamily,
    input::InputTree,
    manifest::MANIFEST_NAME,
    modules::{SourceInput, SourceText},
    project::ProjectDiscovery,
    snapshot::{ProgramCapture, ProgramInputs},
};
use kagari_syntax::parser::Parse;
use std::{
    collections::BTreeMap,
    path::{self, Path, PathBuf},
    result::Result as RustResult,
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
}

impl Location {
    pub(super) fn project(path: &Path) -> Result<Self> {
        if path.is_dir() {
            Self::new(&path.join(MANIFEST_NAME), None)
        } else {
            Self::new(path, None)
        }
    }

    pub(super) fn new(manifest: &Path, base: Option<&Self>) -> Result<Self> {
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
        })
    }

    pub(super) fn acquire(
        self,
        session: &SourceSession,
        prior: Option<&CheckedInputs>,
        cancel: &CancellationToken,
    ) -> Result<Edit> {
        let inputs = self.capture(prior, cancel)?;
        Ok(Edit(
            prior
                .map_or_else(Driver::default, Driver::replay)
                .analyze_package(session, &inputs, cancel)?,
            Origin::Package(self),
        ))
    }

    pub(super) fn capture(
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
        let project = ProjectDiscovery::load(&tree, "", &Default::default(), cancel)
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
