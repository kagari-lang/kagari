//! One explicit directory supplies exactly two fixed members. Neither file
//! chooses another filesystem path, including for transitive dependencies.

use crate::{
    CliError,
    args::file_path,
    contracts::{self, Binding},
    current_dir, embedding_error,
};
use clap::Args;
use kagari::{
    engine::source::units::{LibraryInputs, LibraryUnit},
    error::EmbeddingError,
};
use kagari_base::{cancellation::CancellationToken, observe};
use kagari_package::storage::link;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

pub(super) const METADATA: &str = "unit.kmeta";
pub(super) const IMPLEMENTATION: &str = "unit.kimpl";

#[derive(Args, Debug, Clone, Default, PartialEq, Eq)]
#[group(id = "libraries", multiple = true)]
pub(super) struct Libraries {
    /// Bind a complete library unit to a direct import alias (repeatable).
    #[arg(long = "extern", value_name = "ALIAS=DIR")]
    direct: Vec<Binding>,

    /// Supply a transitive unit without introducing an import alias (repeatable).
    #[arg(long = "dep-unit", value_name = "DIR", value_parser = file_path())]
    transitive: Vec<PathBuf>,
}

#[derive(Default)]
pub(super) struct Suppliers {
    pub inputs: LibraryInputs,
    pub names: BTreeMap<String, String>,
    pub files: Vec<PathBuf>,
}

impl Libraries {
    pub(super) fn capture(&self, cancel: &CancellationToken) -> Result<Suppliers, CliError> {
        let _stage = observe::span("pairs.capture");
        let direct = self
            .direct
            .iter()
            .map(|binding| (Some(binding.alias.as_str()), &binding.path));
        let transitive = self.transitive.iter().map(|path| (None, path));
        let mut captured = Suppliers::default();
        for (alias, path) in direct.chain(transitive) {
            cancel
                .check()
                .map_err(|_| embedding_error(EmbeddingError::Cancelled))?;
            let directory = directory(path)?;
            let metadata = directory.join(METADATA);
            let implementation = directory.join(IMPLEMENTATION);
            let at = |error: EmbeddingError| match error {
                EmbeddingError::Source { message } => {
                    CliError::message(1, format!("invalid library unit {directory:?}: {message}"))
                }
                other => embedding_error(other),
            };
            let unit = LibraryUnit::from_bytes(
                member(&metadata, cancel)?,
                member(&implementation, cancel)?,
                cancel,
            )
            .map_err(at)?;
            observe::count(
                "pairs.read_bytes",
                unit.metadata().len() + unit.implementation().len(),
            );
            captured
                .names
                .insert(unit.package().as_str().to_owned(), unit.name().to_owned());
            captured.inputs.insert(alias, unit).map_err(at)?;
            captured.files.extend([metadata, implementation]);
        }
        Ok(captured)
    }
}

// As for managed stores, require a stable filesystem during acquisition.
// Check the user route before normalizing components such as "link/..".
fn directory(path: &Path) -> Result<PathBuf, CliError> {
    let path = current_dir()?.join(path);
    for part in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        let metadata = fs::symlink_metadata(part).map_err(|error| {
            CliError::message(1, format!("cannot access library unit {path:?}: {error}"))
        })?;
        if !metadata.is_dir() || link(&metadata) {
            return Err(CliError::message(
                1,
                format!(
                    "expected a library unit directory without links or reparse points at {part:?}"
                ),
            ));
        }
    }
    path.canonicalize().map_err(|error| {
        CliError::message(1, format!("cannot resolve library unit {path:?}: {error}"))
    })
}

fn member(path: &Path, cancel: &CancellationToken) -> Result<Vec<u8>, CliError> {
    let _stage = observe::span("pairs.read");
    let metadata = fs::symlink_metadata(path).map_err(|error| {
        CliError::message(
            1,
            format!("cannot read library unit member {path:?}: {error}"),
        )
    })?;
    if !metadata.is_file() || link(&metadata) {
        return Err(CliError::message(
            1,
            format!(
                "expected a regular library unit member without links or reparse points at {path:?}"
            ),
        ));
    }
    contracts::read(path, isize::MAX as usize, cancel).map_err(|error| {
        if error.is_cancelled() {
            embedding_error(EmbeddingError::Cancelled)
        } else {
            CliError::message(
                1,
                format!("cannot read library unit member {path:?}: {error}"),
            )
        }
    })
}
