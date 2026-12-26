//! Advisory sibling names. Never load a module or register a document while typing.

use super::discovery::CommittedProjectGraph;
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identifier::is_identifier,
};
use kagari_package::filesystem::FilesystemSources;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::ErrorKind,
    path::Path,
    sync::Arc,
};

// Preserve insertion spelling. Reject potential aliases on hosts where
// ordinary source directories commonly resolve ASCII names without case.
pub(crate) fn key(name: &str) -> String {
    if cfg!(any(windows, target_os = "macos")) {
        name.to_ascii_lowercase()
    } else {
        name.to_owned()
    }
}

fn stem(path: &str) -> Option<&str> {
    path.strip_suffix("/mod.kgr")
        .or_else(|| path.strip_suffix(".kgr"))
        .filter(|name| is_identifier(name))
}

/// Captured names for the admitted roots, without retaining source text.
pub struct ModuleFiles {
    open: Arc<[String]>,
    bound: Vec<Arc<BTreeSet<String>>>,
}

impl ModuleFiles {
    /// Share each root's committed physical index. Direct owners alone
    /// cannot see files reserved by a consumer of this package.
    pub fn new<'a>(
        open: Arc<[String]>,
        roots: impl Iterator<Item = &'a CommittedProjectGraph>,
    ) -> Self {
        // Direct owners arrive grouped by root. Two selections can share a file.
        let mut bound: Vec<_> = roots.map(|root| root.paths.clone()).collect();
        bound.dedup_by(|a, b| Arc::ptr_eq(a, b));
        Self { open, bound }
    }

    pub(crate) fn children(
        &self,
        root: &Path,
        parent: &str,
        editing: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<Vec<(String, String)>, Cancelled> {
        cancel.check()?;
        let directory = root.join(parent);
        let mut paths = BTreeMap::new();
        // As in package discovery, a flat and a nested path are ambiguous.
        // The same spelling on disk and in an overlay is one file.
        let mut record = |path: &str, regular: bool| {
            let Some(name) = stem(path) else { return };
            paths
                .entry(key(name))
                .and_modify(|prior: &mut Option<String>| {
                    if !regular || prior.as_deref() != Some(path) {
                        *prior = None;
                    }
                })
                .or_insert_with(|| regular.then(|| path.to_owned()));
        };
        let mut prefix = directory.to_string_lossy().replace('\\', "/");
        if !prefix.ends_with('/') {
            prefix.push('/');
        }
        for paths in &self.bound {
            for path in paths.range(prefix.clone()..) {
                cancel.check()?;
                let Some(relative) = path.strip_prefix(&prefix) else {
                    break;
                };
                if editing != Some(path) {
                    record(relative, false);
                }
            }
        }
        for path in self.open.iter() {
            cancel.check()?;
            if let Some(path) = path.strip_prefix(&prefix) {
                record(path, true);
            }
        }
        let relative = if parent.is_empty() { "." } else { parent };
        if let Ok(input) = FilesystemSources::new(root)
            && let Ok(Some(directory)) = input.canonical_path(relative)
            && directory == input.root().join(parent)
            && let Ok(entries) = fs::read_dir(directory)
        {
            for entry in entries {
                cancel.check()?;
                let Ok(entry) = entry else {
                    return Ok(Vec::new());
                };
                let Ok(name) = entry.file_name().into_string() else {
                    continue;
                };
                let Ok(kind) = entry.file_type() else {
                    return Ok(Vec::new());
                };
                if name.ends_with(".kgr") {
                    record(&name, kind.is_file());
                } else if let Some(stem) = key(&name).strip_suffix(".kgr") {
                    // A different extension case may still conflict with a nested module.
                    record(&format!("{stem}.kgr"), false);
                } else if is_identifier(&name) && (kind.is_dir() || kind.is_symlink()) {
                    let nested = format!("{name}/mod.kgr");
                    if kind.is_symlink() {
                        record(&nested, false);
                        continue;
                    }
                    match fs::symlink_metadata(entry.path().join("mod.kgr")) {
                        Ok(file) => record(&nested, file.is_file()),
                        Err(error) if error.kind() == ErrorKind::NotFound => {}
                        Err(_) => record(&nested, false),
                    }
                }
            }
        }
        cancel.check()?;
        Ok(paths
            .into_values()
            .flatten()
            .filter_map(|path| Some((stem(&path)?.to_owned(), path)))
            .collect())
    }
}
