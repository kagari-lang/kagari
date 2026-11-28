//! Live editor sources, buffer lifetimes and their matching analysis inputs.

use self::disk_project::DiskProject;
use crate::AnalyzerQueries;
use kagari_common::{cancellation::CancellationToken, identity::PackageId};
use kagari_hir::{
    analysis::{AnalysisDatabase, AnalysisSnapshot},
    imports::environment::ImportEnvironment,
};
use kagari_package::identity::PackageSelection;

use kagari_source::{
    identity::{FileId, FileSpan},
    source_database::{
        CapturedSource, SourceDatabase, SourceDatabaseError, SourceLayer, SourceSnapshot,
    },
};
use std::{
    collections::{BTreeSet, HashMap},
    fs,
    io::ErrorKind,
    path::Path,
};

mod disk_project;

#[cfg(test)]
mod tests;

/// Owns the editable project and the import selections for its current Host export.
/// Analysis uses bundled core and ordinary source only; there is no registration input.
pub struct EditorWorkspace {
    sources: SourceDatabase,
    analysis: AnalysisDatabase,
    disk_project: Option<DiskProject>,
    exports: ExportScopes,
    // A generated source name can retire while its buffer is still open.
    buffers: HashMap<String, BufferKind>,
}

#[derive(Default)]
struct ExportScopes {
    imports: ImportEnvironment,
    available: BTreeSet<PackageId>,
}

/// Analysis of the requested physical files in one exact importing package context.
/// A file shared by selections occurs in each relevant group, with the same FileId.
/// Without a local package owner, `selection` is `None`.
pub struct ContextAnalysis {
    pub selection: Option<PackageSelection>,
    pub files: BTreeSet<FileId>,
    pub snapshot: AnalysisSnapshot,
}

impl ContextAnalysis {
    /// Resolve a physical byte position without an importer hint. Return a span
    /// only when all owners of the requested file agree on its physical target.
    pub fn common_definition(contexts: &[Self], file: FileId, offset: usize) -> Option<FileSpan> {
        let mut targets = contexts
            .iter()
            .filter(|context| context.files.contains(&file))
            .map(|context| {
                context
                    .snapshot
                    .queries()
                    .definition_at(file, offset)?
                    .source_location()
            });
        let first = targets.next()??;
        targets.all(|target| target == Some(first)).then_some(first)
    }
}

#[derive(Clone, Copy)]
enum BufferKind {
    Editable,
    Generated,
}

impl EditorWorkspace {
    /// Takes ownership of the project's base documents, module bindings and package environment.
    pub fn new(sources: SourceDatabase) -> Result<Self, SourceDatabaseError> {
        let analysis = AnalysisDatabase::new(sources.root())?;
        Ok(Self {
            sources,
            analysis,
            disk_project: None,
            exports: ExportScopes::default(),
            buffers: HashMap::new(),
        })
    }

    /// Read-only access to physical documents and overlays. For disk projects their
    /// package bindings belong to the contextual snapshots returned by `analyze_files`.
    pub fn sources(&self) -> &SourceDatabase {
        &self.sources
    }

    /// Whether a source name is at or below the configured export directory, even
    /// if it does not exist or has not yet appeared in a declaration scan.
    pub fn contains_declaration_path(&self, name: &str) -> bool {
        let Some(directory) = self
            .declaration_directory()
            .and_then(Path::to_str)
            .and_then(|dir| self.sources.source_name(dir).ok())
        else {
            return false;
        };
        self.sources
            .source_name(name)
            .is_ok_and(|name| Path::new(&name).starts_with(directory))
    }

    /// Opens a user overlay, capturing the local disk base if the project has not supplied one.
    /// A generated view must match validated declaration text and never owns an overlay.
    /// A new path or changed text under the export directory triggers the same scan as a watcher.
    pub fn open(&mut self, name: &str, text: String) -> Result<FileId, String> {
        let name = self
            .sources
            .source_name(name)
            .map_err(|error| error.to_string())?;
        if self.buffers.contains_key(&name) {
            return Err(format!("document already open: {name}"));
        }
        let (id, kind) = if let Some(id) = self.generated_view(&name, &text)? {
            (id, BufferKind::Generated)
        } else {
            self.capture_missing_base(&name)?;
            (
                self.sources
                    .set(&name, text, SourceLayer::Overlay)
                    .map_err(|error| error.to_string())?,
                BufferKind::Editable,
            )
        };
        self.buffers.insert(name, kind);
        Ok(id)
    }

    fn generated_view(&mut self, name: &str, text: &str) -> Result<Option<FileId>, String> {
        const MISMATCH: &str = "open text differs from read-only generated source";
        let installed = self.sources.generated_file_id(name);
        if let Some(id) = installed
            && self
                .sources
                .snapshot()
                .file(id)
                .is_some_and(|file| file.text() == text)
        {
            return Ok(Some(id));
        }
        let Some(project) = self
            .disk_project
            .as_ref()
            .filter(|_| self.contains_declaration_path(name))
        else {
            return if installed.is_some() {
                Err(MISMATCH.into())
            } else {
                Ok(None)
            };
        };

        // Rejected opens do not trigger diagnostics. Leave the whole batch for the
        // watcher unless this view matches a normalized physical key and its bytes.
        let (documents, scopes) = project.capture_exports(false)?;
        let document = documents
            .iter()
            .find(|doc| doc.key == name)
            .ok_or_else(|| format!("{name}: not in the declaration tree"))?;
        if document.text != text {
            return Err(MISMATCH.into());
        }
        self.replace_generated(documents, scopes, &CancellationToken::default())
            .map_err(|err| err.to_string())?;
        Ok(Some(
            self.sources
                .generated_file_id(name)
                .expect("installed declaration"),
        ))
    }

    /// Whether an open view accepts changes, independent of later rescans or removal.
    pub fn is_editable_buffer(&self, name: &str) -> bool {
        self.sources
            .source_name(name)
            .is_ok_and(|name| matches!(self.buffers.get(&name), Some(BufferKind::Editable)))
    }

    fn capture_missing_base(&mut self, name: &str) -> Result<(), String> {
        let path = Path::new(name);
        if !path.is_absolute()
            || self
                .sources
                .file_id(name)
                .is_some_and(|id| self.sources.snapshot().file(id).is_some())
        {
            return Ok(());
        }
        match fs::metadata(path) {
            Ok(metadata) if metadata.is_file() => self
                .sources
                .load_file(name)
                .map(|_| ())
                .map_err(|error| error.to_string()),
            Ok(_) => Err(format!("{name}: not a regular source file")),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            Err(error) => Err(format!("{name}: {error}")),
        }
    }

    /// Replaces the full text of an open, editable document. An open generated view
    /// remains read-only even after its name disappears from the live export.
    pub fn change(&mut self, name: &str, text: String) -> Result<(), String> {
        let name = self
            .sources
            .source_name(name)
            .map_err(|error| error.to_string())?;
        match self.buffers.get(&name) {
            Some(BufferKind::Editable) => self
                .sources
                .set(&name, text, SourceLayer::Overlay)
                .map(|_| ())
                .map_err(|error| error.to_string()),
            Some(BufferKind::Generated) => Err("generated source is read-only".into()),
            None => Err("document is not open".into()),
        }
    }

    /// Closes a view. User buffers reveal their base (or disappear); generated views
    /// own no overlay, so closing one never changes the current export.
    pub fn close(&mut self, name: &str) -> Result<(), String> {
        let name = self
            .sources
            .source_name(name)
            .map_err(|error| error.to_string())?;
        if let BufferKind::Editable = self.buffers.get(&name).ok_or("document is not open")? {
            self.sources
                .close_overlay(&name)
                .map_err(|error| error.to_string())?;
        }
        self.buffers.remove(&name);
        Ok(())
    }

    /// Installs one complete export and its matching import selections.
    /// Invalid or cancelled source replacement leaves both the sources and selections unchanged.
    fn replace_generated(
        &mut self,
        documents: Vec<CapturedSource>,
        exports: ExportScopes,
        cancel: &CancellationToken,
    ) -> Result<SourceSnapshot, SourceDatabaseError> {
        let snapshot = self.sources.replace_generated(documents, cancel)?;
        self.exports = exports;
        Ok(snapshot)
    }

    /// Checks the entire workspace only if it has one consistent set of bindings.
    /// Use `analyze_files` for navigation and diagnostics across independent selections.
    /// The returned result retains both across subsequent edits, closes and Host refreshes.
    pub fn analyze(&mut self, cancel: &CancellationToken) -> Result<AnalysisSnapshot, String> {
        let physical = self.sources.snapshot();
        if let Some(project) = &self.disk_project {
            return project.analyze_all(&mut self.analysis, &physical, &self.exports, cancel);
        }
        self.analysis
            .set_import_environment(self.exports.imports.clone());
        self.analysis
            .snapshot(physical, cancel)
            .map_err(|error| error.to_string())
    }

    /// Checks only the contexts of the requested files. Each snapshot binds the
    /// current physical revisions to canonical modules in that selection's closure.
    pub fn analyze_files(
        &mut self,
        files: impl IntoIterator<Item = FileId>,
        cancel: &CancellationToken,
    ) -> Result<Vec<ContextAnalysis>, String> {
        if let Some(project) = &mut self.disk_project {
            return project.analyze_files(
                self.sources.root(),
                &self.sources.snapshot(),
                &self.exports,
                files,
                cancel,
            );
        }
        Ok(vec![ContextAnalysis {
            selection: None,
            files: files.into_iter().collect(),
            snapshot: self.analyze(cancel)?,
        }])
    }
}
