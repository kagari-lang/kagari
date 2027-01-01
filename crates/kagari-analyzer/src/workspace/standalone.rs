//! A publication is selected by physical location, never by the names of its packages.
use super::{
    ProjectionError,
    local::PackageGraph,
    physical::routes::Routes,
    project::{Declarations, ExportInputs, Projection, absolute_key, check_cancel, display_error},
};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_package::manifest::MANIFEST_NAME;
use kagari_sema::db::SemanticDb;
use kagari_source::{
    declaration_tree::inspect_entry,
    identity::FileId,
    source_database::{SourceDatabase, SourceSnapshot},
};
use kagari_std_source::profile::Profile;
use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    path::{Path, PathBuf},
    sync::Arc,
};

const MAX_SEARCH: usize = 64;
const HOST: &str = ".kagari-host";

/// Candidate standalone declaration path. A manifest may explicitly claim
/// this same directory; only the owning graph can decide editability.
pub fn generated(name: &str) -> bool {
    let path = Path::new(name);
    path.is_absolute()
        && path.ancestors().any(|dir| {
            let matches = |dir: &Path, target: &str| {
                dir.file_name().and_then(|s| s.to_str()).is_some_and(|s| {
                    s == target
                        || (cfg!(any(windows, target_os = "macos"))
                            && s.eq_ignore_ascii_case(target))
                })
            };
            matches(dir, "declarations") && dir.parent().is_some_and(|parent| matches(parent, HOST))
        })
}

pub(super) type Bases = BTreeMap<String, Option<Arc<str>>>;

/// Unsafe entries are watched only by name from a verified parent.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum WatchKind {
    Entry,
    Host,
}

#[derive(Default)]
pub(super) struct Standalone {
    selected: BTreeMap<String, PathBuf>,
    publications: BTreeMap<PathBuf, Result<Publication, String>>,
    pub(super) watches: BTreeMap<PathBuf, WatchKind>,
    entry_routes: Routes,
    host_routes: Routes,
    default_profile: bool,
}

struct Publication {
    declarations: Declarations,
    modules: BTreeMap<String, ModuleIdentity>,
    exports: ExportInputs,
}

fn empty_graph() -> PackageGraph<FileId> {
    PackageGraph {
        nodes: BTreeMap::new(),
        owners: BTreeMap::new(),
    }
}

impl Standalone {
    pub(super) fn capture<'a>(
        names: impl Iterator<Item = &'a str>,
        boundary: Option<&Path>,
        bases: &mut Bases,
        cancel: &CancellationToken,
    ) -> Result<Self, String> {
        let mut result = Self::default();
        let mut by_parent = BTreeMap::new();
        for name in names {
            check_cancel(cancel)?;
            let path = Path::new(name);
            if !path.is_absolute()
                || !path.extension().is_some_and(|ext| {
                    ext == "kgr" || (cfg!(windows) && ext.eq_ignore_ascii_case("kgr"))
                })
            {
                result.default_profile = true;
                continue;
            }
            // A sibling can itself be a link. Only the ancestor search and its
            // repair watches are shared, and only for this capture's boundary.
            let selection = verify_route(path, cancel)
                .map_err(|(entry, error)| {
                    result.watches.insert(entry, WatchKind::Entry);
                    error
                })
                .and_then(|_| {
                    let parent = path.parent().expect("absolute .kgr path has a parent");
                    by_parent
                        .entry(parent)
                        .or_insert_with(|| find(parent, boundary, &mut result.watches, cancel))
                        .clone()
                });
            let directory = match selection {
                Ok(Some(path)) => path,
                Ok(None) => {
                    result.default_profile = true;
                    continue;
                }
                Err(error) => {
                    result.selected.insert(name.to_owned(), path.to_owned());
                    result.publications.insert(path.to_owned(), Err(error));
                    continue;
                }
            };
            result.selected.insert(name.to_owned(), directory.clone());
            if let Entry::Vacant(entry) = result.publications.entry(directory.clone()) {
                let publication = Publication::read(directory, bases, cancel);
                if let Ok(publication) = &publication {
                    for path in publication.modules.keys() {
                        result.selected.insert(path.clone(), entry.key().clone());
                    }
                }
                entry.insert(publication);
            }
        }
        check_cancel(cancel)?;
        if cfg!(windows) {
            // A watcher can report a different spelling. This index routes
            // reacquisition only; it cannot confer a publication binding.
            let mut entries = Vec::new();
            let mut hosts = Vec::new();
            for (path, kind) in &result.watches {
                check_cancel(cancel)?;
                match kind {
                    WatchKind::Entry => entries.push(absolute_key(path)?),
                    WatchKind::Host => hosts.push(absolute_key(path)?),
                }
            }
            result.entry_routes = Routes::new(entries.iter(), cancel)?;
            result.host_routes = Routes::new(hosts.iter(), cancel)?;
        }
        Ok(result)
    }

    pub(super) fn selection(&self, name: &str) -> Option<&Path> {
        self.selected.get(name).map(PathBuf::as_path)
    }

    pub(super) fn modules(&self) -> impl Iterator<Item = (&String, &ModuleIdentity)> {
        self.publications
            .values()
            .filter_map(|p| p.as_ref().ok())
            .flat_map(|p| &p.modules)
    }

    pub(super) fn profiles(&self) -> impl Iterator<Item = Profile> {
        self.publications
            .values()
            .filter_map(|p| Some(p.as_ref().ok()?.declarations.profile.standard))
            .chain(self.default_profile.then(Profile::default))
    }

    pub(super) fn can_read_base(&self, name: &str) -> bool {
        // Never fall through to a loose file read on a rejected route or
        // substitute an unverified generated file for a published module.
        !generated(name)
            && self
                .selection(name)
                .is_none_or(|key| self.publications[key].is_ok())
    }

    pub(super) fn contains_declaration_path(&self, name: &str) -> bool {
        let path = Path::new(name);
        path.ancestors().any(|host| {
            host.ends_with(HOST)
                && self.watches.get(host) == Some(&WatchKind::Host)
                && (path.starts_with(host.join("declarations"))
                    || path == host.join("std-profile.toml"))
        })
    }

    pub(super) fn observes(&self, path: &Path) -> bool {
        self.watches.contains_key(path)
            || path
                .to_str()
                .is_some_and(|key| self.entry_routes.candidate(key))
            || path.ancestors().any(|p| {
                self.watches.get(p) == Some(&WatchKind::Host)
                    || p.to_str()
                        .is_some_and(|key| self.host_routes.candidate(key))
            })
    }

    fn publication(&self, selection: &Path) -> Result<&Publication, String> {
        self.publications[selection]
            .as_ref()
            .map_err(|error| format!(".kagari-host: {error}"))
    }

    pub(super) fn failure(&self, name: &str) -> Option<String> {
        self.publication(self.selection(name)?).err()
    }

    pub(super) fn snapshot(
        &self,
        selection: &Path,
        physical: &SourceSnapshot,
        files: &BTreeSet<FileId>,
        cancel: &CancellationToken,
    ) -> Result<SourceSnapshot, ProjectionError> {
        let publication =
            self.publication(selection)
                .map_err(|message| ProjectionError::StaleHost {
                    message,
                    files: files.clone(),
                })?;
        let input = Projection {
            graph: &empty_graph(),
            declarations: Some(&publication.declarations),
            exports: &publication.exports,
            files: Some(files),
        };
        input.snapshot(
            physical,
            BTreeSet::new(),
            |file| {
                publication.modules.get(file.name()).cloned().or_else(|| {
                    files
                        .contains(&file.id())
                        .then(|| file.module_identity().clone())
                })
            },
            cancel,
        )
    }
}

impl Publication {
    fn read(
        directory: PathBuf,
        bases: &mut Bases,
        cancel: &CancellationToken,
    ) -> Result<Self, String> {
        let mut declarations = Declarations {
            directory,
            required: true,
            standalone: true,
            imports: BTreeMap::new(),
            profile: Default::default(),
            host: Default::default(),
        };
        let (documents, evidence, profile) =
            declarations.load_exports(&empty_graph(), true, cancel)?;
        declarations.profile = profile;
        declarations.host.publish(evidence);
        let mut modules = BTreeMap::new();
        let mut exports = BTreeSet::new();
        for doc in documents {
            check_cancel(cancel)?;
            exports.insert(doc.module.package().clone());
            bases.insert(doc.key.clone(), Some(doc.text.into()));
            modules.insert(doc.key, doc.module);
        }
        Ok(Self {
            declarations,
            modules,
            exports,
        })
    }
}

/// Returns whether the source exists on a safe route.
pub(super) fn verify_route(
    path: &Path,
    cancel: &CancellationToken,
) -> Result<bool, (PathBuf, String)> {
    // Check from the volume down. Canonicalizing first would conceal a link,
    // and looking up a child first could already have followed one.
    let mut route = PathBuf::new();
    for part in path.components() {
        check_cancel(cancel).map_err(|error| (route.clone(), error))?;
        route.push(part);
        if !route.is_absolute() {
            continue;
        }
        let Some(kind) =
            inspect_entry(&route).map_err(|error| (route.clone(), display_error(error)))?
        else {
            return Ok(false);
        };
        if (route == path && !kind.is_file()) || (route != path && !kind.is_dir()) {
            let message = format!("{}: unexpected standalone source path", route.display());
            return Err((route, message));
        }
    }
    Ok(true)
}

fn find(
    parent: &Path,
    boundary: Option<&Path>,
    watches: &mut BTreeMap<PathBuf, WatchKind>,
    cancel: &CancellationToken,
) -> Result<Option<PathBuf>, String> {
    // A directory move may arrive without events for any descendants. Watch
    // exact entries even above the first publication, never their subtrees.
    let parents = parent.ancestors().take(MAX_SEARCH);
    for dir in parents.clone() {
        check_cancel(cancel)?;
        if dir.parent().is_none() {
            break;
        }
        watches.entry(dir.to_owned()).or_insert(WatchKind::Entry);
        if Some(dir) == boundary {
            break;
        }
    }
    for dir in parents {
        check_cancel(cancel)?;
        let manifest = dir.join(MANIFEST_NAME);
        watches.insert(manifest.clone(), WatchKind::Entry);
        if inspect_entry(&manifest).map_err(display_error)?.is_some() {
            return Ok(None);
        }
        let host = dir.join(HOST);
        let entry = inspect_entry(&host).map_err(|error| {
            watches.insert(host.clone(), WatchKind::Entry);
            display_error(error)
        })?;
        let kind = if entry.is_none_or(|entry| entry.is_dir()) {
            WatchKind::Host
        } else {
            WatchKind::Entry
        };
        watches.insert(host.clone(), kind);
        if entry.is_some() {
            return Ok(Some(host.join("declarations")));
        }
        if Some(dir) == boundary || dir.parent().is_none() {
            return Ok(None);
        }
    }
    Err(format!(
        "{}: standalone search exceeds {MAX_SEARCH} ancestors",
        parent.display()
    ))
}

#[derive(Default)]
pub(super) struct EditorSelections {
    pub(super) captured: Standalone,
    contexts: BTreeMap<PathBuf, SemanticDb>,
}

impl EditorSelections {
    pub(super) fn refresh(
        &mut self,
        sources: &mut SourceDatabase,
        cancel: &CancellationToken,
    ) -> Result<bool, String> {
        let physical = sources.snapshot();
        let mut bases = Bases::new();
        let names = physical
            .files()
            .map(|file| file.name())
            .filter(|name| !generated(name));
        let root = Path::new(sources.root());
        let next = Standalone::capture(names, Some(root), &mut bases, cancel)?;
        for (path, _) in self.captured.modules() {
            bases.entry(path.clone()).or_default();
        }
        let changed = self.captured.selected != next.selected
            || next.publications.iter().any(|(key, new)| {
                match (self.captured.publications.get(key), new) {
                    (Some(Ok(old)), Ok(new)) => {
                        old.declarations.profile != new.declarations.profile
                    }
                    (Some(Err(old)), Err(new)) => old != new,
                    _ => true,
                }
            });
        sources
            .apply_physical_bases(bases, cancel)
            .map_err(display_error)?;
        self.contexts
            .retain(|key, _| next.publications.contains_key(key));
        self.captured = next;
        Ok(changed || physical.revision() != sources.snapshot().revision())
    }

    pub(super) fn groups(
        &self,
        physical: &SourceSnapshot,
        files: impl IntoIterator<Item = FileId>,
    ) -> BTreeMap<Option<PathBuf>, BTreeSet<FileId>> {
        let mut groups = BTreeMap::<_, BTreeSet<_>>::new();
        for id in files {
            let selection = physical
                .file(id)
                .and_then(|file| self.captured.selection(file.name()));
            groups
                .entry(selection.map(Path::to_owned))
                .or_default()
                .insert(id);
        }
        groups
    }

    pub(super) fn snapshot(
        &self,
        physical: &SourceSnapshot,
        selection: Option<&Path>,
        files: &BTreeSet<FileId>,
        cancel: &CancellationToken,
    ) -> Result<SourceSnapshot, ProjectionError> {
        if let Some(key) = selection {
            return self.captured.snapshot(key, physical, files, cancel);
        }
        let source = if self.captured.publications.is_empty() {
            physical.clone()
        } else {
            physical
                .project_modules(
                    |file| {
                        self.captured
                            .selection(file.name())
                            .is_none()
                            .then(|| file.module_identity().clone())
                    },
                    physical.packages().clone(),
                    cancel,
                )
                .map_err(display_error)?
        };
        super::include_builtins(source, cancel).map_err(ProjectionError::Input)
    }

    pub(super) fn context(&mut self, key: PathBuf, root: &str) -> Result<&mut SemanticDb, String> {
        Ok(match self.contexts.entry(key) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(SemanticDb::new(root).map_err(display_error)?),
        })
    }
}
