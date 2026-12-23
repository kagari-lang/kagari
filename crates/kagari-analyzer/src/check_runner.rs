//! Lane 3 workers consume frozen semantic inputs and emit stamped file results.

pub(crate) mod external;
mod process;

use crate::{
    diagnostics::{DiagnosticInputStamp, DiagnosticSource, DiagnosticUpdate},
    language::diagnostics::project,
    state::{ContextKey, ContextVersion, ExternalCheckCommand, RunId},
};
use kagari_base::cancellation::CancellationToken;
use kagari_sema::db::ProjectView;
use kagari_source::{
    diagnostic::Diagnostic as SourceDiagnostic,
    identity::FileId,
    presentation::{DiagnosticRecord, DiagnosticSource as SourceAccess},
    source::SourceFile,
};
use lsp_types::Diagnostic;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};

pub(crate) struct CheckContext {
    pub(crate) key: ContextKey,
    pub(crate) version: ContextVersion,
    pub(crate) analysis: CheckAnalysis,
    pub(crate) files: Vec<CheckFile>,
    pub(crate) focus: Option<FileId>,
}

pub(crate) enum CheckAnalysis {
    View(Arc<ProjectView>),
    Recovery(Arc<BTreeMap<FileId, Vec<SourceDiagnostic>>>),
}

impl CheckAnalysis {
    /// Lane 2 and the workspace worker share one projection. Physical batches
    /// include inline modules, whose byte ranges use their origin's coordinates.
    pub(crate) fn diagnostics_for<'a>(
        &self,
        files: impl Iterator<Item = &'a SourceFile> + Clone,
        closed: bool,
        cancel: &CancellationToken,
    ) -> Result<BTreeMap<FileId, Vec<Diagnostic>>, String> {
        let batch;
        let (view, records) = match self {
            Self::View(view) => {
                let ids = files.clone().map(SourceFile::id);
                batch = if closed {
                    view.closed_diagnostics_for(ids, cancel)
                } else {
                    view.diagnostics_for(ids, cancel)
                }
                .map_err(|error| error.to_string())?
                .into_diagnostics();
                (Some(view), &batch)
            }
            Self::Recovery(records) => (None, records.as_ref()),
        };
        let mut result = BTreeMap::new();
        for file in files {
            check_cancel(cancel)?;
            let Some(items) = records.get(&file.id()) else {
                continue;
            };
            let mut published = Vec::new();
            for diagnostic in items {
                check_cancel(cancel)?;
                let record = match view {
                    Some(view) => view.diagnostic_record(file.id(), diagnostic, |document| {
                        if document.id() == file.id() {
                            SourceAccess::Editable
                        } else {
                            SourceAccess::ReadOnly
                        }
                    }),
                    None => DiagnosticRecord::from_diagnostic(diagnostic, file),
                };
                if let Some(item) = project(file, "kagari", record, |id| view?.source(id)) {
                    published.push(item);
                }
            }
            result.insert(file.id(), published);
        }
        Ok(result)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Batch {
    Closed,
    Focus,
    OtherOpen,
}

pub(crate) struct CheckFile {
    pub(crate) source: Arc<SourceFile>,
    pub(crate) client_version: Option<i32>,
}

pub(crate) enum CheckJob {
    InProcess(CheckContext),
    Verified(CheckContext, Arc<ExternalCheckCommand>, PathBuf),
    External(Arc<ExternalCheckCommand>, PathBuf),
}

impl CheckJob {
    pub(crate) fn execute(
        self,
        run: RunId,
        cancel: &CancellationToken,
        emit: impl Fn(DiagnosticUpdate),
    ) -> Result<(), String> {
        check_cancel(cancel)?;
        match self {
            Self::InProcess(context) => context.check(run, cancel, emit),
            Self::Verified(context, command, root) => {
                context.check_external(run, &command, &root, cancel, emit)
            }
            Self::External(command, root) => external::unverified(&command, &root, cancel),
        }
    }
}

impl CheckContext {
    fn check(
        &self,
        run: RunId,
        cancel: &CancellationToken,
        emit: impl Fn(DiagnosticUpdate),
    ) -> Result<(), String> {
        // Lane 2 asks for open files independently. Never include them in the
        // closed batch's publication barrier. The view shares the completed
        // facts and retries a cancelled foreground computation if necessary.
        let mut records = BTreeMap::new();
        let batch = |file: &CheckFile| match file.client_version {
            None => Batch::Closed,
            Some(_) if Some(file.source.id()) == self.focus => Batch::Focus,
            Some(_) => Batch::OtherOpen,
        };
        for selected in [Batch::Closed, Batch::Focus, Batch::OtherOpen] {
            let mut inputs = self
                .files
                .iter()
                .filter(|file| batch(file) == selected)
                .map(|file| file.source.as_ref())
                .peekable();
            if inputs.peek().is_some() {
                records.append(&mut self.analysis.diagnostics_for(
                    inputs,
                    selected == Batch::Closed,
                    cancel,
                )?);
            }
        }
        for file in &self.files {
            check_cancel(cancel)?;
            let items = records.remove(&file.source.id()).unwrap_or_default();
            emit(self.update(
                run,
                file,
                DiagnosticSource::WorkspaceCheck,
                DiagnosticInputStamp::Workspace {
                    revision: file.source.revision(),
                    client_version: file.client_version,
                },
                items,
            ));
        }
        Ok(())
    }

    fn check_external(
        &self,
        run: RunId,
        command: &ExternalCheckCommand,
        root: &Path,
        cancel: &CancellationToken,
        emit: impl Fn(DiagnosticUpdate),
    ) -> Result<(), String> {
        let CheckAnalysis::View(view) = &self.analysis else {
            return Err("workspace source recovery did not provide exact external inputs".into());
        };
        let mut verified = external::verify(command, root, view, &self.files, cancel)?;
        for file in &self.files {
            check_cancel(cancel)?;
            let (source, items) = verified
                .remove(&file.source.id())
                .expect("verified input file");
            emit(self.update(
                run,
                file,
                DiagnosticSource::ExternalCheck,
                DiagnosticInputStamp::VerifiedExternal {
                    source,
                    client_version: file.client_version,
                },
                items,
            ));
        }
        Ok(())
    }

    fn update(
        &self,
        run: RunId,
        file: &CheckFile,
        source: DiagnosticSource,
        stamp: DiagnosticInputStamp,
        items: Vec<Diagnostic>,
    ) -> DiagnosticUpdate {
        DiagnosticUpdate {
            run,
            file: file.source.id(),
            source,
            context: self.key.clone(),
            version: self.version,
            stamp,
            items,
        }
    }
}

fn check_cancel(cancel: &CancellationToken) -> Result<(), String> {
    cancel
        .check()
        .map_err(|_| "workspace check cancelled".into())
}
