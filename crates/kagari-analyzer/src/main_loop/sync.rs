//! Ordered LSP lifecycle and text/workspace notifications.

use crate::{
    handlers::{decode, lifecycle::Lifecycle},
    library,
    main_loop::MainLoop,
    protocol::source_name,
    state::text::Document,
};
use kagari_analyzer::workspace::discovery::DeclarationScan;
use lsp_server::{Notification, RequestId};
use lsp_types::{
    CancelParams, DidChangeConfigurationParams, DidChangeWatchedFilesParams,
    DidSaveTextDocumentParams, InitializedParams, NumberOrString, WorkDoneProgressCancelParams,
    notification::{
        Cancel, DidChangeConfiguration, DidChangeTextDocument, DidChangeWatchedFiles,
        DidChangeWorkspaceFolders, DidCloseTextDocument, DidOpenTextDocument, DidSaveTextDocument,
        Exit, Initialized, Notification as NotificationMethod, WorkDoneProgressCancel,
    },
};
use serde_json::Value;
use std::{
    process::ExitCode,
    time::{Duration, Instant},
};

impl MainLoop<'_> {
    pub(super) fn handle_notification(&mut self, notification: Notification) -> Option<ExitCode> {
        if notification.method == Exit::METHOD {
            let orderly =
                self.lifecycle == Lifecycle::Shutdown && decode::<()>(notification.params).is_ok();
            if !orderly {
                eprintln!("kagari-analyzer: exit requires a completed shutdown and no parameters");
            }
            return Some(if orderly {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            });
        }
        if let Err(error) = self.notification(&notification.method, notification.params) {
            eprintln!("kagari-analyzer: ignored {}: {error}", notification.method);
        }
        None
    }

    fn notification(&mut self, method: &str, params: Value) -> Result<(), String> {
        if method == Initialized::METHOD {
            if self.lifecycle != Lifecycle::AwaitingInitialized {
                return Err("unexpected initialized notification".into());
            }
            decode::<InitializedParams>(params)?;
            self.lifecycle = Lifecycle::Running;
            self.register_format_watch();
            for id in self.roots.entries.keys().copied().collect::<Vec<_>>() {
                self.begin_discovery(id, DeclarationScan::RequireConfigured);
            }
            self.changed(Duration::ZERO);
            return Ok(());
        }
        if self.lifecycle != Lifecycle::Running {
            return Err("notification outside the running session".into());
        }
        match method {
            DidOpenTextDocument::METHOD => match self.text.open(decode(params)?)? {
                Document::Editable(name) => self.refresh_document(&name, Duration::ZERO),
                Document::Library(id) if self.library_context(id).is_none() => {
                    self.synchronize_contexts()
                }
                Document::Library(_) => {}
            },
            DidChangeTextDocument::METHOD => {
                let started = self.trace.is_enabled().then(Instant::now);
                let before = self.text.snapshot().revision();
                let changed = decode(params).and_then(|params| self.text.change(params));
                if let Some(started) = started {
                    let status = if changed.is_ok() { "ok" } else { "error" };
                    self.record_phase("textIngestion", started.elapsed(), status);
                }
                let Some(name) = changed? else { return Ok(()) };
                let file = self.text.sources.file_id(&name).expect("changed overlay");
                self.restart_diagnostics(self.config.debounce, Some(file));
                if before != self.text.snapshot().revision() {
                    self.changed_overlay(&name, file);
                }
                // Identical source revisions can carry a new client version.
                self.prune_diagnostics();
            }
            DidCloseTextDocument::METHOD => match self.text.close(decode(params)?)? {
                Document::Editable((name, id, uri)) => {
                    self.tokens.close(id);
                    self.close_diagnostics(id, uri);
                    self.refresh_document(&name, Duration::ZERO);
                }
                Document::Library(id) => {
                    self.tokens.close(id);
                    self.retire_library_context();
                }
            },
            DidSaveTextDocument::METHOD => {
                let params: DidSaveTextDocumentParams = decode(params)?;
                let name = source_name(&params.text_document.uri)?;
                if !library::reserved(&name) && !self.roots.standalone_readonly(&name) {
                    self.save_document(&name);
                    self.publication.focus(self.text.sources.file_id(&name));
                    self.check_on_save();
                }
            }
            DidChangeWorkspaceFolders::METHOD => self.change_folders(decode(params)?),
            DidChangeConfiguration::METHOD => {
                let params: DidChangeConfigurationParams = decode(params)?;
                let previous_check = self.config.check_on_save.clone();
                let previous_hints = self.config.inlay_hints;
                let previous_lenses = self.config.code_lens;
                let previous_debounce = self.config.debounce;
                let previous_threads = self.config.max_check_threads;
                let previous_lint = self.config.lint_enabled;
                self.config.update(params.settings)?;
                self.refresh_presentation(
                    previous_hints != self.config.inlay_hints,
                    previous_lenses != self.config.code_lens,
                );
                if previous_check != self.config.check_on_save {
                    self.stop_checks();
                    self.prune_diagnostics();
                }
                if previous_debounce != self.config.debounce
                    || previous_threads != self.config.max_check_threads
                    || previous_lint != self.config.lint_enabled
                    || previous_check != self.config.check_on_save
                {
                    self.restart_diagnostics(self.config.debounce, None);
                }
                if previous_lint && !self.config.lint_enabled {
                    self.clear_lint();
                }
            }
            DidChangeWatchedFiles::METHOD => {
                let params: DidChangeWatchedFilesParams = decode(params)?;
                let paths = params
                    .changes
                    .iter()
                    .map(|change| source_name(&change.uri).map(|name| (name, change.typ)))
                    .collect::<Result<Vec<_>, _>>()?;
                let paths: Vec<_> = paths
                    .into_iter()
                    .filter(|(name, _)| !library::reserved(name))
                    .collect();
                self.watched_paths(&paths);
            }
            Cancel::METHOD => {
                let params: CancelParams = decode(params)?;
                let id = match params.id {
                    NumberOrString::Number(id) => RequestId::from(id),
                    NumberOrString::String(id) => RequestId::from(id),
                };
                self.cancel_request(id);
            }
            WorkDoneProgressCancel::METHOD => {
                let params: WorkDoneProgressCancelParams = decode(params)?;
                self.cancel_check_progress(params.token);
            }
            _ if method.starts_with("$/") => {}
            _ => return Err("unsupported notification".into()),
        }
        Ok(())
    }

    fn refresh_document(&mut self, name: &str, delay: Duration) {
        self.roots.document_changed(name);
        let mut affected = self.reconcile_unfoldered(None);
        affected.extend(self.roots.relevant(name));
        affected.sort_unstable();
        affected.dedup();
        for id in affected {
            self.begin_discovery(id, DeclarationScan::AllowMissing);
        }
        self.changed(delay);
    }
}
