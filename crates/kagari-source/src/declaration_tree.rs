//! Filesystem exchange for independently produced Host declarations.
//!
//! The owner `acme-game::api` is stored at `acme-game/api.kgr`. Components use
//! lowercase ASCII letters, digits, `-`, `_`, and lowercase percent-escaped UTF-8
//! bytes. A Windows device name must also escape its first byte.
//!
//! The export directory is dedicated to this protocol. Only canonical `.kgr` paths
//! and their directories are accepted. Readers may observe a rebuild in progress.
//! The caller must ensure exclusive write access to the tree and its path.

mod codec;
mod filesystem;
pub mod profile;
#[cfg(test)]
mod tests;

use self::{
    codec::{MAX_COMPONENT_BYTES, SUFFIX, decode, relative_path},
    filesystem::{directory_exists, entry_kind, exact_path, rebuild, root_path, source_path},
};
use crate::source_database::CapturedSource;
use kagari_base::identity::{MAX_IDENTITY_PATH_SEGMENTS, ModuleIdentity, ModuleIdentityError};
use std::{
    collections::{BTreeMap, btree_map::Entry},
    fs, io,
    path::{Path, PathBuf},
};
use thiserror::Error;

/// Default declaration export directory, relative to the project configuration.
pub const DEFAULT_DIRECTORY: &str = "target/kagari/declarations";

/// Inspect a candidate on a local discovery route without following links or
/// Windows reparse points. Inspect parents before their children.
pub fn inspect_entry(path: &Path) -> Result<Option<fs::FileType>, DeclarationTreeError> {
    entry_kind(path)
}

/// Failure to validate, read, or publish a declaration tree.
#[derive(Debug, Error)]
pub enum DeclarationTreeError {
    #[error("declaration directory `{path}` does not exist")]
    MissingDirectory { path: PathBuf },
    #[error("invalid declaration tree path `{path}`: {reason}")]
    InvalidPath { path: PathBuf, reason: &'static str },
    #[error("refusing to rebuild `{output}`: overlaps project sources for `{manifest}`")]
    ProjectSource { output: PathBuf, manifest: PathBuf },
    #[error("module `{module}` cannot be exported: {reason}")]
    InvalidModule {
        module: ModuleIdentity,
        reason: &'static str,
    },
    #[error("duplicate declaration owner `{module}`")]
    DuplicateOwner { module: ModuleIdentity },
    #[error("failed to {operation} `{path}`: {source}")]
    Io {
        operation: &'static str,
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("module `{module}` cannot be exported: {source}")]
    InvalidOwner {
        module: ModuleIdentity,
        source: ModuleIdentityError,
    },
    #[error("invalid declaration tree path `{path}`: {source}")]
    InvalidDiskOwner {
        path: PathBuf,
        source: ModuleIdentityError,
    },
}

/// Publish the complete declaration set, replacing any previous generation.
///
/// Documents are already rendered UTF-8 source; this validates their ownership and
/// destination paths, not Kagari syntax. An existing directory must be empty or
/// contain only canonical declaration files and their directories. There is no
/// ownership marker: ancestor manifests protect known project source locations,
/// but other directories of authored `.kgr` files must never be designated as output.
/// After validation, an I/O failure can leave the directory absent or incomplete.
pub fn publish(
    output_dir: &Path,
    documents: Vec<(ModuleIdentity, String)>,
) -> Result<(), DeclarationTreeError> {
    publish_batch(output_dir, documents, None)
}

fn publish_batch(
    output_dir: &Path,
    documents: Vec<(ModuleIdentity, String)>,
    modules: Option<profile::Settings<'_>>,
) -> Result<(), DeclarationTreeError> {
    let mut batch = BTreeMap::new();
    for (module, text) in documents {
        // Canonical paths are injective, including on case-insensitive filesystems.
        match batch.entry(relative_path(&module)?) {
            Entry::Vacant(entry) => {
                entry.insert(text);
            }
            Entry::Occupied(_) => return Err(DeclarationTreeError::DuplicateOwner { module }),
        }
    }
    rebuild(&root_path(output_dir)?, batch, modules)
}

/// Capture the current files with normalized physical paths as both source
/// keys and display names. Return no sources for an absent optional directory.
///
/// This read-only scan rejects invalid paths, links, and non-UTF-8 source contents.
/// A caller observing a concurrent rebuild can rescan on subsequent file events.
pub fn load(
    output_dir: &Path,
    required: bool,
) -> Result<Vec<CapturedSource>, DeclarationTreeError> {
    load_resolved(&root_path(output_dir)?, output_dir, required)
}

fn load_resolved(
    root: &Path,
    output_dir: &Path,
    required: bool,
) -> Result<Vec<CapturedSource>, DeclarationTreeError> {
    if !directory_exists(root)? {
        return missing(output_dir, required);
    }
    let mut documents = Vec::new();
    walk(
        root,
        &mut Vec::new(),
        &mut |path, module, text| {
            let name = source_path(path)?;
            documents.push(CapturedSource {
                key: name.clone(),
                display_name: name,
                module,
                text,
            });
            Ok(())
        },
        &mut |_| {},
    )?;
    documents.sort_unstable_by(|left, right| left.key.cmp(&right.key));
    Ok(documents)
}

fn walk(
    directory: &Path,
    scope: &mut Vec<String>,
    file: &mut impl FnMut(&Path, ModuleIdentity, String) -> Result<(), DeclarationTreeError>,
    finish_directory: &mut impl FnMut(&Path),
) -> Result<(), DeclarationTreeError> {
    let entries =
        fs::read_dir(directory).map_err(|error| failure("read directory", directory, error))?;
    for entry in entries {
        let entry = entry.map_err(|error| failure("read directory entry", directory, error))?;
        let path = entry.path();
        let kind =
            entry_kind(&path)?.ok_or_else(|| invalid(&path, "entry disappeared during capture"))?;
        let name = entry.file_name();
        let name = name
            .to_str()
            .filter(|name| name.len() <= MAX_COMPONENT_BYTES)
            .ok_or_else(|| invalid(&path, "invalid filename encoding or length"))?;
        let stem = if kind.is_dir() {
            if scope.len() >= MAX_IDENTITY_PATH_SEGMENTS {
                return Err(invalid(&path, "too many module path components"));
            }
            name
        } else if kind.is_file() {
            name.strip_suffix(SUFFIX)
                .ok_or_else(|| invalid(&path, "expected a .kgr declaration file"))?
        } else {
            return Err(invalid(&path, "expected a regular file or directory"));
        };
        let component =
            decode(stem).ok_or_else(|| invalid(&path, "noncanonical component encoding"))?;
        exact_path(&path)?;
        scope.push(component);
        let invalid_owner = |source| DeclarationTreeError::InvalidDiskOwner {
            path: path.clone(),
            source,
        };
        let module = ModuleIdentity::new(scope[0].as_str(), &scope[1..]).map_err(invalid_owner)?;
        module.validate_source().map_err(invalid_owner)?;
        if kind.is_dir() {
            walk(&path, scope, file, finish_directory)?;
        } else {
            let text = fs::read_to_string(&path)
                .map_err(|error| failure("read declaration", &path, error))?;
            file(&path, module, text)?;
        }
        scope.pop();
    }
    finish_directory(directory);
    Ok(())
}

fn missing(output_dir: &Path, required: bool) -> Result<Vec<CapturedSource>, DeclarationTreeError> {
    if required {
        return Err(DeclarationTreeError::MissingDirectory {
            path: output_dir.to_owned(),
        });
    }
    Ok(Vec::new())
}

fn invalid(path: &Path, reason: &'static str) -> DeclarationTreeError {
    DeclarationTreeError::InvalidPath {
        path: path.to_owned(),
        reason,
    }
}

fn failure(operation: &'static str, path: &Path, source: io::Error) -> DeclarationTreeError {
    DeclarationTreeError::Io {
        operation,
        path: path.to_owned(),
        source,
    }
}
