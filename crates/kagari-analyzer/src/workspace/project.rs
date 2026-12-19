//! Shared package acquisition and context assembly for both editor entrypoints.

use super::{
    ProjectionError,
    host_checks::{HostChecks, Published},
    local::{EffectiveSources, PackageGraph, SourceCapture},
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
    declaration_tree::load,
    identity::FileId,
    package::{PackageEnvironment, PackageScope},
    source::SourceFile,
    source_database::{CapturedSource, SourceSnapshot, normalize_source_name},
};
use kagari_std_source::LIBRARY;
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
    pub(super) lookup_bytes: BTreeMap<String, Option<usize>>,
    pub(super) manifests: BTreeSet<String>,
    pub(super) declarations: Declarations,
}

pub(super) struct Declarations {
    pub(super) directory: PathBuf,
    pub(super) required: bool,
    imports: BTreeMap<PackageId, BTreeMap<String, PackageId>>,
    pub(super) host: HostChecks,
}

pub(super) type Overlays = BTreeMap<String, Arc<SourceFile>>;

/// Tracks the manifest paths used by package resolution, including external
/// dependency workspaces whose manifest is not next to a module source.
struct ManifestInputs<'a> {
    disk: &'a FilesystemSources,
    volume: &'a Path,
    paths: RefCell<BTreeSet<String>>,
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
        self.paths.borrow_mut().insert(name);
        self.disk.read(path, max_bytes, cancel)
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
        self.disk.directories(path, max_entries, cancel)
    }
}

pub(super) fn capture_project(
    root: &Path,
    overlays: Option<&Overlays>,
    cancel: &CancellationToken,
) -> Result<Option<ProjectCapture>, String> {
    check_cancel(cancel)?;
    let manifest_path = root.join(MANIFEST_NAME);
    match fs::symlink_metadata(&manifest_path) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("{}: {error}", manifest_path.display())),
        Ok(_) => {}
    }
    // Explicit project edges can reach other local packages on this volume.
    let volume = root.ancestors().last().ok_or("project root is empty")?;
    let disk = FilesystemSources::new(volume).map_err(display_error)?;
    let directory =
        path_text(root.strip_prefix(volume).map_err(display_error)?)?.replace('\\', "/");
    let (manifest, export_directory) =
        read_declaration_project(&manifest_path, cancel).map_err(display_error)?;
    let input = ManifestInputs {
        disk: &disk,
        volume,
        paths: RefCell::new([absolute_key(&manifest_path)?].into()),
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
    let manifests = input.paths.into_inner();
    let lookup_bytes = RefCell::default();
    let (graph, sources) = if let Some(overlays) = overlays {
        let effective = EffectiveSources {
            disk: &disk,
            volume,
            overlays,
            read_error: RefCell::default(),
            lookup_bytes: Some(&lookup_bytes),
        };
        let result = PackageGraph::discover(packages, &effective, volume, cancel)?;
        if let Some(error) = effective.read_error.into_inner() {
            return Err(error.to_string());
        }
        result
    } else {
        PackageGraph::discover(packages, &disk, volume, cancel)?
    };
    // A physical source can have separate owners, but never two bindings in
    // the same importing closure. Package resolution checks family conflicts.
    if graph.owners.values().any(|owners| owners.len() > 1) {
        for member in project.members.values() {
            let root = PackageSelection {
                family: member.family.clone(),
                version: member.manifest.version.clone(),
                revision: SourceRevision::Local,
            };
            graph.bindings(&graph.closure(&root, cancel)?)?;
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
        lookup_bytes: lookup_bytes.into_inner(),
        manifests,
        declarations: Declarations {
            directory: export_directory,
            required: manifest.declarations_dir.is_some(),
            imports,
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
    ) -> Result<(Vec<CapturedSource>, Published), String> {
        check_cancel(cancel)?;
        let generated = load(&self.directory, required).map_err(display_error)?;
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
            if matches!(package.as_str(), CORE_PACKAGE_ID | ALLOC_PACKAGE_ID) {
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
        Ok((generated, evidence))
    }
}

pub(super) struct ExportInputs {
    packages: BTreeSet<PackageId>,
    pub(super) aliases: BTreeMap<String, PackageId>,
    pub(super) prelude: Option<ModuleIdentity>,
}

impl ExportInputs {
    pub(super) fn new<'a>(
        effective: impl IntoIterator<Item = &'a ModuleIdentity>,
        mut published: impl FnMut(&ModuleIdentity) -> bool,
    ) -> Result<Self, String> {
        let packages = effective
            .into_iter()
            .map(|module| module.package().clone())
            .collect();
        let aliases = LIBRARY
            .offered_aliases_for(&mut published)
            .map_err(display_error)?;
        let mut prelude = None;
        for offered in LIBRARY.offered_preludes() {
            let offered = offered.map_err(display_error)?;
            if published(&offered) {
                prelude = Some(offered);
                break;
            }
        }
        Ok(Self {
            packages,
            aliases,
            prelude,
        })
    }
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
        let packages = self.packages(&selections, cancel)?;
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
        let defaults = !self.exports.aliases.is_empty() || self.exports.prelude.is_some();
        let mut importers = BTreeSet::new();
        if defaults {
            importers.extend(
                selections
                    .iter()
                    .map(|selection| selection.family.package_id()),
            );
            // Loose documents are consumers; declaration exports are providers.
            for file in source.files() {
                check_cancel(cancel)?;
                let owner = file.module_identity().package();
                if !self.graph.owners.contains_key(&file.id())
                    && !self.exports.packages.contains(owner)
                {
                    importers.insert(owner.clone());
                }
            }
        }
        let mut assembly = source.assembly();
        add_foundation(&mut assembly);
        if defaults {
            assembly.add_aliases(&importers, &self.exports.aliases);
            if let Some(prelude) = &self.exports.prelude {
                assembly.add_prelude(&importers, prelude);
            }
        }
        let source = assembly.finish(cancel).map_err(display_error)?;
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
                .validate(&source, &self.exports.packages, roots, cancel);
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
        cancel: &CancellationToken,
    ) -> Result<PackageEnvironment, String> {
        let available_exports = |aliases: &BTreeMap<String, PackageId>| {
            aliases
                .iter()
                .filter(|(_, target)| self.exports.packages.contains(*target))
                .map(|(alias, target)| (alias.clone(), target.clone()))
                .collect::<BTreeMap<_, _>>()
        };
        let mut scopes = BTreeMap::new();
        for importer in &self.exports.packages {
            check_cancel(cancel)?;
            let dependency_aliases = self
                .declarations
                .and_then(|decl| decl.imports.get(importer))
                .map_or_else(BTreeMap::new, available_exports);
            scopes.insert(
                importer.clone(),
                PackageScope {
                    dependency_aliases,
                    prelude: None,
                    selection_fingerprint: None,
                },
            );
        }
        for selection in selections {
            check_cancel(cancel)?;
            let node = &self.graph.nodes[selection];
            let mut dependency_aliases = available_exports(&node.exported);
            // Selection, not the presence of a root file, determines local edges.
            dependency_aliases.extend(
                node.local
                    .iter()
                    .map(|(alias, target)| (alias.clone(), target.family.package_id())),
            );
            scopes.insert(
                selection.family.package_id(),
                PackageScope {
                    dependency_aliases,
                    prelude: None,
                    selection_fingerprint: Some(selection.fingerprint()),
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
