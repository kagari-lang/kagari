//! Lane 3 workers consume frozen semantic inputs and emit stamped file results.

pub(crate) mod external;
mod process;

use crate::{
    diagnostics::{DiagnosticInputStamp, DiagnosticSource, DiagnosticUpdate},
    language,
    state::{ContextKey, ContextVersion, ExternalCheckCommand, RunId},
};
use kagari_base::cancellation::CancellationToken;
use kagari_sema::db::ProjectView;
use kagari_source::{
    diagnostic::Diagnostic as SourceDiagnostic, identity::FileId, source::SourceFile,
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
}

pub(crate) enum CheckAnalysis {
    View(Arc<ProjectView>),
    Recovery(Arc<BTreeMap<FileId, Vec<SourceDiagnostic>>>),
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
        let ids = || self.files.iter().map(|file| file.source.id());
        let mut records = match &self.analysis {
            CheckAnalysis::View(view) => view
                .diagnostics_for(ids(), cancel)
                .map_err(|error| error.to_string())?
                .into_diagnostics(),
            CheckAnalysis::Recovery(records) => ids()
                .filter_map(|id| Some((id, records.get(&id)?.clone())))
                .collect(),
        };
        for file in &self.files {
            check_cancel(cancel)?;
            let items = records
                .remove(&file.source.id())
                .unwrap_or_default()
                .into_iter()
                .filter_map(|diagnostic| language::diagnostic(&file.source, diagnostic))
                .collect();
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
