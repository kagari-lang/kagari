//! A destruction guard, not package acquisition: inspect only the ancestral manifests'
//! source locations. A directory of authored `.kgr` files has no distinguishing magic.

use super::entry_kind;
use crate::{
    declaration_tree::{DeclarationTreeError, failure, invalid},
    source_database::normalize_source_name,
};
use serde::Deserialize;
use std::{
    fs::{self, File},
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
};
use toml::from_str;

#[derive(Deserialize)]
struct ManifestSources {
    package: Option<PackageSources>,
}

#[derive(Deserialize)]
struct PackageSources {
    root: Option<String>,
}

pub(super) fn check_destination(output: &Path) -> Result<(), DeclarationTreeError> {
    let cwd = fs::canonicalize(".")
        .map_err(|error| failure("resolve working directory", Path::new("."), error))?;
    if cwd.starts_with(output) {
        return Err(invalid(
            output,
            "export would replace the working directory or its ancestor",
        ));
    }
    for project in output.ancestors() {
        let manifest = project.join("Kagari.toml");
        let Some(kind) = entry_kind(&manifest)? else {
            continue;
        };
        if !kind.is_file() {
            return Err(invalid(&manifest, "expected a regular package manifest"));
        }
        let relative = output.strip_prefix(project).expect("ancestor of output");
        if relative.as_os_str().is_empty()
            || relative
                .iter()
                .next()
                .is_some_and(|name| name.eq_ignore_ascii_case("src"))
        {
            return Err(protected(output, manifest));
        }
        let Some(package) = read_sources(&manifest)?.package else {
            continue;
        };
        let spelling = package.root.as_deref().unwrap_or("src/lib.kgr");
        if spelling.starts_with('/') || spelling.contains([':', '\\']) {
            return Err(invalid(
                &manifest,
                "expected a portable relative package root",
            ));
        }
        // Package paths fold `..` lexically, even across a nonexistent component.
        let relative = normalize_source_name(spelling)
            .map_err(|_| invalid(&manifest, "invalid package root"))?;
        let source = physical_candidate(&project.join(relative))?;
        if source.starts_with(output)
            || source.parent().is_some_and(|dir| {
                dir != project && dir.starts_with(project) && output.starts_with(dir)
            })
        {
            return Err(protected(output, manifest));
        }
    }
    Ok(())
}

fn protected(output: &Path, manifest: PathBuf) -> DeclarationTreeError {
    DeclarationTreeError::ProjectSource {
        output: output.to_owned(),
        manifest,
    }
}

fn read_sources(manifest: &Path) -> Result<ManifestSources, DeclarationTreeError> {
    const LIMIT: u64 = 1024 * 1024;
    let mut text = String::new();
    File::open(manifest)
        .and_then(|file| file.take(LIMIT + 1).read_to_string(&mut text))
        .map_err(|error| failure("read package manifest", manifest, error))?;
    if text.len() as u64 > LIMIT {
        return Err(invalid(manifest, "package manifest exceeds byte limit"));
    }
    from_str(&text).map_err(|_| invalid(manifest, "cannot determine package sources from manifest"))
}

// Canonicalize the existing prefix so an alias in the manifest (including a
// junction or different casing) cannot hide a source root, even a missing file.
fn physical_candidate(path: &Path) -> Result<PathBuf, DeclarationTreeError> {
    for prefix in path.ancestors() {
        match fs::canonicalize(prefix) {
            Ok(base) => {
                return Ok(base.join(path.strip_prefix(prefix).expect("ancestor of source")));
            }
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => return Err(failure("resolve package source", prefix, error)),
        }
    }
    Err(invalid(path, "package source has no physical ancestor"))
}
