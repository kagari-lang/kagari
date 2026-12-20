//! A staged directory supplies new bytes for the same logical manifest tree.
use super::{Edit, Origin, SourceSession};
use crate::{
    Error, Result,
    engine::source::{
        discovery::{self, Sources, display_name},
        driver::Driver,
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
use std::{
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
        driver: Driver<'_>,
        cancel: &CancellationToken,
    ) -> Result<Edit> {
        let tree = Tree {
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
        let inputs = complete(root, cancel)?;
        Ok(Edit(
            driver.analyze_package(session, &inputs, cancel)?,
            Origin::Package(self),
        ))
    }
}

fn complete(capture: ProgramCapture, cancel: &CancellationToken) -> Result<ProgramInputs> {
    if capture.program.is_none() && capture.errors.is_empty() {
        discovery::validate(capture.discoveries.values(), cancel)?;
    }
    Ok(capture.into_complete().map_err(EmbeddingError::from)?)
}

struct Tree<'a> {
    files: FilesystemSources,
    original: &'a Path,
}

impl SourceInput for Tree<'_> {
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
