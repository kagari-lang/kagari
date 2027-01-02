//! Shared package acquisition and context assembly for both editor entrypoints.

use super::{
    ProjectionError,
    discovery::DiscoveryError,
    host_checks::{HostChecks, Published},
    local::{EffectiveSources, Lookups, PackageGraph, SourceCapture},
    physical::{
        notification_key,
        routes::{Candidates, Routes},
        saved::SavedInputs,
    },
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, PackageId},
};
use kagari_core_source::{ALLOC_PACKAGE_ID, CORE_PACKAGE_ID, add_foundation};
use kagari_hir::host_declarations::Evidence;
use kagari_package::{
    error::PackageError,
    filesystem::{FilesystemSources, read_declaration_project},
    graph::{GraphLimits, resolve_local_sources},
    identity::{PackageFamily, PackageSelection, SourceRevision},
    input::InputTree,
    manifest::MANIFEST_NAME,
    modules::{SourceInput, SourceText},
    workspace::WorkspaceInputs,
};
use kagari_source::{
    declaration_tree::profile,
    identity::FileId,
    package::{PackageEnvironment, PackageScope},
    source::SourceFile,
    source_database::{CapturedSource, SourceSnapshot, normalize_source_name},
};
use kagari_std_source::{STD_PACKAGE_ID, add_standard_defaults, profile::Profile};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    fmt::Display,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::Arc,
};

pub(super) struct ProjectCapture {
    pub(super) volume: PathBuf,
    pub(super) disk: FilesystemSources,
    pub(super) graph: PackageGraph<String>,
    pub(super) sources: SourceCapture,
    pub(super) lookups: Lookups,
    pub(super) declarations: Declarations,
}

pub(super) struct Declarations {
    pub(super) directory: PathBuf,
    pub(super) required: bool,
    pub(super) standalone: bool,
    pub(super) imports: BTreeMap<PackageId, BTreeMap<String, PackageId>>,
    pub(super) profile: ExportProfile,
    pub(super) host: HostChecks,
}

#[derive(Default, PartialEq, Eq)]
pub(super) struct ExportProfile {
    pub(super) standard: Profile,
    packages: Option<profile::PackageProjection>,
}

impl ExportProfile {
    pub(super) fn target(&self, key: &str) -> Option<PackageId> {
        match &self.packages {
            Some(projection) if !projection.native_only => projection.hosts.get(key).cloned(),
            _ => Some(PackageId::new(key)),
        }
    }

    fn add_imports(
        &self,
        owner: &PackageId,
        aliases: &mut BTreeMap<String, PackageId>,
        exports: &ExportInputs,
    ) -> Result<(), String> {
        if let Some(imports) = self.packages.as_ref().and_then(|p| p.imports.get(owner)) {
            for (name, target) in imports {
                if (exports.contains(target)
                    || (target.as_str() == STD_PACKAGE_ID && !self.standard.is_empty()))
                    && aliases
                        .insert(name.clone(), target.clone())
                        .is_some_and(|old| old != *target)
                {
                    return Err(format!("conflicting projected import {name} for {owner}"));
                }
            }
        }
        Ok(())
    }
}

pub(super) type Overlays = BTreeMap<String, Arc<SourceFile>>;

#[derive(Debug, Default)]
pub(super) struct ManifestReads {
    pub(super) names: BTreeSet<String>,
    pub(super) aliases: BTreeSet<String>,
    pub(super) directories: BTreeSet<String>,
}

impl ManifestReads {
    fn approved(&mut self, path: &Path) {
        if let Some(name) = notification_key(path)
            && !self.names.contains(&name)
        {
            self.aliases.insert(name);
        }
    }

    fn missing(&mut self, disk: &FilesystemSources, path: &str) {
        if let Some((parent, leaf)) = path.rsplit_once('/')
            && let Ok(Some(directory)) = disk.canonical_path(parent)
        {
            self.approved(&directory.join(leaf));
        }
    }

    fn failed(&mut self, disk: &FilesystemSources, path: &str) {
        if let Ok(Some(approved)) = disk.canonical_path(path) {
            self.approved(&approved);
        } else {
            self.missing(disk, path);
        }
    }
}

/// Tracks the manifest paths used by package resolution, including external
/// dependency workspaces whose manifest is not next to a module source.
struct ManifestInputs<'a> {
    disk: &'a FilesystemSources,
    volume: &'a Path,
    paths: RefCell<&'a mut ManifestReads>,
}

impl SourceInput for ManifestInputs<'_> {
    fn read(
        &self,
        path: &str,
        max_bytes: usize,
        cancel: &CancellationToken,
    ) -> Result<Option<SourceText>, PackageError> {
        let name =
            absolute_key(&self.volume.join(path)).map_err(|message| PackageError::Input {
                origin: path.into(),
                range: None,
                message,
            })?;
        let mut paths = self.paths.borrow_mut();
        paths.names.insert(name);
        let result = self.disk.read(path, max_bytes, cancel);
        match &result {
            Ok(Some(source)) => paths.approved(Path::new(&source.key)),
            Ok(None) => paths.missing(self.disk, path),
            Err(_) if cancel.check().is_ok() => paths.failed(self.disk, path),
            _ => {}
        }
        result
    }
}

impl InputTree for ManifestInputs<'_> {
    fn package_family(&self, key: &str, name: &str) -> Result<PackageFamily, PackageError> {
        self.disk.package_family(key, name)
    }

    fn directories(
        &self,
        path: &str,
        max_entries: usize,
        cancel: &CancellationToken,
    ) -> Result<Vec<String>, PackageError> {
        // Even an empty or missing listing can acquire new glob members.
        let mut paths = self.paths.borrow_mut();
        if let Ok(name) = absolute_key(&self.volume.join(path)) {
            paths.directories.insert(name);
        }
        self.disk
            .list_directories(path, max_entries, cancel, |directory| {
                if let Some(name) = notification_key(directory) {
                    paths.directories.insert(name);
                }
            })
    }
}

pub(super) fn capture_project(
    root: &Path,
    overlays: Option<(&Overlays, Option<&SourceCapture>)>,
    manifests: &mut ManifestReads,
    saved: Option<&mut SavedInputs>,
    cancel: &CancellationToken,
) -> Result<Option<ProjectCapture>, DiscoveryError> {
    check_cancel(cancel)?;
    let manifest_path = root.join(MANIFEST_NAME);
    manifests.names.insert(absolute_key(&manifest_path)?);
    // Explicit project edges can reach other local packages on this volume.
    let volume = root
        .ancestors()
        .last()
        .ok_or_else(|| "project root is empty".to_owned())?;
    let disk = FilesystemSources::new(volume).map_err(display_error)?;
    let directory =
        path_text(root.strip_prefix(volume).map_err(display_error)?)?.replace('\\', "/");
    let relative = || {
        if directory.is_empty() {
            MANIFEST_NAME.to_owned()
        } else {
            format!("{directory}/{MANIFEST_NAME}")
        }
    };
    if let Err(error) = fs::symlink_metadata(&manifest_path) {
        if error.kind() == ErrorKind::NotFound {
            manifests.missing(&disk, &relative());
            return Ok(None);
        }
        manifests.failed(&disk, &relative());
        return Err(format!("{}: {error}", manifest_path.display()).into());
    }
    let (manifest, export_directory) =
        read_declaration_project(&manifest_path, cancel).map_err(|error| {
            if cancel.check().is_ok() {
                manifests.failed(&disk, &relative());
            }
            display_error(error)
        })?;
    let input = ManifestInputs {
        disk: &disk,
        volume,
        paths: RefCell::new(manifests),
    };
    let limits = GraphLimits::default();
    let project = WorkspaceInputs::load(
        &input,
        &directory,
        limits.workspace,
        Default::default(),
        cancel,
    )
    .map_err(display_error)?;
    let packages =
        resolve_local_sources(&input, &project, limits, cancel).map_err(display_error)?;
    let members = project
        .members
        .values()
        .map(|member| PackageSelection {
            family: member.family.clone(),
            version: member.manifest.version.clone(),
            revision: SourceRevision::Local,
        })
        .collect();

    let empty = Overlays::new();
    let effective = EffectiveSources {
        disk: &disk,
        volume,
        overlays: overlays.map_or(&empty, |(open, _)| open),
        previous: overlays.and_then(|(_, previous)| previous),
        saved: saved.map(RefCell::new),
        candidates: overlays
            .map(|(open, _)| Candidates::new(open, cancel))
            .transpose()?,
        lookups: RefCell::default(),
        read_error: RefCell::default(),
    };
    let (graph, sources) = PackageGraph::discover(packages, &members, &effective, cancel)?;
    if overlays.is_some()
        && let Some(mut error) = effective.read_error.into_inner()
    {
        if let Some(binding) = &mut error.binding {
            // Before the first commit even a closed external parent needs a
            // route: opening it can remove the edge to a conflicting child.
            binding.parent_routes = Routes::new(sources.keys(), cancel)?;
            for (path, outline) in sources {
                check_cancel(cancel)?;
                if effective.overlays.contains_key(&path) {
                    binding.parents.insert(path, outline.declarations().clone());
                }
            }
        }
        return Err(error);
    }
    let lookups = effective.lookups.into_inner();
    // A physical source can have separate owners, but never two bindings in
    // the same importing closure. Package resolution checks family conflicts.
    if graph.owners.values().any(|owners| owners.len() > 1) {
        for root in &members {
            graph.bindings(&graph.closure(root, cancel)?)?;
        }
    }
    let imports = manifest
        .declaration_imports
        .into_iter()
        .map(|(importer, aliases)| {
            let aliases = aliases
                .into_iter()
                .map(|(alias, target)| (alias, PackageId::from(target)))
                .collect();
            (PackageId::from(importer), aliases)
        })
        .collect();
    Ok(Some(ProjectCapture {
        volume: volume.to_path_buf(),
        disk,
        graph,
        sources,
        lookups,
        declarations: Declarations {
            directory: export_directory,
            standalone: false,
            required: manifest.declarations_dir.is_some(),
            imports,
            profile: ExportProfile::default(),
            host: HostChecks::default(),
        },
    }))
}

impl Declarations {
    pub(super) fn load_exports<K>(
        &self,
        graph: &PackageGraph<K>,
        required: bool,
        cancel: &CancellationToken,
    ) -> Result<(Vec<CapturedSource>, Published, ExportProfile), String> {
        check_cancel(cancel)?;
        let publication = if self.standalone {
            profile::capture_standalone(&self.directory)
        } else {
            profile::capture(&self.directory, required)
        }
        .map_err(display_error)?;
        let generated = publication.documents;
        let selection = match publication.modules {
            None => Profile::default(),
            Some(names) => Profile::from_names(names.iter().map(String::as_str))
                .map_err(|e| format!("{}: {e}", profile::path(&self.directory).display()))?,
        };
        let mut evidence = Published::new();
        let local_packages: BTreeSet<_> =
            graph.nodes.keys().map(|s| s.family.package_id()).collect();
        for source in &generated {
            check_cancel(cancel)?;
            let package = source.module.package();
            if local_packages.contains(package) {
                return Err(format!(
                    "{}: export shares package identity {} with project sources",
                    source.display_name,
                    package.as_str()
                ));
            }
            if matches!(
                package.as_str(),
                CORE_PACKAGE_ID | ALLOC_PACKAGE_ID | STD_PACKAGE_ID
            ) {
                return Err(format!(
                    "{}: export uses reserved bundled package {}",
                    source.display_name,
                    package.as_str()
                ));
            }
            // Read the published base before an overlay can hide its marker.
            // A malformed marker blocks queries just like a stale signature.
            if let Some(marker) = Evidence::parse(&source.text).transpose() {
                evidence.insert(source.module.clone(), marker);
            }
        }
        if let Some(packages) = &publication.packages {
            let available = generated
                .iter()
                .map(|source| source.module.package())
                .collect::<BTreeSet<_>>();
            if self.standalone
                && (!packages.native_only
                    || packages.imports.keys().any(|id| !available.contains(id)))
            {
                return Err("expected native provider imports for a standalone export".into());
            }
            for target in packages.hosts.values().chain(
                packages
                    .imports
                    .values()
                    .flat_map(|aliases| aliases.values()),
            ) {
                check_cancel(cancel)?;
                if !(available.contains(target)
                    || (target.as_str() == STD_PACKAGE_ID && !selection.is_empty()))
                {
                    return Err(format!("missing exported package {target}"));
                }
            }
        }
        Ok((
            generated,
            evidence,
            ExportProfile {
                standard: selection,
                packages: publication.packages,
            },
        ))
    }
}

pub(super) type ExportInputs = BTreeSet<PackageId>;

pub(super) fn mount(
    source: SourceSnapshot,
    profile: Profile,
    importers: &BTreeSet<PackageId>,
    cancel: &CancellationToken,
) -> Result<SourceSnapshot, String> {
    let mut assembly = source.assembly();
    add_foundation(&mut assembly);
    if !profile.is_empty() {
        assembly.add_files(profile.documents());
        add_standard_defaults(&mut assembly, importers);
    }
    assembly.finish(cancel).map_err(display_error)
}

pub(super) struct Projection<'a> {
    pub(super) graph: &'a PackageGraph<FileId>,
    pub(super) declarations: Option<&'a Declarations>,
    pub(super) exports: &'a ExportInputs,
    // None requests a full export audit. Otherwise check only the selected
    // packages and the consumers or exports explicitly opened in this view.
    pub(super) files: Option<&'a BTreeSet<FileId>>,
}

impl Projection<'_> {
    pub(super) fn snapshot(
        &self,
        physical: &SourceSnapshot,
        selections: BTreeSet<&PackageSelection>,
        mut other_binding: impl FnMut(&SourceFile) -> Option<ModuleIdentity>,
        cancel: &CancellationToken,
    ) -> Result<SourceSnapshot, ProjectionError> {
        let bindings = self.graph.bindings(&selections)?;
        let profile = self
            .declarations
            .map(|d| d.profile.standard)
            .unwrap_or_default();
        let packages = self.packages(&selections, profile, cancel)?;
        let source = physical
            .project_modules(
                |file| {
                    if self.graph.owners.contains_key(&file.id()) {
                        bindings.get(&file.id()).map(|module| (*module).clone())
                    } else {
                        other_binding(file)
                    }
                },
                packages,
                cancel,
            )
            .map_err(display_error)?;
        let mut importers = BTreeSet::new();
        let standalone = self.declarations.is_some_and(|d| d.standalone);
        if standalone || !profile.is_empty() {
            importers.extend(
                selections
                    .iter()
                    .map(|selection| selection.family.package_id()),
            );
            // Loose documents are consumers; declaration exports are providers.
            for file in source.files() {
                check_cancel(cancel)?;
                let owner = file.module_identity().package();
                if !self.graph.owners.contains_key(&file.id()) && !self.exports.contains(owner) {
                    importers.insert(owner.clone());
                }
            }
        }
        let source = if standalone {
            let mut assembly = source.assembly();
            let aliases: BTreeMap<_, _> = self
                .exports
                .iter()
                .map(|id| (id.as_str().to_owned(), id.clone()))
                .collect();
            assembly.add_aliases(&importers, &aliases);
            assembly.finish(cancel).map_err(display_error)?
        } else {
            source
        };
        let source = mount(source, profile, &importers, cancel)?;
        if let Some(declarations) = self.declarations {
            let roots = self.files.map(|files| {
                selections
                    .iter()
                    .map(|selection| selection.family.package_id())
                    .chain(
                        files
                            .iter()
                            .filter_map(|file| source.file(*file))
                            .map(|file| file.module_identity().package().clone()),
                    )
            });
            let result = declarations
                .host
                .validate(&source, self.exports, roots, cancel);
            check_cancel(cancel)?;
            result.map_err(|message| ProjectionError::StaleHost {
                message,
                files: source.files().map(|file| file.id()).collect(),
            })?;
        }
        Ok(source)
    }

    fn packages(
        &self,
        selections: &BTreeSet<&PackageSelection>,
        profile: Profile,
        cancel: &CancellationToken,
    ) -> Result<PackageEnvironment, String> {
        let available_exports = |aliases: &BTreeMap<String, PackageId>, include_std: bool| {
            aliases
                .iter()
                .filter(|(_, target)| {
                    self.exports.contains(*target)
                        || (include_std && target.as_str() == STD_PACKAGE_ID)
                })
                .map(|(alias, target)| (alias.clone(), target.clone()))
                .collect::<BTreeMap<_, _>>()
        };
        let mut scopes = BTreeMap::new();
        // Explicit provider imports are validated before the assembler
        // attaches embedded documents and consumer defaults.
        if !profile.is_empty() {
            scopes.insert(PackageId::new(STD_PACKAGE_ID), PackageScope::default());
        }
        for importer in self.exports {
            check_cancel(cancel)?;
            let mut dependency_aliases = self
                .declarations
                .and_then(|decl| decl.imports.get(importer))
                .map_or_else(BTreeMap::new, |imports| {
                    available_exports(imports, !profile.is_empty())
                });
            if let Some(decl) = self.declarations {
                decl.profile
                    .add_imports(importer, &mut dependency_aliases, self.exports)?;
            }
            scopes.insert(
                importer.clone(),
                PackageScope {
                    dependency_aliases: dependency_aliases.into(),
                    prelude: None,
                    selection_fingerprint: None,
                    test: false,
                },
            );
        }
        for selection in selections {
            check_cancel(cancel)?;
            let node = &self.graph.nodes[selection];
            let mut dependency_aliases = node
                .host_keys
                .iter()
                .filter_map(|(alias, key)| {
                    let target = self.declarations?.profile.target(key)?;
                    self.exports
                        .contains(&target)
                        .then(|| (alias.clone(), target))
                })
                .collect::<BTreeMap<_, _>>();
            // Selection, not the presence of a root file, determines local edges.
            dependency_aliases.extend(
                node.local
                    .iter()
                    .map(|(alias, target)| (alias.clone(), target.family.package_id())),
            );
            let owner = selection.family.package_id();
            if let Some(decl) = self.declarations {
                decl.profile
                    .add_imports(&owner, &mut dependency_aliases, self.exports)?;
            }
            scopes.insert(
                owner,
                PackageScope {
                    dependency_aliases: dependency_aliases.into(),
                    prelude: None,
                    selection_fingerprint: Some(selection.fingerprint()),
                    test: false,
                },
            );
        }
        PackageEnvironment::from_projection(scopes).map_err(display_error)
    }
}

pub(super) fn absolute_key(path: &Path) -> Result<String, String> {
    if !path.is_absolute() {
        return Err(format!(
            "{}: expected an absolute local path",
            path.display()
        ));
    }
    normalize_source_name(path_text(path)?).map_err(display_error)
}

pub(super) fn path_text(path: &Path) -> Result<&str, String> {
    path.to_str()
        .ok_or_else(|| format!("{}: path is not UTF-8", path.display()))
}

pub(super) fn check_cancel(cancel: &CancellationToken) -> Result<(), String> {
    cancel
        .check()
        .map_err(|_| "project input operation cancelled".into())
}

pub(super) fn display_error(error: impl Display) -> String {
    error.to_string()
}
