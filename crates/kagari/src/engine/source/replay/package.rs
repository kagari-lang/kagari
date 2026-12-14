//! A staged directory supplies new bytes for the same logical manifest tree.
use super::{Candidate, Origin, SourceSession};
use crate::{Error, Result, error::EmbeddingError};
use kagari_base::cancellation::CancellationToken;
use kagari_package::{
    error::PackageError,
    filesystem::FilesystemSources,
    identity::PackageFamily,
    input::InputTree,
    manifest::MANIFEST_NAME,
    modules::{SourceInput, SourceText},
    project::ProjectInputs,
};
use std::path::{self, Path, PathBuf};
use std::result::Result as RustResult;

pub(super) fn utf8(path: &Path) -> Result<&str> {
    path.to_str()
        .map(display_name)
        .ok_or_else(|| Error::Configuration("non-UTF-8 source path".into()))
}

// Keep canonical keys for identity. The source database accepts ordinary
// drive paths, while Windows canonicalization returns verbatim paths.
fn display_name(path: &str) -> &str {
    #[cfg(windows)]
    if let Some(drive) = path.strip_prefix(r"\\?\")
        && drive.as_bytes().get(1) == Some(&b':')
    {
        return drive;
    }
    path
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
        cancel: &CancellationToken,
    ) -> Result<Candidate> {
        let tree = Tree {
            files: FilesystemSources::new(&self.directory).map_err(EmbeddingError::from)?,
            original: &self.original,
        };
        let project = ProjectInputs::load(&tree, "", &Default::default(), cancel)
            .map_err(EmbeddingError::from)?;
        let mut roots = project.programs().values();
        let root=roots.next().filter(|_|roots.next().is_none()).ok_or_else(||Error::Configuration("expected one package root, select workspace members explicitly with ProjectInputs".into()))?;
        Ok(Candidate(
            session.compile_package(root, cancel)?,
            Origin::Package(self),
        ))
    }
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
        let mut file = self.files.read(path, max_bytes, cancel)?;
        if let Some(file) = &mut file {
            file.origin = display_name(&file.origin).to_owned();
        }
        Ok(file)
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
