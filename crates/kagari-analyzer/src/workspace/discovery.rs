//! Detached discovery for a registry of independent workspace roots.

use super::{
    ProjectionError, declaration_path,
    local::{PackageGraph, SourceCapture},
    physical::{possible_route, routes::Routes, saved::SavedInputs},
    project::{
        Declarations, ExportInputs, ManifestReads, ProjectCapture, Projection, absolute_key,
        capture_project, check_cancel, display_error, path_text,
    },
    standalone::{Standalone, WatchKind, verify_route},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, PackageId},
};
use kagari_package::{
    filesystem::FilesystemSources,
    identity::PackageSelection,
    manifest::MANIFEST_NAME,
    modules::{ModuleDeclarations, ModuleLimits},
};
use kagari_source::{
    identity::FileId,
    source::SourceFile,
    source_database::{SourceDatabase, SourceSnapshot, normalize_source_name},
};
use kagari_std_source::profile::Profile;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::Arc,
};

/// How to handle a configured export directory missing during capture.
#[derive(Clone, Copy, Default)]
pub enum DeclarationScan {
    /// Initial acquisition or explicit reload requires the configured directory.
    #[default]
    RequireConfigured,
    /// A publisher may temporarily remove the directory while rebuilding it.
    AllowMissing,
    /// Unfoldered files sharing a parent; do not acquire an implicit package.
    Rootless,
}

/// Failed acquisition. A conflicting source route must still be reachable
/// by close or replacement before the first successful graph exists.
#[derive(Debug)]
pub struct DiscoveryError {
    pub message: String,
    pub(super) binding: Option<Box<FailedBinding>>,
    manifests: Arc<ManifestPaths>,
}

#[derive(Debug, Default)]
struct ManifestPaths {
    reads: ManifestReads,
    routes: Routes,
    directory_routes: Routes,
}

impl ManifestPaths {
    fn routes(&self, name: &str) -> bool {
        if self.reads.names.contains(name)
            || self.reads.aliases.contains(name)
            || self.routes.candidate(name)
        {
            return true;
        }
        // A new subtree may arrive in one notification, before any of its
        // intermediate directories have ever appeared in a listing.
        let path = Path::new(name);
        !self.reads.directories.is_empty()
            && path.file_name().is_some_and(|file| file == MANIFEST_NAME)
            && path
                .ancestors()
                .skip(2)
                .filter_map(Path::to_str)
                .any(|directory| {
                    self.reads.directories.contains(directory)
                        || self.directory_routes.candidate(directory)
                })
    }
}

#[derive(Debug)]
pub(super) struct FailedBinding {
    route: String,
    conflicts: Vec<String>,
    pub(super) parent_routes: Routes,
    pub(super) parents: BTreeMap<String, ModuleDeclarations>,
}

impl DiscoveryError {
    pub(super) fn binding(message: String, route: &str, conflicts: &[&str]) -> Self {
        Self {
            message,
            manifests: Arc::default(),
            binding: Some(Box::new(FailedBinding {
                route: route.to_owned(),
                conflicts: conflicts.iter().map(|path| (*path).to_owned()).collect(),
                parent_routes: Routes::default(),
                parents: BTreeMap::new(),
            })),
        }
    }

    /// Attempted inputs are notification routes only, never semantic bindings.
    pub fn routes_manifest(&self, name: &str) -> bool {
        self.manifests.routes(name)
    }

    pub fn is_binding_failure(&self) -> bool {
        self.binding.is_some()
    }

    pub fn contains_source(&self, name: &str) -> bool {
        self.binding.as_ref().is_some_and(|binding| {
            binding.route == name
                || binding.conflicts.iter().any(|path| path == name)
                || binding.parents.contains_key(name)
        })
    }

    pub fn routes_source(&self, name: &str) -> bool {
        self.contains_source(name)
            || self.binding.as_ref().is_some_and(|binding| {
                possible_route(&binding.route, name) || binding.parent_routes.candidate(name)
            })
    }

    /// Failed acquisition cannot authorize a view. Only its observed module
    /// edges can tell us whether an overlay edit might remove the failure.
    pub fn declarations(&self, name: &str) -> Option<&ModuleDeclarations> {
        self.binding.as_ref()?.parents.get(name)
    }
}

impl From<String> for DiscoveryError {
    fn from(message: String) -> Self {
        Self {
            message,
            manifests: Arc::default(),
            binding: None,
        }
    }
}

/// A complete replacement for one root's graph, plus physical disk observations.
/// Dropping it has no effect on the shared database. Only `commit` assigns live IDs.
pub struct DiscoveredGraphDelta {
    root: PathBuf,
    graph: PackageGraph<String>,
    standalone: Standalone,
    manifests: Arc<ManifestPaths>,
    declarations: Option<Declarations>,
    exports: BTreeMap<String, ModuleIdentity>,
    export_inputs: ExportInputs,
    bases: BTreeMap<String, Option<Arc<str>>>,
    routes: Routes,
    topology: OverlayTopology,
}

/// One root's physical bindings. Outlines share their captured bytes for
/// comparison only. The physical database selects the current effective text.
pub struct CommittedProjectGraph {
    root: PathBuf,
    graph: PackageGraph<FileId>,
    standalone: Standalone,
    pub(super) paths: Arc<BTreeSet<String>>,
    routes: Routes,
    manifests: Arc<ManifestPaths>,
    declarations: Option<Declarations>,
    exports: BTreeMap<FileId, ModuleIdentity>,
    export_inputs: ExportInputs,
    topology: OverlayTopology,
}

#[derive(Default)]
struct OverlayTopology {
    outlines: SourceCapture,
    aliases: BTreeMap<String, String>,
    lookup_bytes: BTreeMap<String, Option<usize>>,
}

/// Which input closure to assemble. The caller routes rootless files separately.
pub enum ProjectContext<'a> {
    Package(&'a PackageSelection),
    /// The caller supplies the open loose files assigned to this root, after resolving
    /// nested-root routing. Package-owned and unrelated physical files are not included.
    Loose(&'a BTreeSet<FileId>),
}

/// Retain open names independently: read-only tabs may lack a disk base
/// during publication replacement and must not supply overlay bytes.
pub struct OpenDocuments<'a> {
    pub paths: &'a [String],
    pub overlays: &'a BTreeMap<String, Arc<SourceFile>>,
}

/// Read a root's manifests, module trees, and exports without a live source database.
/// Supply a fresh `saved` selection for this attempt. Its observations are usable
/// only with the resulting delta and its unchanged overlay lifetimes.
/// Supply overlays by normalized absolute key; even overlays of external dependencies
/// must be supplied if open. Open local files get separate disk-base observations (or
/// absence) so closing an overlay never reveals its unsaved text as the base.
///
/// `previous` is the last committed graph of this root, if any. Paths no longer in the
/// graph lose their base only if disk absence is observed, not merely on detachment.
/// Syntax and missing modules remain
/// recoverable editor inputs. Manifest, declaration-tree and disk-read errors abort.
/// Report the resolved directory before loading the publication so a watcher can
/// observe repairs even when the first profile or declaration tree is malformed.
pub fn discover_project(
    root: &Path,
    documents: OpenDocuments<'_>,
    previous: Option<&CommittedProjectGraph>,
    declaration_scan: DeclarationScan,
    saved: &mut SavedInputs,
    observe_exports: impl FnOnce(&Path),
    cancel: &CancellationToken,
) -> Result<DiscoveredGraphDelta, DiscoveryError> {
    // A rootless document may sit directly on a Windows drive. Source
    // keys omit a final slash, which would make the drive relative.
    let key = absolute_key(root)?;
    let root = if cfg!(windows) && root.parent().is_none() {
        PathBuf::from(format!("{key}/"))
    } else {
        PathBuf::from(key)
    };
    if previous.is_some_and(|previous| previous.root != root) {
        return Err("previous discovery graph belongs to a different root"
            .to_owned()
            .into());
    }
    let prior = previous.map(|graph| &graph.topology.outlines);
    let mut reads = ManifestReads::default();
    let capture = if matches!(declaration_scan, DeclarationScan::Rootless) {
        Ok(None)
    } else {
        capture_project(
            &root,
            Some((documents.overlays, prior)),
            &mut reads,
            Some(saved),
            cancel,
        )
    };
    let manifests = Arc::new(ManifestPaths {
        routes: Routes::new(reads.names.iter().chain(&reads.aliases), cancel)?,
        directory_routes: Routes::new(reads.directories.iter(), cancel)?,
        reads,
    });
    capture
        .and_then(|capture| {
            if let Some(project) = &capture {
                observe_exports(&project.declarations.directory);
            }
            assemble(
                root,
                (documents, saved),
                previous,
                declaration_scan,
                capture,
                manifests.clone(),
                cancel,
            )
        })
        .map_err(|mut error| {
            error.manifests = manifests;
            error
        })
}

fn assemble(
    root: PathBuf,
    (OpenDocuments { paths, overlays }, saved): (OpenDocuments<'_>, &mut SavedInputs),
    previous: Option<&CommittedProjectGraph>,
    declaration_scan: DeclarationScan,
    capture: Option<ProjectCapture>,
    manifests: Arc<ManifestPaths>,
    cancel: &CancellationToken,
) -> Result<DiscoveredGraphDelta, DiscoveryError> {
    let mut bases = BTreeMap::new();
    let mut exports = BTreeMap::new();
    let (graph, declarations, topology) = if let Some(mut capture) = capture {
        let required = capture.declarations.required
            && matches!(declaration_scan, DeclarationScan::RequireConfigured);
        let (declarations, evidence, profile) =
            capture
                .declarations
                .load_exports(&capture.graph, required, cancel)?;
        capture.declarations.profile = profile;
        capture.declarations.host.publish(evidence);
        if let Some(previous) = previous.and_then(|graph| graph.declarations.as_ref()) {
            capture.declarations.host.reuse(&previous.host);
        }
        for path in capture.graph.owners.keys() {
            check_cancel(cancel)?;
            let text = if overlays.contains_key(path) {
                capture.lookups.covered_bases.remove(path)
            } else {
                capture.sources.get(path).map(|file| file.text().clone())
            };
            bases.insert(path.clone(), text);
        }
        for export in declarations {
            check_cancel(cancel)?;
            let path = absolute_key(Path::new(&export.key))?;
            // A declared local module takes precedence over the export at the same path.
            if !capture.graph.owners.contains_key(&path) {
                if exports.insert(path.clone(), export.module).is_some() {
                    return Err(format!("{path}: duplicate export path").into());
                }
                bases.insert(path, Some(export.text.into()));
            }
        }
        (
            capture.graph,
            Some(capture.declarations),
            OverlayTopology {
                outlines: capture.sources,
                aliases: capture.lookups.aliases,
                lookup_bytes: capture.lookups.bytes,
            },
        )
    } else {
        (
            PackageGraph {
                nodes: BTreeMap::new(),
                owners: BTreeMap::new(),
            },
            None,
            OverlayTopology::default(),
        )
    };
    let rootless = matches!(declaration_scan, DeclarationScan::Rootless);
    let belongs = |path: &Path| {
        if rootless {
            path.parent() == Some(&root)
        } else {
            path.starts_with(&root)
        }
    };
    let standalone = if declarations.is_none() {
        Standalone::capture(
            paths
                .iter()
                .map(String::as_str)
                .filter(|name| belongs(Path::new(name))),
            (!rootless).then_some(root.as_path()),
            &mut bases,
            cancel,
        )?
    } else {
        Standalone::default()
    };
    let mut loose = overlays
        .keys()
        .filter(|path| {
            let path = Path::new(path);
            path.is_absolute() && belongs(path)
        })
        .filter(|path| !bases.contains_key(*path) && standalone.can_read_base(path))
        .peekable();
    if loose.peek().is_some() {
        let volume = root.ancestors().last().expect("absolute path has a root");
        let disk = FilesystemSources::new(volume).map_err(display_error)?;
        // Loose buffers do not supply package bindings. Observe their bases
        // separately; check conflicting spellings only for actual loose edits.
        let observed = loose
            .map(|path| {
                let relative = Path::new(path)
                    .strip_prefix(volume)
                    .map_err(display_error)?;
                let relative = path_text(relative)?.replace('\\', "/");
                let base = disk
                    .read_file(&relative, ModuleLimits::default().max_file_bytes, cancel)
                    .map_err(display_error)?;
                if let Some((source, handle)) = &base {
                    saved.observe(path, path, overlays[path].revision(), source, handle);
                }
                Ok((path.clone(), base.map(|(source, _)| source.text)))
            })
            .collect::<Result<Vec<_>, DiscoveryError>>()?;
        bases.extend(observed);
    }
    // Include loose overlays before adding tombstones for detached paths.
    // An alternate spelling of the folder itself need not pass starts_with.
    let routes = Routes::new(bases.keys().chain(topology.lookup_bytes.keys()), cancel)?;
    if let Some(previous) = previous {
        for path in previous.paths.iter() {
            check_cancel(cancel)?;
            if bases.contains_key(path) {
                continue;
            }
            if previous.standalone.selection(path).is_some() {
                // A detached publication may have been replaced by a link.
                if !matches!(verify_route(Path::new(path), cancel), Ok(true)) {
                    bases.insert(path.clone(), None);
                }
                continue;
            }
            match fs::metadata(path) {
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    bases.insert(path.clone(), None);
                }
                Err(error) => return Err(format!("{path}: {error}").into()),
                Ok(_) => {} // A path can leave this root's graph while another root still owns it.
            }
        }
    }
    let modules: BTreeSet<_> = exports.values().collect();
    if modules.len() != exports.len() {
        return Err("multiple exports have the same module identity"
            .to_owned()
            .into());
    }
    let export_inputs = modules
        .iter()
        .map(|module| module.package().clone())
        .collect();
    check_cancel(cancel)?;
    exports.extend(
        standalone
            .modules()
            .map(|(path, module)| (path.clone(), module.clone())),
    );
    Ok(DiscoveredGraphDelta {
        standalone,
        routes,
        root,
        graph,
        manifests,
        declarations,
        exports,
        export_inputs,
        bases,
        topology,
    })
}

impl DiscoveredGraphDelta {
    /// The normalized absolute workspace folder this delta was captured for.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Exact manifest candidates and standalone directories, including absent ones.
    pub fn standalone_watches(&self) -> &BTreeMap<PathBuf, WatchKind> {
        &self.standalone.watches
    }

    /// Check notifications received after the worker captured its inputs,
    /// including routes not known to the previous committed graph.
    pub fn observes(&self, name: &str) -> bool {
        self.standalone.observes(Path::new(name))
            || self.bases.contains_key(name)
            || self.topology.lookup_bytes.contains_key(name)
            || self.manifests.routes(name)
            || self.routes.candidate(name)
    }

    /// Disk paths observed by this scan, including explicit absence. The caller
    /// can reject a conflicting concurrent observation before committing the batch.
    pub fn observed_bases(&self) -> impl Iterator<Item = (&str, Option<&str>)> {
        self.bases
            .iter()
            .map(|(name, text)| (name.as_str(), text.as_deref()))
    }

    /// Module lookup paths for which the graph committed no physical base.
    pub fn unbound_lookups(&self) -> impl Iterator<Item = (&str, Option<usize>)> {
        self.topology
            .lookup_bytes
            .iter()
            .filter(|(path, _)| !self.bases.contains_key(*path))
            .map(|(path, bytes)| (path.as_str(), *bytes))
    }

    /// Install the validated observations without I/O or parsing. The single writer
    /// must check the root and its current discovery ID **before** calling this method.
    /// An error leaves the database unchanged. Replace the old graph only on success.
    /// Roots sharing a physical path share its latest accepted disk observation; the
    /// caller must route disk changes to every affected root.
    pub fn commit(
        self,
        sources: &mut SourceDatabase,
        cancel: &CancellationToken,
    ) -> Result<CommittedProjectGraph, DiscoveryError> {
        let paths = self
            .graph
            .owners
            .keys()
            .chain(self.exports.keys())
            .cloned()
            .collect();
        let ids = sources
            .apply_physical_bases(self.bases, cancel)
            .map_err(|error| DiscoveryError {
                message: display_error(error),
                manifests: self.manifests.clone(),
                binding: None,
            })?;
        let exports = self
            .exports
            .into_iter()
            .map(|(path, module)| (ids[&path], module))
            .collect();
        Ok(CommittedProjectGraph {
            standalone: self.standalone,
            root: self.root,
            routes: self.routes,
            graph: self.graph.bind_files(&ids),
            paths: Arc::new(paths),
            manifests: self.manifests,
            declarations: self.declarations,
            exports,
            export_inputs: self.export_inputs,
            topology: self.topology,
        })
    }
}

impl CommittedProjectGraph {
    /// The normalized absolute workspace folder, even when it has no project manifest.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Package selections that directly bind this file (not selections that merely import it).
    pub fn owners(&self, file: FileId) -> &[PackageSelection] {
        self.graph.owners.get(&file).map_or(&[], Vec::as_slice)
    }

    /// A flat module move changes the lookup directory for every external
    /// descendant, including children declared inside inline modules.
    pub(super) fn has_external_children(
        &self,
        file: FileId,
        cancel: &CancellationToken,
    ) -> Result<bool, String> {
        for owner in self.owners(file) {
            let files = &self.graph.nodes[owner].files;
            let parent = &files[&file];
            for (&other, module) in files {
                check_cancel(cancel)?;
                if other != file && module.is_within(parent) {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    /// Authored package name, physical module and workspace membership per binding.
    /// A shared document can have a different binding in each package.
    pub fn authored_modules(
        &self,
        file: FileId,
    ) -> impl Iterator<Item = (&str, &ModuleIdentity, bool)> {
        self.owners(file)
            .iter()
            .map(move |owner| {
                let node = &self.graph.nodes[owner];
                (owner.family.name(), &node.files[&file], node.member)
            })
            .chain(
                self.exports
                    .get(&file)
                    .map(|module| (module.package().as_str(), module, false)),
            )
    }

    /// Exact package identities reached by a manifest alias in this root.
    pub fn alias_targets<'a>(&'a self, name: &'a str) -> impl Iterator<Item = PackageId> + 'a {
        self.graph.nodes.values().flat_map(move |node| {
            let local = node
                .local
                .iter()
                .filter(move |(alias, _)| alias.eq_ignore_ascii_case(name))
                .map(|(_, target)| target.family.package_id());
            let exported = node
                .host_keys
                .iter()
                .filter(move |(alias, _)| alias.eq_ignore_ascii_case(name))
                .filter_map(|(_, key)| self.declarations.as_ref()?.profile.target(key));
            local.chain(exported)
        })
    }

    /// The same selection used for semantic inputs, including restricted exports.
    pub fn std_profiles(&self) -> impl Iterator<Item = Profile> {
        self.declarations
            .iter()
            .map(|d| d.profile.standard)
            .chain(self.standalone.profiles())
    }

    /// The selected physical SDK publication, including one awaiting repair.
    pub fn standalone_selection(&self, name: &str) -> Option<&Path> {
        self.standalone.selection(name)
    }

    /// A generated tab can retain its selection even after losing its disk base.
    pub fn standalone_failure(&self, name: &str) -> Option<String> {
        self.standalone.failure(name)
    }

    /// All available package contexts, including external local dependencies.
    pub fn selections(&self) -> impl Iterator<Item = &PackageSelection> {
        self.graph.nodes.keys()
    }

    /// Physical package and exported declaration bindings in this committed root.
    /// Some paths may have no current source; check the matching physical snapshot.
    pub fn bound_files(&self) -> impl Iterator<Item = FileId> + '_ {
        self.graph.owners.keys().chain(self.exports.keys()).copied()
    }

    /// Physical members of this package, without dependencies or exports. May include a
    /// reserved root whose text is missing from the current physical snapshot.
    pub fn owned_files(
        &self,
        selection: &PackageSelection,
    ) -> Option<impl Iterator<Item = FileId> + '_> {
        self.graph
            .nodes
            .get(selection)
            .map(|node| node.files.keys().copied())
    }

    /// Whether this path is a graph member, manifest input, or under the export directory.
    /// Unowned loose paths are routed by the caller using `root` instead.
    pub fn contains_path(&self, name: &str) -> bool {
        normalize_source_name(name).is_ok_and(|name| {
            self.paths.contains(&name)
                || self.topology.aliases.contains_key(&name)
                || self.manifests.reads.names.contains(&name)
                || self.topology.lookup_bytes.contains_key(&name)
                || self.contains_declaration_path(&name)
        })
    }

    /// A notification or new overlay may require acquisition. A candidate
    /// is not proof of membership and must never grant editability.
    pub fn routes_path(&self, name: &str) -> bool {
        self.contains_path(name)
            || self.standalone.observes(Path::new(name))
            || normalize_source_name(name).is_ok_and(|name| {
                self.routes.candidate(&name) || self.manifests.routes.candidate(&name)
            })
    }

    /// Route an event for a manifest or its sibling lock file.
    pub fn routes_manifest(&self, name: &str) -> bool {
        normalize_source_name(name).is_ok_and(|name| self.manifests.routes(&name))
    }

    /// Number of bytes returned by a declared module lookup. A missing
    /// candidate is recorded separately from a path outside this capture.
    pub fn lookup_bytes(&self, name: &str) -> Option<Option<usize>> {
        let name = self.topology.aliases.get(name).map_or(name, String::as_str);
        self.topology.lookup_bytes.get(name).copied()
    }

    /// Whether an overlay must supply updated module declarations for this file.
    pub fn inspects_overlay(&self, file: &SourceFile) -> bool {
        self.topology.outlines.contains_key(file.name())
    }

    /// Check whether the edited source can keep its captured bindings. An
    /// unbound lookup, reserved source without text, or export needs discovery.
    pub fn reuses_overlay(
        &self,
        file: &SourceFile,
        declarations: Option<&ModuleDeclarations>,
    ) -> bool {
        let Some(expected) = self.topology.outlines.get(file.name()) else {
            return !self.contains_path(file.name());
        };
        file.text().len() <= ModuleLimits::default().max_file_bytes
            && declarations == Some(expected.declarations())
    }

    /// Whether this absolute path or local file URI was a manifest input (including the
    /// root's manifest path when there is no manifest yet).
    pub fn contains_manifest_path(&self, name: &str) -> bool {
        normalize_source_name(name).is_ok_and(|name| self.manifests.reads.names.contains(&name))
    }

    /// The declaration directory to watch, when a project manifest was loaded.
    pub fn declaration_directory(&self) -> Option<&Path> {
        self.declarations
            .as_ref()
            .map(|declarations| declarations.directory.as_path())
    }

    /// Whether the path belongs to the declaration tree or its sibling profile.
    pub fn contains_declaration_path(&self, name: &str) -> bool {
        if self.standalone.contains_declaration_path(name) {
            return true;
        }
        let Some(directory) = self
            .declaration_directory()
            .and_then(|path| absolute_key(path).ok())
        else {
            return false;
        };
        normalize_source_name(name).is_ok_and(|name| declaration_path(directory, name))
    }

    /// Assemble an immutable context from a matching shared physical snapshot. Package
    /// contexts include only their local dependency closure, and loose contexts only the
    /// supplied in-root files. Both include this root's exports and selected built-in libraries.
    /// Text, physical IDs and file revisions are preserved; logical bindings and package
    /// scopes (including manifest aliases) are local to the returned snapshot.
    pub fn project_inputs(
        &self,
        physical: &SourceSnapshot,
        context: ProjectContext<'_>,
        cancel: &CancellationToken,
    ) -> Result<SourceSnapshot, ProjectionError> {
        if let ProjectContext::Loose(files) = &context
            && let Some(key) = files
                .iter()
                .find_map(|id| self.standalone.selection(physical.file(*id)?.name()))
        {
            if files.iter().any(|id| {
                physical
                    .file(*id)
                    .and_then(|f| self.standalone.selection(f.name()))
                    != Some(key)
            }) {
                return Err("mixed standalone publications".to_owned().into());
            }
            return self.standalone.snapshot(key, physical, files, cancel);
        }
        let (selections, loose) = match context {
            ProjectContext::Package(selection) => (self.graph.closure(selection, cancel)?, None),
            ProjectContext::Loose(files) => (BTreeSet::new(), Some(files)),
        };
        // Shared bases can be removed by another root's newer disk observation. Don't
        // offer an alias from an export that isn't present in this snapshot.
        let exports;
        let export_inputs = if self.declarations.is_none()
            || self.exports.keys().all(|id| physical.file(*id).is_some())
        {
            &self.export_inputs
        } else {
            exports = self
                .exports
                .iter()
                .filter(|(id, _)| physical.file(**id).is_some())
                .map(|(_, module)| module.package().clone())
                .collect();
            &exports
        };
        Projection {
            graph: &self.graph,
            declarations: self.declarations.as_ref(),
            exports: export_inputs,
            files: Some(loose.unwrap_or(&BTreeSet::new())),
        }
        .snapshot(
            physical,
            selections,
            |file| {
                self.declarations
                    .as_ref()
                    .and_then(|_| self.exports.get(&file.id()).cloned())
                    .or_else(|| {
                        (loose.is_some_and(|ids| ids.contains(&file.id()))
                            && Path::new(file.name()).starts_with(&self.root))
                        .then(|| file.module_identity().clone())
                    })
            },
            cancel,
        )
    }
}

#[cfg(test)]
mod tests;
