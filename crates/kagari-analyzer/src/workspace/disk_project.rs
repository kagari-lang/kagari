//! Read-only project acquisition and explicit declaration-tree refresh for the editor.

mod local;

use self::local::LocalGraph;
use super::EditorWorkspace;
use kagari_common::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, PackageId},
};
use kagari_core_source::{add_foundation, packaged_modules};
use kagari_hir::analysis::{AnalysisDatabase, AnalysisSnapshot};
use kagari_package::{
    filesystem::{FilesystemSources, read_declaration_project},
    graph::{GraphLimits, resolve_local_sources},
    identity::{PackageSelection, SourceRevision},
    manifest::MANIFEST_NAME,
    workspace::WorkspaceInputs,
};
use kagari_source::{
    declaration_tree::load,
    identity::FileId,
    package::{PackageEnvironment, PackageScope},
    source_database::{CapturedSource, SourceDatabase, SourceSnapshot},
};
use kagari_std_source::LIBRARY;
use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    fmt::Display,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

/// The declaration directory and manifest-owned scopes selected at initialization.
/// Refresh never re-reads the project manifest or replaces editable documents.
pub(super) struct DiskProject {
    pub(super) directory: PathBuf,
    required: bool,
    graph: LocalGraph,

    // Definition tables and inline IDs are scoped to the importing selection;
    // edits and export rescans retain them, a new disk graph starts fresh.
    contexts: BTreeMap<Option<PackageSelection>, AnalysisDatabase>,
    declaration_imports: BTreeMap<PackageId, BTreeMap<String, PackageId>>,
}

struct ExportInputs {
    packages: BTreeSet<PackageId>,
    aliases: BTreeMap<String, PackageId>,
    prelude: Option<ModuleIdentity>,
}

impl EditorWorkspace {
    /// Opens a project at the selected local directory, or a standalone workspace
    /// if it has no `Kagari.toml`. Explicit paths and workspace membership follow
    /// package acquisition policy. No lock is read or written for editor analysis.
    pub fn from_disk(root: &Path, cancel: &CancellationToken) -> Result<Self, String> {
        let mut sources = SourceDatabase::new(path_text(root)?).map_err(display_error)?;
        let manifest_path = root.join(MANIFEST_NAME);
        match fs::symlink_metadata(&manifest_path) {
            Err(error) if error.kind() == ErrorKind::NotFound => {
                return Self::new(sources).map_err(display_error);
            }
            Err(error) => return Err(format!("{}: {error}", manifest_path.display())),
            Ok(_) => {}
        }
        // As in CLI acquisition, explicit project edges may reach other local
        // packages on this volume. The provider rejects escapes through symlinks.
        let volume = root.ancestors().last().ok_or("project root is empty")?;
        let input = FilesystemSources::new(volume).map_err(display_error)?;
        let directory = root.strip_prefix(volume).map_err(display_error)?;
        let directory = path_text(directory)?.replace('\\', "/");
        let (manifest, export_directory) =
            read_declaration_project(&manifest_path, cancel).map_err(display_error)?;
        let required = manifest.declarations_dir.is_some();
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
        let graph =
            LocalGraph::capture(packages, input, volume.to_path_buf(), &mut sources, cancel)?;
        // A physical document may belong to disjoint programs, never to two modules
        // in the same program. The package resolver already checks family conflicts.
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
        let declaration_imports: BTreeMap<_, BTreeMap<_, _>> = manifest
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

        let mut workspace = Self::new(sources).map_err(display_error)?;
        workspace.disk_project = Some(DiskProject {
            directory: export_directory,
            required,
            graph,

            contexts: BTreeMap::new(),
            declaration_imports,
        });
        workspace.refresh_declarations(cancel)?;
        Ok(workspace)
    }

    /// Whether this workspace acquired a project manifest from disk.
    pub fn is_disk_project(&self) -> bool {
        self.disk_project.is_some()
    }

    /// Directory to watch for exported declarations, if a project manifest was loaded.
    pub fn declaration_directory(&self) -> Option<&Path> {
        self.disk_project
            .as_ref()
            .map(|project| project.directory.as_path())
    }

    /// Captures the tree before replacing generated inputs. Returns whether the
    /// effective sources or implicit prelude selection changed.
    /// A standalone workspace returns `false`.
    pub fn refresh_declarations(&mut self, cancel: &CancellationToken) -> Result<bool, String> {
        let required = self
            .disk_project
            .as_ref()
            .is_some_and(|project| project.required);
        self.rescan_declarations(required, cancel)
    }

    /// Rescans after a filesystem notification. A publisher may temporarily remove
    /// even an explicitly configured directory while recreating its contents.
    pub fn refresh_watched_declarations(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<bool, String> {
        self.rescan_declarations(false, cancel)
    }

    fn rescan_declarations(
        &mut self,
        required: bool,
        cancel: &CancellationToken,
    ) -> Result<bool, String> {
        let Some(project) = &mut self.disk_project else {
            return Ok(false);
        };
        let generated = project.load_exports(required)?;
        cancel
            .check()
            .map_err(|_| "declaration refresh cancelled")?;
        let previous = self.sources.snapshot().revision();
        let had_aliases = project.published_aliases(&self.sources)?;
        let had_prelude = project.published_prelude(&self.sources)?;
        let installed = self
            .sources
            .replace_generated(generated, cancel)
            .map_err(display_error)?;
        // A rescan may change default aliases or prelude without changing effective bytes.
        Ok(previous != installed.revision()
            || had_aliases != project.published_aliases(&self.sources)?
            || had_prelude != project.published_prelude(&self.sources)?)
    }
}

impl DiskProject {
    pub(super) fn refresh_file(
        &mut self,
        file: FileId,
        sources: &mut SourceDatabase,
        buffers: &BTreeSet<String>,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        self.graph.refresh_file(file, sources, buffers, cancel)
    }

    pub(super) fn analyze_all(
        &self,
        analysis: &mut AnalysisDatabase,
        sources: &SourceDatabase,
        cancel: &CancellationToken,
    ) -> Result<AnalysisSnapshot, String> {
        let source = self.project_inputs(
            &sources.snapshot(),
            &self.export_inputs(sources)?,
            self.graph.nodes.keys().collect(),
            cancel,
        )?;
        analysis.snapshot(source, cancel).map_err(display_error)
    }

    pub(super) fn query_files<T>(
        &mut self,
        sources: &SourceDatabase,
        files: impl IntoIterator<Item = FileId>,
        cancel: &CancellationToken,
        mut query: impl FnMut(
            Option<PackageSelection>,
            BTreeSet<FileId>,
            &mut AnalysisDatabase,
            SourceSnapshot,
        ) -> Result<T, String>,
    ) -> Result<Vec<T>, String> {
        let mut groups = BTreeMap::<Option<PackageSelection>, BTreeSet<FileId>>::new();
        for file in files {
            if let Some(owners) = self.graph.owners.get(&file) {
                for owner in owners {
                    groups.entry(Some(owner.clone())).or_default().insert(file);
                }
            } else {
                groups.entry(None).or_default().insert(file);
            }
        }
        let physical = sources.snapshot();
        let exports = self.export_inputs(sources)?;
        groups
            .into_iter()
            .map(|(owner, files)| {
                let closure = match &owner {
                    Some(owner) => self.graph.closure(owner, cancel)?,
                    None => BTreeSet::new(),
                };
                let source = self.project_inputs(&physical, &exports, closure, cancel)?;
                let analysis = match self.contexts.entry(owner.clone()) {
                    Entry::Occupied(entry) => entry.into_mut(),
                    Entry::Vacant(entry) => {
                        entry.insert(AnalysisDatabase::new(sources.root()).map_err(display_error)?)
                    }
                };
                query(owner, files, analysis, source)
            })
            .collect()
    }

    fn project_inputs(
        &self,
        physical: &SourceSnapshot,
        exports: &ExportInputs,
        selections: BTreeSet<&PackageSelection>,
        cancel: &CancellationToken,
    ) -> Result<SourceSnapshot, String> {
        let bindings = self.graph.bindings(&selections)?;
        let packages = self.project_packages(exports, &selections, cancel)?;
        let source = physical
            .project_modules(
                |file| {
                    if self.graph.owners.contains_key(&file.id()) {
                        bindings.get(&file.id()).map(|module| (*module).clone())
                    } else {
                        Some(file.module_identity().clone())
                    }
                },
                packages,
                cancel,
            )
            .map_err(display_error)?;
        let have_defaults = !exports.aliases.is_empty() || exports.prelude.is_some();
        let mut importers = BTreeSet::new();
        if have_defaults {
            importers.extend(
                selections
                    .iter()
                    .map(|selection| selection.family.package_id()),
            );
            // Loose editor documents are consumers. Declaration exports are provider inputs.
            for file in source.files() {
                cancel.check().map_err(|_| "project analysis cancelled")?;
                let owner = file.module_identity().package();
                if !self.graph.owners.contains_key(&file.id()) && !exports.packages.contains(owner)
                {
                    importers.insert(owner.clone());
                }
            }
        }
        let mut assembly = source.assembly();
        add_foundation(&mut assembly);
        if have_defaults {
            assembly.add_aliases(&importers, &exports.aliases);
            if let Some(prelude) = &exports.prelude {
                assembly.add_prelude(&importers, prelude);
            }
        }
        assembly.finish(cancel).map_err(display_error)
    }

    fn project_packages(
        &self,
        exports: &ExportInputs,
        selections: &BTreeSet<&PackageSelection>,
        cancel: &CancellationToken,
    ) -> Result<PackageEnvironment, String> {
        let available_exports = |aliases: &BTreeMap<String, PackageId>| {
            aliases
                .iter()
                .filter(|(_, target)| exports.packages.contains(*target))
                .map(|(alias, target)| (alias.clone(), target.clone()))
                .collect::<BTreeMap<_, _>>()
        };
        let mut scopes = BTreeMap::new();
        for importer in &exports.packages {
            cancel.check().map_err(|_| "project analysis cancelled")?;
            let dependency_aliases = self
                .declaration_imports
                .get(importer)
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
            cancel.check().map_err(|_| "project analysis cancelled")?;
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

    fn load_exports(&self, required: bool) -> Result<Vec<CapturedSource>, String> {
        let generated = load(&self.directory, required).map_err(display_error)?;
        let core_modules: BTreeSet<_> = packaged_modules()
            .iter()
            .map(|source| source.module_identity())
            .collect();

        let local_packages: BTreeSet<_> = self
            .graph
            .nodes
            .keys()
            .map(|s| s.family.package_id())
            .collect();
        for source in &generated {
            let package = source.module.package();

            if local_packages.contains(package) {
                return Err(format!(
                    "{}: export shares package identity {} with project sources",
                    source.display_name,
                    package.as_str()
                ));
            }
            if core_modules.contains(&source.module) {
                return Err(format!(
                    "{}: export shadows bundled core module {}",
                    source.display_name, source.module
                ));
            }
        }
        Ok(generated)
    }

    fn export_inputs(&self, sources: &SourceDatabase) -> Result<ExportInputs, String> {
        // The local graph owns the projected module identity at a shared path.
        let packages = sources
            .export_files()
            .filter(|file| !self.graph.owners.contains_key(&file.id()))
            .map(|file| file.module_identity().package().clone())
            .collect();
        Ok(ExportInputs {
            packages,
            aliases: self.published_aliases(sources)?,
            prelude: self.published_prelude(sources)?,
        })
    }

    fn published_aliases(
        &self,
        sources: &SourceDatabase,
    ) -> Result<BTreeMap<String, PackageId>, String> {
        LIBRARY
            .offered_aliases_for(|module| self.is_published(sources, module))
            .map_err(display_error)
    }

    fn published_prelude(
        &self,
        sources: &SourceDatabase,
    ) -> Result<Option<ModuleIdentity>, String> {
        for prelude in LIBRARY.offered_preludes() {
            let prelude = prelude.map_err(display_error)?;
            if self.is_published(sources, &prelude) {
                return Ok(Some(prelude));
            }
        }
        Ok(None)
    }

    fn is_published(&self, sources: &SourceDatabase, module: &ModuleIdentity) -> bool {
        sources.published_export_files().any(|file| {
            file.module_identity() == module && !self.graph.owners.contains_key(&file.id())
        })
    }
}

fn path_text(path: &Path) -> Result<&str, String> {
    path.to_str()
        .ok_or_else(|| format!("{}: path is not UTF-8", path.display()))
}

fn display_error(error: impl Display) -> String {
    error.to_string()
}

#[cfg(test)]
mod tests;
