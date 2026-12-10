//! Synchronous, single-root project adapter for `EditorWorkspace`.

use super::{
    EditorWorkspace,
    local::LocalGraph,
    project::{Declarations, ExportInputs, Projection, capture_project, display_error, path_text},
};
use kagari_base::cancellation::CancellationToken;
use kagari_package::identity::PackageSelection;
use kagari_sema::db::{ProjectView, SemanticDb};
use kagari_source::{
    identity::FileId,
    source_database::{SourceDatabase, SourceSnapshot},
};
use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    path::Path,
};

/// The declaration directory and manifest-owned scopes selected at initialization.
/// Refresh never re-reads the project manifest or replaces editable documents.
pub(super) struct DiskProject {
    declarations: Declarations,
    graph: LocalGraph,

    // Inline file IDs are scoped to the importing selection. Edits and export
    // rescans retain them; a new disk graph starts fresh.
    contexts: BTreeMap<Option<PackageSelection>, SemanticDb>,
}

impl EditorWorkspace {
    /// Opens a project at the selected local directory, or a standalone workspace
    /// if it has no `Kagari.toml`. Explicit paths and workspace membership follow
    /// package acquisition policy. No lock is read or written for editor analysis.
    pub fn from_disk(root: &Path, cancel: &CancellationToken) -> Result<Self, String> {
        let mut sources = SourceDatabase::new(path_text(root)?).map_err(display_error)?;
        let Some(capture) = capture_project(root, None, cancel)? else {
            return Self::new(sources).map_err(display_error);
        };
        let bases = capture
            .graph
            .owners
            .keys()
            .map(|path| {
                let text = capture.texts.get(path).map(ToString::to_string);
                (path.clone(), text)
            })
            .collect();
        let ids = sources
            .apply_physical_bases(bases, cancel)
            .map_err(display_error)?;
        let mut workspace = Self::new(sources).map_err(display_error)?;
        workspace.disk_project = Some(DiskProject {
            declarations: capture.declarations,
            graph: LocalGraph {
                volume: capture.volume,
                input: capture.disk,
                packages: capture.graph.bind_files(&ids),
            },
            contexts: BTreeMap::new(),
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
            .map(|project| project.declarations.directory.as_path())
    }

    /// Captures the tree before replacing generated inputs. Returns whether the
    /// effective sources or implicit prelude selection changed.
    /// A standalone workspace returns `false`.
    pub fn refresh_declarations(&mut self, cancel: &CancellationToken) -> Result<bool, String> {
        let required = self
            .disk_project
            .as_ref()
            .is_some_and(|project| project.declarations.required);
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
        let generated = project
            .declarations
            .load_exports(&project.graph.packages, required)?;
        let previous = self.sources.snapshot().revision();
        let had = project.export_inputs(&self.sources)?;
        let installed = self
            .sources
            .replace_generated(generated, cancel)
            .map_err(display_error)?;
        // A rescan may change default aliases or prelude without changing effective bytes.
        let current = project.export_inputs(&self.sources)?;
        Ok(previous != installed.revision()
            || had.aliases != current.aliases
            || had.prelude != current.prelude)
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
        analysis: &mut SemanticDb,
        sources: &SourceDatabase,
        cancel: &CancellationToken,
    ) -> Result<ProjectView, String> {
        let source = self.project_inputs(
            &sources.snapshot(),
            &self.export_inputs(sources)?,
            self.graph.packages.nodes.keys().collect(),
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
            &mut SemanticDb,
            SourceSnapshot,
        ) -> Result<T, String>,
    ) -> Result<Vec<T>, String> {
        let mut groups = BTreeMap::<Option<PackageSelection>, BTreeSet<FileId>>::new();
        for file in files {
            if let Some(owners) = self.graph.packages.owners.get(&file) {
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
                    Some(owner) => self.graph.packages.closure(owner, cancel)?,
                    None => BTreeSet::new(),
                };
                let source = self.project_inputs(&physical, &exports, closure, cancel)?;
                let analysis = match self.contexts.entry(owner.clone()) {
                    Entry::Occupied(entry) => entry.into_mut(),
                    Entry::Vacant(entry) => {
                        entry.insert(SemanticDb::new(sources.root()).map_err(display_error)?)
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
        Projection {
            graph: &self.graph.packages,
            declarations: Some(&self.declarations),
            exports,
        }
        .snapshot(
            physical,
            selections,
            |file| Some(file.module_identity().clone()),
            cancel,
        )
    }

    fn export_inputs(&self, sources: &SourceDatabase) -> Result<ExportInputs, String> {
        // The local graph owns the projected module identity at a shared path.
        let local = |id| self.graph.packages.owners.contains_key(&id);
        ExportInputs::new(
            sources
                .export_files()
                .filter(|file| !local(file.id()))
                .map(|file| file.module_identity()),
            |module| {
                sources
                    .published_export_files()
                    .any(|file| !local(file.id()) && file.module_identity() == module)
            },
        )
    }
}

#[cfg(test)]
mod tests;
