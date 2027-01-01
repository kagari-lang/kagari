mod project;

use super::{DeclarationTreeError, codec::device_name, failure, invalid, profile, walk};
use crate::source_database::normalize_source_name;
use std::{
    collections::BTreeMap,
    fs::{self, File, FileType, Metadata},
    io::{ErrorKind, Write},
    path::{Component, Path, PathBuf},
};

pub(super) fn root_path(output_dir: &Path) -> Result<PathBuf, DeclarationTreeError> {
    let (parent, name) = output_parts(output_dir)?;
    let mut existing_parent = None;
    let mut missing = Vec::new();
    // Inspect the supplied route before canonicalization can hide a link. This
    // includes dangling links, which must not be treated as missing directories.
    for ancestor in parent
        .ancestors()
        .filter(|path| !path.as_os_str().is_empty())
    {
        match entry_kind(ancestor)? {
            Some(kind) if kind.is_dir() => {
                existing_parent.get_or_insert(ancestor);
            }
            Some(_) => return Err(invalid(ancestor, "expected a directory")),
            None if existing_parent.is_some() => {
                return Err(invalid(
                    ancestor,
                    "missing ancestor of resolved export parent",
                ));
            }
            None => missing.push(
                ancestor
                    .file_name()
                    .ok_or_else(|| invalid(ancestor, "expected a named export parent"))?,
            ),
        }
    }
    // Resolve and validate even a prospective destination without creating it.
    let base = existing_parent.unwrap_or_else(|| Path::new("."));
    let mut root =
        fs::canonicalize(base).map_err(|error| failure("resolve export parent", base, error))?;
    root.extend(missing.into_iter().rev());
    root.push(name);
    source_path(&root)?;
    Ok(root)
}

pub(super) fn rebuild(
    root: &Path,
    batch: BTreeMap<PathBuf, String>,
    modules: Option<profile::Settings<'_>>,
) -> Result<(), DeclarationTreeError> {
    let exists = directory_exists(root)?;
    project::check_destination(root)?;
    let mut files = Vec::new();
    let mut directories = Vec::new();
    if exists {
        walk(
            root,
            &mut Vec::new(),
            &mut |path, _, _| {
                files.push(path.to_owned());
                Ok(())
            },
            &mut |path| directories.push(path.to_owned()),
        )?;
    } else {
        let parent = root.parent().expect("named export directory has a parent");
        fs::create_dir_all(parent)
            .map_err(|error| failure("create export parent", parent, error))?;
    }
    // Publish the expected digest before touching the tree. A reader can
    // only accept documents consistent with that profile, even after a crash.
    if let Some(modules) = modules {
        profile::write(root, modules, &batch)?;
    }
    // Never recursively delete: even a new, uninspected entry left by a
    // concurrent writer must prevent removal of its containing directory.
    for path in files {
        fs::remove_file(&path).map_err(|error| failure("remove declaration", &path, error))?;
    }
    for path in directories {
        fs::remove_dir(&path).map_err(|error| failure("remove export directory", &path, error))?;
    }
    fs::create_dir(root).map_err(|error| failure("create export directory", root, error))?;
    for (relative, text) in batch {
        let path = root.join(relative);
        let parent = path
            .parent()
            .expect("declaration path is below export root");
        fs::create_dir_all(parent)
            .map_err(|error| failure("create module directory", parent, error))?;
        File::create_new(&path)
            .and_then(|mut file| file.write_all(text.as_bytes()))
            .map_err(|error| failure("write declaration", &path, error))?;
        exact_path(&path)?;
    }
    Ok(())
}

fn output_parts(path: &Path) -> Result<(&Path, &str), DeclarationTreeError> {
    if path
        .components()
        .any(|component| component == Component::ParentDir)
    {
        return Err(invalid(path, "export directory must not contain `..`"));
    }
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| invalid(path, "expected a named export directory"))?;
    let stem = name.split('.').next().unwrap_or_default();
    if name.ends_with(['.', ' '])
        || name
            .chars()
            .any(|ch| ch.is_control() || "\\/:*?\"<>|".contains(ch))
        || device_name(stem.trim_end_matches(' '))
    {
        return Err(invalid(path, "unsafe or reserved export directory name"));
    }
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    Ok((parent, name))
}

pub(super) fn entry_kind(path: &Path) -> Result<Option<FileType>, DeclarationTreeError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if is_link(&metadata) => {
            Err(invalid(path, "links and reparse points are not allowed"))
        }
        Ok(metadata) => Ok(Some(metadata.file_type())),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(failure("inspect declaration tree entry", path, error)),
    }
}

#[cfg(windows)]
fn is_link(metadata: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;

    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn is_link(metadata: &Metadata) -> bool {
    metadata.is_symlink()
}

pub(super) fn exact_path(path: &Path) -> Result<(), DeclarationTreeError> {
    let actual =
        fs::canonicalize(path).map_err(|error| failure("resolve physical path", path, error))?;
    if actual.as_os_str() != path.as_os_str() {
        return Err(invalid(
            path,
            "path resolves to a different physical location or spelling",
        ));
    }
    Ok(())
}

pub(super) fn source_path(path: &Path) -> Result<String, DeclarationTreeError> {
    let unrepresentable = || invalid(path, "physical path cannot be represented as a source name");
    let name = path.to_str().ok_or_else(unrepresentable)?;
    #[cfg(windows)]
    let name = {
        // Canonicalization produces a verbatim path. Source names support local
        // drive paths, not the verbatim namespace (including UNC shares).
        let name = name.strip_prefix(r"\\?\").unwrap_or(name);
        if name.as_bytes().get(1..3) != Some(b":\\")
            || name.split('\\').any(|part| part.ends_with(['.', ' ']))
        {
            return Err(unrepresentable());
        }
        name
    };
    let normalized = normalize_source_name(name).map_err(|_| unrepresentable())?;
    #[cfg(not(windows))]
    if normalized != name {
        return Err(unrepresentable());
    }
    Ok(normalized)
}

pub(super) fn directory_exists(path: &Path) -> Result<bool, DeclarationTreeError> {
    match entry_kind(path)? {
        None => Ok(false),
        Some(kind) if kind.is_dir() => {
            exact_path(path)?;
            Ok(true)
        }
        Some(_) => Err(invalid(path, "expected a directory")),
    }
}

#[cfg(test)]
mod tests;
