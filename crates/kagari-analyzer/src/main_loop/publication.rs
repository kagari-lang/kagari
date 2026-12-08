//! Debounced Lane 2 diagnostics and admission against live inputs.

use crate::{
    coordinator::ContextOutcome,
    diagnostics::{DiagnosticSource, DiagnosticStore, DiagnosticUpdate},
    language,
    main_loop::{Event, MainLoop},
    state::{ContextKey, ContextVersion, RunId},
};
use kagari_base::cancellation::CancellationToken;
use kagari_sema::db::ProjectView;
use kagari_source::{
    diagnostic::Diagnostic as SourceDiagnostic, identity::FileId, source::SourceFile,
};
use lsp_server::Notification;
use lsp_types::{
    Diagnostic, PublishDiagnosticsParams, Uri,
    notification::{Notification as NotificationMethod, PublishDiagnostics},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::{Duration, Instant},
};

type Records = BTreeMap<FileId, Vec<SourceDiagnostic>>;

#[derive(Default)]
pub(super) struct Publication {
    store: DiagnosticStore,
    published: BTreeMap<FileId, (i32, Vec<Diagnostic>)>,
    next: u64,
    run: Option<Run>,
}

struct Run {
    id: RunId,
    debounce: Option<(Instant, Duration)>,
    cancel: CancellationToken,
    submitted: BTreeSet<(ContextKey, ContextVersion)>,
}

impl Drop for Run {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl Publication {
    pub(super) fn restart(&mut self, delay: Duration) {
        self.next += 1;
        self.run = Some(Run {
            id: RunId(self.next),
            debounce: Some((Instant::now(), delay)),
            cancel: CancellationToken::default(),
            submitted: BTreeSet::new(),
        });
    }

    pub(super) fn remaining(&self) -> Option<Duration> {
        let (start, delay) = self.run.as_ref()?.debounce?;
        Some(delay.saturating_sub(start.elapsed()))
    }

    pub(super) fn stop(&mut self) {
        self.run = None;
    }
}

#[derive(Clone)]
enum Analysis {
    View(Arc<ProjectView>),
    Recovery(Arc<Records>),
}

impl MainLoop<'_> {
    pub(super) fn schedule_diagnostics(&mut self) {
        if self
            .publication
            .remaining()
            .is_some_and(|delay| !delay.is_zero())
        {
            return;
        }
        let Some(run) = &mut self.publication.run else {
            return;
        };
        run.debounce = None;
        let physical = self.text.snapshot();
        for (key, slot) in &self.contexts {
            if slot.files.is_empty()
                || !self.roots.committed(key.root())
                || run.submitted.contains(&(key.clone(), slot.version))
            {
                continue;
            }
            let analysis = match &slot.outcome {
                Some(ContextOutcome::Ready(view)) => Analysis::View(view.clone()),
                Some(ContextOutcome::RecoveryDiagnostics(records)) => {
                    Analysis::Recovery(Arc::new(records.clone()))
                }
                _ => continue,
            };
            let files: Vec<_> = slot
                .files
                .iter()
                .filter_map(|id| {
                    Some((physical.file(*id)?.clone(), self.text.open.get(id)?.version))
                })
                .collect();
            let emit = self.emit.clone();
            let run_id = run.id;
            let version = slot.version;
            let cancel = run.cancel.clone();
            run.submitted.insert((key.clone(), version));
            let key = key.clone();
            #[cfg(test)]
            let hook = self.hooks.diagnostic.clone();
            #[cfg(test)]
            let before_publish = self.hooks.publish_diagnostics.clone();
            if let Err(error) = self.diagnostics.submit(move || {
                #[cfg(test)]
                if let Some(hook) = hook {
                    hook(&key);
                }
                let mut records = match diagnostics_for(&analysis, &files, &cancel) {
                    Ok(records) => records,
                    Err(error) => {
                        if cancel.check().is_ok() {
                            eprintln!("kagari-analyzer: cannot compute diagnostics: {error}");
                        }
                        return;
                    }
                };
                for (file, client_version) in files {
                    if cancel.check().is_err() {
                        break;
                    }
                    let items = records
                        .remove(&file.id())
                        .unwrap_or_default()
                        .into_iter()
                        .filter_map(|record| language::diagnostic(&file, record))
                        .collect();
                    let update = DiagnosticUpdate {
                        run: run_id,
                        file: file.id(),
                        source: DiagnosticSource::Sema,
                        context: key.clone(),
                        version,
                        revision: file.revision(),
                        client_version,
                        items,
                    };
                    #[cfg(test)]
                    if let Some(hook) = &before_publish {
                        hook(&update);
                    }
                    let _ = emit.send(Event::Diagnostic(update));
                }
            }) {
                eprintln!("kagari-analyzer: {error}");
            }
        }
    }

    pub(super) fn prune_diagnostics(&mut self) {
        let affected = self.publication.store.retain_valid(
            |file| self.text.stamp(file),
            |key| {
                self.roots
                    .committed(key.root())
                    .then(|| self.contexts.get(key).map(|slot| slot.version))
                    .flatten()
            },
        );
        for file in affected {
            if self
                .publication
                .published
                .get(&file)
                .is_some_and(|(_, items)| !items.is_empty())
            {
                self.publish_file(file);
            }
        }
    }

    pub(super) fn publish_update(&mut self, update: DiagnosticUpdate) {
        let Some(run) = &self.publication.run else {
            return;
        };
        let file = update.file;
        let version = self.live_version(&update.context);
        if self
            .publication
            .store
            .update(update, run.id, self.text.stamp(file), version)
        {
            self.publish_file(file);
        }
    }

    pub(super) fn close_diagnostics(&mut self, file: FileId, uri: Uri) {
        if self.publication.published.remove(&file).is_some() {
            self.outgoing.push(publish(uri, None, Vec::new()).into());
        }
    }

    fn publish_file(&mut self, file: FileId) {
        let Some(document) = self.text.open.get(&file) else {
            return;
        };
        let items = self
            .publication
            .store
            .merged(file, self.text.stamp(file), |key| self.live_version(key));
        if self
            .publication
            .published
            .get(&file)
            .is_some_and(|(version, previous)| *version == document.version && *previous == items)
        {
            return;
        }
        self.publication
            .published
            .insert(file, (document.version, items.clone()));
        self.outgoing
            .push(publish(document.uri.clone(), Some(document.version), items).into());
    }
}

fn diagnostics_for(
    analysis: &Analysis,
    files: &[(Arc<SourceFile>, i32)],
    cancel: &CancellationToken,
) -> Result<Records, String> {
    // Prepare shared semantic prerequisites once for the entire context.
    let ids = files.iter().map(|(file, _)| file.id());
    match analysis {
        Analysis::View(view) => view
            .diagnostics_for(ids, cancel)
            .map(|batch| batch.into_diagnostics())
            .map_err(|error| error.to_string()),
        Analysis::Recovery(records) => Ok(ids
            .filter_map(|id| Some((id, records.get(&id)?.clone())))
            .collect()),
    }
}

fn publish(uri: Uri, version: Option<i32>, items: Vec<Diagnostic>) -> Notification {
    Notification::new(
        PublishDiagnostics::METHOD.into(),
        PublishDiagnosticsParams::new(uri, items, version),
    )
}
