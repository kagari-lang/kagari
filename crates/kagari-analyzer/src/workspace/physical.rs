//! Local path routing and worker-only physical binding. A routing hit never
//! establishes identity, access, or package membership.

use super::{
    discovery::{CommittedProjectGraph, DiscoveryError},
    project::{Overlays, check_cancel, display_error, path_text},
};
use kagari_base::cancellation::CancellationToken;
use kagari_package::filesystem::FilesystemSources;
use kagari_source::{identity::FileId, source_database::SourceSnapshot};
use std::{
    collections::BTreeSet,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::Arc,
};

pub(super) mod routes;
pub mod saved;
#[cfg(windows)]
mod windows;

use self::routes::Candidates;
#[cfg(not(windows))]
use kagari_source::source_database::normalize_source_name;

/// Convert an already approved disk key to a local watcher spelling. This
/// grants neither an overlay binding nor a second package identity.
pub(super) fn notification_key(path: &Path) -> Option<String> {
    #[cfg(windows)]
    return windows::local_key(path);
    #[cfg(not(windows))]
    normalize_source_name(path.to_str()?).ok()
}

/// Conservative comparison for normalized keys. Windows filesystem upcase
/// tables need not match Rust's Unicode version. Never exclude a possible
/// match on account of a non-ASCII UTF-16 code unit.
pub fn possible_route(a: &str, b: &str) -> bool {
    if !cfg!(windows) || !Path::new(a).is_absolute() || !Path::new(b).is_absolute() {
        return a == b;
    }
    if a.is_ascii() && b.is_ascii() {
        return a.eq_ignore_ascii_case(b);
    }
    routes::possible(a, b)
}

impl Candidates<'_> {
    pub(super) fn select(
        &self,
        disk: &FilesystemSources,
        name: &str,
        approved: &Path,
        cancel: &CancellationToken,
    ) -> Result<String, DiscoveryError> {
        if !cfg!(windows) {
            return Ok(name.to_owned());
        }
        let mut selected = Vec::new();
        self.visit(name, cancel, |path| {
            #[cfg(windows)]
            if name != path && !windows::same_entry(disk, name, approved, path, cancel)? {
                return Ok(false);
            }
            selected.push(path);
            Ok(false)
        })
        .map_err(|message| DiscoveryError::binding(message, name, &selected))?;
        match selected.as_slice() {
            [open] => return Ok((*open).into()),
            [first, second, ..] => {
                return Err(DiscoveryError::binding(
                    format!("ambiguous input: both {first} and {second} are open"),
                    name,
                    &selected,
                ));
            }
            [] => {}
        }
        #[cfg(windows)]
        {
            // Closed consumers reached through different manifest spellings
            // must also share one source. Don't redirect through a symlink.
            if let Some(actual) = windows::local_key(approved)
                && actual != name
                && possible_route(name, &actual)
                && windows::same_entry(disk, name, approved, &actual, cancel)
                    .map_err(|message| DiscoveryError::binding(message, name, &[]))?
            {
                return Ok(actual);
            }
        }
        #[cfg(not(windows))]
        let _ = (disk, approved, cancel);
        Ok(name.into())
    }
}

/// Check only potential collisions outside discovery roots. These files
/// have no package lookup to prove their identity or observe replacements.
pub fn check_loose_edits(
    names: &[String],
    overlays: &Overlays,
    cancel: &CancellationToken,
) -> Result<(), String> {
    let candidates = Candidates::new(overlays, cancel)?;
    for name in names {
        check_cancel(cancel)?;
        let volume = Path::new(name).ancestors().last().ok_or("missing volume")?;
        let disk = FilesystemSources::new(volume).map_err(display_error)?;
        if let Some(approved) = approved_path(&disk, name)? {
            candidates
                .select(&disk, name, &approved, cancel)
                .map_err(|error| error.message)?;
        }
    }
    Ok(())
}

/// Both lookup paths of the proposed `mod name;` must stay vacant from
/// acquisition until publication, even outside the workspace folders.
pub fn module_destinations(flat: &str) -> Option<[String; 2]> {
    let stem = flat.strip_suffix(".kgr")?;
    Some([flat.to_owned(), format!("{stem}/mod.kgr")])
}

/// Resolve a same-directory move on the acquisition lane. Only current
/// package bindings can authorize an old path; a detached disk base cannot.
/// The destination must be vacant both on disk and in the captured workspace.
pub fn acquire_move(
    old: &Path,
    new: &Path,
    physical: &SourceSnapshot,
    graphs: &[Arc<CommittedProjectGraph>],
    open: impl Iterator<Item = FileId>,
    cancel: &CancellationToken,
) -> Result<Option<FileId>, String> {
    if !old.is_absolute() || old.parent() != new.parent() || old == new {
        return Ok(None);
    }
    let old_name = path_text(old)?;
    let Some(destinations) = module_destinations(path_text(new)?) else {
        return Ok(None);
    };
    let mut matches = BTreeSet::new();
    let mut neighbors = BTreeSet::new();
    for graph in graphs {
        check_cancel(cancel)?;
        for destination in &destinations {
            if graph.contains_declaration_path(destination) || graph.paths.contains(destination) {
                return Ok(None);
            }
            if cfg!(windows) && graph.routes_path(destination) {
                for path in graph.paths.iter() {
                    check_cancel(cancel)?;
                    if possible_route(path, destination) {
                        neighbors.insert(path.as_str());
                    }
                }
            }
        }
        if !graph.routes_path(old_name) {
            continue;
        }
        for id in graph.bound_files() {
            check_cancel(cancel)?;
            if !graph.owners(id).is_empty()
                && physical
                    .file(id)
                    .is_some_and(|file| possible_route(old_name, file.name()))
            {
                matches.insert(id);
            }
        }
    }
    if matches.is_empty() {
        return Ok(None);
    }
    for id in open {
        check_cancel(cancel)?;
        if let Some(file) = physical.file(id)
            && destinations
                .iter()
                .any(|name| possible_route(name, file.name()))
        {
            if destinations.iter().any(|name| name == file.name()) {
                return Ok(None);
            }
            neighbors.insert(file.name());
        }
    }
    let disk = FilesystemSources::new(old.ancestors().last().expect("absolute path"))
        .map_err(display_error)?;
    for destination in &destinations {
        if approved_path(&disk, destination)?.is_some()
            || !matches!(fs::symlink_metadata(destination), Err(error) if error.kind() == ErrorKind::NotFound)
        {
            return Ok(None);
        }
    }
    // The destination is absent. A spelling that already resolves must
    // therefore be distinct. For two absent spellings there is no such
    // evidence: moving the file could overwrite an unsaved document.
    for path in neighbors {
        check_cancel(cancel)?;
        if approved_path(&disk, path)?.is_none() {
            return Ok(None);
        }
    }
    let mut selected = None;
    for id in matches {
        let path = physical.file(id).expect("captured member").name();
        if old_name != path {
            #[cfg(windows)]
            {
                let Some(approved) = approved_path(&disk, old_name)? else {
                    continue;
                };
                if !windows::same_entry(&disk, old_name, &approved, path, cancel)? {
                    continue;
                }
            }
            #[cfg(not(windows))]
            continue;
        }
        for graph in graphs {
            if graph.has_external_children(id, cancel)? {
                return Ok(None);
            }
        }
        if selected.replace(id).is_some() {
            return Ok(None);
        }
    }
    Ok(selected)
}

fn approved_path(disk: &FilesystemSources, name: &str) -> Result<Option<PathBuf>, String> {
    let path = Path::new(name);
    let volume = path.ancestors().last().ok_or("missing volume")?;
    let relative = path_text(path.strip_prefix(volume).map_err(display_error)?)?;
    disk.canonical_path(relative).map_err(display_error)
}
