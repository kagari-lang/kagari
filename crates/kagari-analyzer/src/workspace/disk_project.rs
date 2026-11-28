//! Read-only project acquisition and explicit declaration-tree refresh for the editor.

mod local;

use self::local::LocalGraph;
use super::{ContextAnalysis, EditorWorkspace, ExportScopes};
use kagari_common::{cancellation::CancellationToken, identity::PackageId};
use kagari_hir::{
    analysis::{AnalysisDatabase, AnalysisSnapshot, core_source::packaged_modules},
    imports::environment::{ImportEnvironment, ModuleScope},
};
use kagari_package::{
    filesystem::FilesystemSources,
    graph::{GraphLimits, resolve_local_sources},
    identity::{PackageSelection, SourceRevision},
    manifest::{MANIFEST_NAME, MAX_MANIFEST_BYTES, Manifest},
    modules::SourceInput,
    path,
    workspace::WorkspaceInputs,
};
use kagari_source::{
    declaration_tree::{DEFAULT_DIRECTORY, load},
    identity::FileId,
    source::SourceFile,
    source_database::{CapturedSource, SourceDatabase, SourceSnapshot},
};
use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    fmt::Display,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::Arc,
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
    defaults: ModuleScope,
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
        let manifest_name = path::join(&directory, MANIFEST_NAME, path_text(&manifest_path)?)
            .map_err(display_error)?;
        let source = input
            .read(&manifest_name, MAX_MANIFEST_BYTES, cancel)
            .map_err(display_error)?
            .ok_or_else(|| format!("{}: manifest unavailable", manifest_path.display()))?;
        let manifest =
            Manifest::parse(&source.origin, &source.text, cancel).map_err(display_error)?;
        let required = manifest.declarations_dir.is_some();
        let export_directory = path::join(
            &directory,
            manifest
                .declarations_dir
                .as_deref()
                .unwrap_or(DEFAULT_DIRECTORY),
            &source.origin,
        )
        .map_err(display_error)?;
        let limits = GraphLimits::default();
        let project = WorkspaceInputs::load(
            &input,
            &directory,
            None,
            limits.workspace,
            Default::default(),
            cancel,
        )
        .map_err(display_error)?;
        let packages =
            resolve_local_sources(&input, &project, limits, cancel).map_err(display_error)?;
        let graph = LocalGraph::capture(packages, &input, volume, &mut sources, cancel)?;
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
                    .map(|(alias, target)| (alias, PackageId(target)))
                    .collect();
                (PackageId(importer), aliases)
            })
            .collect();

        let mut workspace = Self::new(sources).map_err(display_error)?;
        let defaults = core_scope(&mut workspace, cancel)?;
        for (alias, target) in graph
            .nodes
            .values()
            .flat_map(|node| {
                node.local
                    .iter()
                    .map(|(alias, target)| (alias, target.family.package_id()))
                    .chain(
                        node.exported
                            .iter()
                            .map(|(alias, target)| (alias, target.clone())),
                    )
            })
            .chain(
                declaration_imports
                    .values()
                    .flatten()
                    .map(|(alias, target)| (alias, target.clone())),
            )
        {
            if defaults
                .packages
                .dependencies
                .get(alias)
                .is_some_and(|core| core != &target)
            {
                return Err(format!(
                    "{}: dependency alias {alias} conflicts with bundled core",
                    manifest_path.display()
                ));
            }
        }
        workspace.disk_project = Some(DiskProject {
            directory: volume.join(export_directory),
            required,
            graph,
            contexts: BTreeMap::new(),

            declaration_imports,
            defaults,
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

    /// Captures a complete tree before replacing generated inputs. Returns whether
    /// the generated source revision changed, or `false` for a standalone workspace.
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
        let Some(project) = &self.disk_project else {
            return Ok(false);
        };
        let (generated, scopes) = project.capture_exports(required)?;
        let previous = self.sources.snapshot().revision();
        let installed = self
            .replace_generated(generated, scopes, cancel)
            .map_err(display_error)?;
        Ok(previous != installed.revision())
    }
}

impl DiskProject {
    pub(super) fn analyze_all(
        &self,
        analysis: &mut AnalysisDatabase,
        physical: &SourceSnapshot,
        exports: &ExportScopes,
        cancel: &CancellationToken,
    ) -> Result<AnalysisSnapshot, String> {
        let (source, imports) =
            self.project_inputs(physical, exports, self.graph.nodes.keys().collect(), cancel)?;
        analysis.set_import_environment(imports);
        analysis.snapshot(source, cancel).map_err(display_error)
    }

    pub(super) fn analyze_files(
        &mut self,
        root: &str,
        physical: &SourceSnapshot,
        exports: &ExportScopes,
        files: impl IntoIterator<Item = FileId>,
        cancel: &CancellationToken,
    ) -> Result<Vec<ContextAnalysis>, String> {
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
        groups
            .into_iter()
            .map(|(owner, files)| {
                let closure = match &owner {
                    Some(owner) => self.graph.closure(owner, cancel)?,
                    None => BTreeSet::new(),
                };
                let (source, imports) = self.project_inputs(physical, exports, closure, cancel)?;
                let analysis = match self.contexts.entry(owner.clone()) {
                    Entry::Occupied(entry) => entry.into_mut(),
                    Entry::Vacant(entry) => {
                        entry.insert(AnalysisDatabase::new(root).map_err(display_error)?)
                    }
                };
                analysis.set_import_environment(imports);
                let snapshot = analysis.snapshot(source, cancel).map_err(display_error)?;
                Ok(ContextAnalysis {
                    selection: owner,
                    files,
                    snapshot,
                })
            })
            .collect()
    }

    fn project_inputs(
        &self,
        physical: &SourceSnapshot,
        exports: &ExportScopes,
        selections: BTreeSet<&PackageSelection>,
        cancel: &CancellationToken,
    ) -> Result<(SourceSnapshot, ImportEnvironment), String> {
        let bindings = self.graph.bindings(&selections)?;
        let source = physical
            .project_modules(
                |file| {
                    if self.graph.owners.contains_key(&file.id()) {
                        bindings.get(&file.id()).map(|module| (*module).clone())
                    } else {
                        Some(file.module_identity().clone())
                    }
                },
                cancel,
            )
            .map_err(display_error)?;
        let present: BTreeSet<_> = source
            .files()
            .map(|file| &file.module_identity().package)
            .collect();
        let mut imports = exports.imports.clone();
        for selection in selections {
            let node = &self.graph.nodes[selection];
            let mut scope = self.defaults.clone();
            // The family is already the module owner; all graph nodes are local revisions.
            scope.packages.selection = selection.version.to_string();
            scope.packages.dependencies.extend(
                node.local
                    .iter()
                    .map(|(alias, target)| (alias.clone(), target.family.package_id()))
                    .filter(|(_, target)| present.contains(target)),
            );
            scope.packages.dependencies.extend(
                node.exported
                    .iter()
                    .filter(|(_, target)| exports.available.contains(target))
                    .map(|(alias, target)| (alias.clone(), target.clone())),
            );
            imports.modules.extend(
                node.files
                    .iter()
                    .filter(|(id, _)| source.file(**id).is_some())
                    .map(|(_, module)| (module.clone(), scope.clone())),
            );
        }
        Ok((source, imports))
    }

    /// Capture declarations and their import scopes together without changing the workspace.
    pub(super) fn capture_exports(
        &self,
        required: bool,
    ) -> Result<(Vec<CapturedSource>, ExportScopes), String> {
        let generated = self.load_exports(required)?;
        let available = generated
            .iter()
            .map(|source| source.module.package.clone())
            .collect();
        let imports = self.export_imports(&generated, &available);
        Ok((generated, ExportScopes { imports, available }))
    }

    fn load_exports(&self, required: bool) -> Result<Vec<CapturedSource>, String> {
        let generated = load(&self.directory, required).map_err(display_error)?;
        let core_packages: BTreeSet<_> = packaged_modules()
            .iter()
            .map(|source| &source.module_identity().package)
            .collect();
        let local_packages: BTreeSet<_> = self
            .graph
            .nodes
            .keys()
            .map(|s| s.family.package_id())
            .collect();
        for source in &generated {
            let package = &source.module.package;
            if local_packages.contains(package) || core_packages.contains(package) {
                return Err(format!(
                    "{}: export shares package identity {} with project or core sources",
                    source.display_name, package.0
                ));
            }
        }
        Ok(generated)
    }

    fn export_imports(
        &self,
        generated: &[CapturedSource],
        available: &BTreeSet<PackageId>,
    ) -> ImportEnvironment {
        // This table grants aliases only within the captured declaration tree. Neither
        // an absent owner nor a target visible only to project sources activates an entry.
        let generated_scopes: BTreeMap<_, _> = available
            .iter()
            .filter_map(|importer| {
                let mut aliases = self
                    .declaration_imports
                    .get(importer)?
                    .iter()
                    .filter(|(_, target)| available.contains(target))
                    .peekable();
                aliases.peek()?;
                let mut scope = self.defaults.clone();
                scope
                    .packages
                    .dependencies
                    .extend(aliases.map(|(alias, target)| (alias.clone(), target.clone())));
                Some((importer, scope))
            })
            .collect();
        let modules = generated
            .iter()
            .filter_map(|source| {
                let scope = generated_scopes.get(&source.module.package)?;
                Some((source.module.clone(), scope.clone()))
            })
            .collect();
        ImportEnvironment { modules }
    }
}

fn core_scope(
    workspace: &mut EditorWorkspace,
    cancel: &CancellationToken,
) -> Result<ModuleScope, String> {
    // The normal HIR defaults include authored core aliases and explicit edges.
    // Obtain them from an empty authored input rather than duplicate core policy.
    let source = Arc::new(SourceFile::new("untitled:kagari-project-imports", ""));
    let module = source.module_identity().clone();
    let declaration = workspace
        .analysis
        .declarations(SourceSnapshot::single_file(source), cancel)
        .map_err(display_error)?;
    Ok(declaration.import_environment().modules[&module].clone())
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
