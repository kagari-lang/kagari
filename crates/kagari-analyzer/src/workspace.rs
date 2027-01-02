//! Live editor sources, buffer lifetimes and their matching analysis inputs.

use self::disk_project::DiskProject;
use crate::AnalyzerQueries;
use kagari_base::cancellation::CancellationToken;
use kagari_package::identity::PackageSelection;
use kagari_sema::{
    analysis::error::AnalysisError,
    db::{ProjectView, SemanticDb},
};
use kagari_source::{
    declaration_tree::profile,
    diagnostic::{Diagnostic, DiagnosticKind},
    identity::{FileId, FileSpan},
    source_database::{SourceDatabase, SourceDatabaseError, SourceLayer, SourceSnapshot},
};
use kagari_std_source::profile::Profile;
use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    fmt, fs,
    io::ErrorKind,
    path::Path,
};

/// Detached filesystem discovery and root-scoped semantic inputs.
pub mod discovery;
mod disk_project;
mod host_checks;
mod local;
pub mod module_files;
pub mod physical;
mod project;
/// Local standalone SDK publication discovery.
pub mod standalone;

#[cfg(test)]
mod tests;

// This comparison only classifies declaration paths. Keep the physical
// source key and the spelling of package inputs unchanged.
fn declaration_path(mut directory: String, mut name: String) -> bool {
    let mut profile = profile::path(Path::new(&directory));
    if cfg!(any(windows, target_os = "macos")) {
        directory.make_ascii_lowercase();
        name.make_ascii_lowercase();
        profile.as_mut_os_str().make_ascii_lowercase();
    }
    let path = Path::new(&name);
    path.starts_with(directory) || path == profile
}

/// Mount all editor libraries for a standalone snapshot without a package profile.
pub fn include_builtins(
    source: SourceSnapshot,
    cancel: &CancellationToken,
) -> Result<SourceSnapshot, String> {
    let importers = source
        .files()
        .map(|file| file.module_identity().package().clone())
        .collect();
    project::mount(source, Profile::default(), &importers, cancel)
}

/// Failure while binding one editor context to the current source snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectionError {
    /// The selected packages or files could not be assembled.
    Input(String),
    /// A visible provider conflicts with its declaration evidence. Keep the
    /// projected file IDs so workspace edits can recognize affected consumers.
    StaleHost {
        message: String,
        files: BTreeSet<FileId>,
    },
}

impl From<String> for ProjectionError {
    fn from(message: String) -> Self {
        Self::Input(message)
    }
}

impl fmt::Display for ProjectionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Input(message) | Self::StaleHost { message, .. } => f.write_str(message),
        }
    }
}

impl Error for ProjectionError {}

/// Owns the live documents of a project and their analysis contexts.
/// Analysis uses authored source, including the packaged foundation, not runtime registrations.
pub struct EditorWorkspace {
    sources: SourceDatabase,
    analysis: SemanticDb,
    disk_project: Option<DiskProject>,
    loose: standalone::EditorSelections,
    buffers: BTreeSet<String>,
}

/// Analysis of the requested physical files in one exact importing package context.
/// A file shared by selections occurs in each relevant group, with the same FileId.
/// Without a local package owner, `selection` is `None`.
pub struct ContextAnalysis {
    pub selection: Option<PackageSelection>,
    pub files: BTreeSet<FileId>,
    pub snapshot: ProjectView,
}

impl ContextAnalysis {
    /// Resolve a physical byte position without an importer hint. Return a span
    /// only when all owners of the requested file agree on its physical target.
    pub fn common_definition(
        contexts: &[Self],
        file: FileId,
        offset: usize,
        cancel: &CancellationToken,
    ) -> Result<Option<FileSpan>, AnalysisError> {
        let mut targets = contexts
            .iter()
            .filter(|context| context.files.contains(&file))
            .map(|context| {
                context
                    .snapshot
                    .queries()
                    .definition_location(file, offset, cancel)
            });
        let Some(first) = targets.next().transpose()?.flatten() else {
            return Ok(None);
        };
        for target in targets {
            if target? != Some(first) {
                return Ok(None);
            }
        }
        Ok(Some(first))
    }
}

impl EditorWorkspace {
    /// Takes ownership of the project's base documents, module bindings and package environment.
    pub fn new(sources: SourceDatabase) -> Result<Self, SourceDatabaseError> {
        let analysis = SemanticDb::new(sources.root())?;
        Ok(Self {
            sources,
            analysis,
            disk_project: None,
            loose: Default::default(),
            buffers: BTreeSet::new(),
        })
    }

    /// Read-only access to physical documents and overlays. For disk projects their
    /// package bindings belong to the contextual snapshots returned by `analyze_files`.
    pub fn sources(&self) -> &SourceDatabase {
        &self.sources
    }

    /// Whether a source name belongs to the declaration tree or sibling profile, even
    /// if it does not exist or has not yet appeared in a declaration scan.
    pub fn contains_declaration_path(&self, name: &str) -> bool {
        if self.disk_project.is_none() {
            return self
                .sources
                .source_name(name)
                .is_ok_and(|key| self.loose.captured.contains_declaration_path(&key));
        }
        let Some(directory) = self
            .declaration_directory()
            .and_then(Path::to_str)
            .and_then(|dir| self.sources.source_name(dir).ok())
        else {
            return false;
        };
        self.sources
            .source_name(name)
            .is_ok_and(|name| declaration_path(directory, name))
    }

    /// Opens an editor overlay, capturing the local disk base if the project has not supplied one.
    /// Declaration discovery runs separately and never replaces the overlay.
    pub fn open(&mut self, name: &str, text: String) -> Result<FileId, String> {
        let name = self
            .sources
            .source_name(name)
            .map_err(|error| error.to_string())?;
        if self.buffers.contains(&name) {
            return Err(format!("document already open: {name}"));
        }
        if standalone::generated(&name)
            && !(self.disk_project.is_some() && self.contains_declaration_path(&name))
        {
            return Err(format!(
                "{name}: generated standalone declarations are read-only"
            ));
        }
        self.capture_missing_base(&name)?;
        let id = self
            .sources
            .set(&name, text, SourceLayer::Overlay)
            .map_err(|error| error.to_string())?;
        self.buffers.insert(name);
        if let Some(project) = &mut self.disk_project {
            project.refresh_file(
                id,
                &mut self.sources,
                &self.buffers,
                &CancellationToken::default(),
            )?;
        }
        if self.disk_project.is_none() {
            self.loose
                .refresh(&mut self.sources, &CancellationToken::default())?;
        }
        Ok(id)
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
        if self.disk_project.is_none() {
            if !standalone::verify_route(path, &CancellationToken::default())
                .map_err(|(_, error)| error)?
            {
                return Ok(());
            }
            return self
                .sources
                .load_file(name)
                .map(|_| ())
                .map_err(|error| error.to_string());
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

    /// Replaces the full text of an open document.
    pub fn change(&mut self, name: &str, text: String) -> Result<(), String> {
        let name = self
            .sources
            .source_name(name)
            .map_err(|error| error.to_string())?;
        if !self.buffers.contains(&name) {
            return Err("document is not open".into());
        }
        let id = self
            .sources
            .set(&name, text, SourceLayer::Overlay)
            .map_err(|error| error.to_string())?;
        if let Some(project) = &mut self.disk_project {
            project.refresh_file(
                id,
                &mut self.sources,
                &self.buffers,
                &CancellationToken::default(),
            )?;
        }
        Ok(())
    }

    /// Closes a view, revealing its current base or removing a document with no base.
    pub fn close(&mut self, name: &str) -> Result<(), String> {
        let name = self
            .sources
            .source_name(name)
            .map_err(|error| error.to_string())?;
        if !self.buffers.contains(&name) {
            return Err("document is not open".into());
        }
        let id = self.sources.file_id(&name);
        self.sources
            .close_overlay(&name)
            .map_err(|error| error.to_string())?;
        self.buffers.remove(&name);
        if let (Some(project), Some(id)) = (&mut self.disk_project, id) {
            project.refresh_file(
                id,
                &mut self.sources,
                &self.buffers,
                &CancellationToken::default(),
            )?;
        }
        if self.disk_project.is_none() {
            self.loose
                .refresh(&mut self.sources, &CancellationToken::default())?;
        }
        Ok(())
    }

    /// Checks the entire workspace only if it has one consistent set of bindings.
    /// Use `analyze_files` for navigation and diagnostics across independent selections.
    /// The returned result retains both across subsequent edits, closes and Host refreshes.
    pub fn analyze(&mut self, cancel: &CancellationToken) -> Result<ProjectView, String> {
        if let Some(project) = &self.disk_project {
            return project.analyze_all(&mut self.analysis, &self.sources, cancel);
        }
        let snapshot = self.sources.snapshot();
        let groups = self
            .loose
            .groups(&snapshot, snapshot.files().map(|file| file.id()));
        if groups.len() > 1 {
            return Err("independent standalone publications require analyze_files".into());
        }
        let (selection, files) = groups.into_iter().next().unwrap_or_default();
        let source = self
            .loose
            .snapshot(&snapshot, selection.as_deref(), &files, cancel)
            .map_err(project::display_error)?;
        self.analysis
            .snapshot(source, cancel)
            .map_err(|error| error.to_string())
    }

    /// Checks only the contexts of the requested files. Each snapshot binds the
    /// current physical revisions to canonical modules in that selection's closure.
    pub fn analyze_files(
        &mut self,
        files: impl IntoIterator<Item = FileId>,
        cancel: &CancellationToken,
    ) -> Result<Vec<ContextAnalysis>, String> {
        self.query_files(files, cancel, |selection, files, input| {
            let (db, source) = input.map_err(project::display_error)?;
            Ok(ContextAnalysis {
                selection,
                files,
                snapshot: db.snapshot(source, cancel).map_err(|e| e.to_string())?,
            })
        })
    }

    /// Collects physical diagnostics for the requested files in all their importing contexts.
    /// A failed standalone publication contributes an error only to its requested files.
    /// Cancellation and other input failures abort the entire batch.
    pub fn file_diagnostics(
        &mut self,
        files: impl IntoIterator<Item = FileId>,
        cancel: &CancellationToken,
    ) -> Result<BTreeMap<FileId, Vec<Diagnostic>>, String> {
        let mut diagnostics = BTreeMap::<_, Vec<_>>::new();
        self.query_files(files, cancel, |_, files, input| {
            let (db, source) = match input {
                Ok(input) => input,
                Err(ProjectionError::StaleHost { message, .. }) => {
                    let diagnostic =
                        Diagnostic::error(DiagnosticKind::UnavailableHostDeclarations {
                            reason: message.into(),
                        });
                    for file in files {
                        project::check_cancel(cancel)?;
                        diagnostics
                            .entry(file)
                            .or_default()
                            .push(diagnostic.clone());
                    }
                    return Ok(());
                }
                Err(ProjectionError::Input(error)) => return Err(error),
            };
            let mut records = match db.snapshot(source.clone(), cancel) {
                Ok(project) => project.diagnostics_for(files.iter().copied(), cancel),
                Err(AnalysisError::ModuleIdentity(_)) => db.recover_diagnostics(source, cancel),
                Err(error) => return Err(error.to_string()),
            }
            .map_err(|error| error.to_string())?
            .into_diagnostics();
            for file in files {
                cancel
                    .check()
                    .map_err(|_| "project diagnostics cancelled")?;
                diagnostics
                    .entry(file)
                    .or_default()
                    .extend(records.remove(&file).unwrap_or_default());
            }
            Ok(())
        })?;
        cancel
            .check()
            .map_err(|_| "project diagnostics cancelled")?;
        Ok(diagnostics)
    }

    fn query_files<T>(
        &mut self,
        files: impl IntoIterator<Item = FileId>,
        cancel: &CancellationToken,
        mut query: impl FnMut(
            Option<PackageSelection>,
            BTreeSet<FileId>,
            Result<(&mut SemanticDb, SourceSnapshot), ProjectionError>,
        ) -> Result<T, String>,
    ) -> Result<Vec<T>, String> {
        if let Some(project) = &mut self.disk_project {
            return project.query_files(
                &self.sources,
                files,
                cancel,
                |owner, files, db, source| query(owner, files, Ok((db, source))),
            );
        }
        let physical = self.sources.snapshot();
        self.loose
            .groups(&physical, files)
            .into_iter()
            .map(|(selection, files)| {
                let input = self
                    .loose
                    .snapshot(&physical, selection.as_deref(), &files, cancel)
                    .and_then(|source| {
                        let db = match selection {
                            None => &mut self.analysis,
                            Some(key) => self.loose.context(key, self.sources.root())?,
                        };
                        Ok((db, source))
                    });
                query(None, files, input)
            })
            .collect()
    }
}
