//! Debounced Lane 2 diagnostics and admission against live inputs.

use crate::{
    coordinator::ContextOutcome,
    diagnostics::{
        DiagnosticInputStamp, DiagnosticSource, DiagnosticStore, DiagnosticUpdate, LiveDocument,
    },
    language,
    main_loop::{Event, MainLoop},
    protocol::source_uri,
    state::{ContextKey, ContextVersion, RunId},
};
use kagari_base::cancellation::CancellationToken;
use kagari_lint::{lint_files, policy::Policy};
use kagari_sema::db::ProjectView;
use kagari_source::{
    diagnostic::Diagnostic as SourceDiagnostic, identity::FileId, presentation::DiagnosticRecord,
    source::SourceFile,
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
    published: BTreeMap<FileId, Published>,
    next: u64,
    run: Option<Run>,
}

struct Published {
    uri: Uri,
    version: Option<i32>,
    items: Vec<Diagnostic>,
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
        let tracing = self.trace.is_enabled();
        let generation = self.world.generation;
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
            let lint_enabled = self.config.lint_enabled;
            run.submitted.insert((key.clone(), version));
            let key = key.clone();
            #[cfg(test)]
            let hook = self.hooks.diagnostic.clone();
            #[cfg(test)]
            let before_publish = self.hooks.publish_diagnostics.clone();
            if let Err(error) = self.diagnostics.submit(move || {
                let started = tracing.then(Instant::now);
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
                let mut lint = lint_for(&analysis, &files, lint_enabled, &cancel);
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
                    let update = |source, items| DiagnosticUpdate {
                        run: run_id,
                        file: file.id(),
                        source,
                        context: key.clone(),
                        version,
                        stamp: DiagnosticInputStamp::Open {
                            revision: file.revision(),
                            client_version,
                        },
                        items,
                    };
                    let sema = update(DiagnosticSource::Sema, items);
                    #[cfg(test)]
                    if let Some(hook) = &before_publish {
                        hook(&sema);
                    }
                    let mut updates = vec![sema];
                    if lint_enabled {
                        let items = lint
                            .remove(&file.id())
                            .unwrap_or_default()
                            .into_iter()
                            .filter_map(|record| language::lint_diagnostic(&file, record))
                            .collect();
                        updates.push(update(DiagnosticSource::Lint, items));
                    }
                    if let Some(started) = started {
                        let _ = emit.send(Event::OpenDiagnostics {
                            generation,
                            document_version: client_version,
                            elapsed: started.elapsed(),
                        });
                    }
                    let _ = emit.send(Event::Diagnostics(updates));
                }
            }) {
                eprintln!("kagari-analyzer: {error}");
            }
        }
    }

    pub(super) fn prune_diagnostics(&mut self) {
        let physical = self.text.snapshot();
        let affected = self.publication.store.retain_valid(
            |file| {
                Some(LiveDocument {
                    source: physical.file(file)?,
                    client_version: self.text.open.get(&file).map(|document| document.version),
                })
            },
            |key| {
                self.roots
                    .committed(key.root())
                    .then(|| self.contexts.get(key).map(|slot| slot.version))
                    .flatten()
            },
            self.checks.active_run(),
        );
        for file in affected {
            if self
                .publication
                .published
                .get(&file)
                .is_some_and(|published| !published.items.is_empty())
            {
                self.publish_file(file);
            }
        }
    }

    pub(super) fn publish_updates(&mut self, updates: Vec<DiagnosticUpdate>) {
        let physical = self.text.snapshot();
        let active_open = self.publication.run.as_ref().map(|run| run.id);
        let active_workspace = self.checks.active_run();
        let mut affected = BTreeSet::new();
        for update in updates {
            let file = update.file;
            let version = self.live_version(&update.context);
            let active = if update.source.workspace() {
                active_workspace
            } else {
                active_open
            };
            let live = physical.file(file).map(|source| LiveDocument {
                source,
                client_version: self.text.open.get(&file).map(|document| document.version),
            });
            if self.publication.store.update(update, active, live, version) {
                affected.insert(file);
            }
        }
        for file in affected {
            self.publish_file(file);
        }
    }

    pub(super) fn clear_lint(&mut self) {
        for file in self.publication.store.remove_source(DiagnosticSource::Lint) {
            self.publish_file(file);
        }
    }

    pub(super) fn close_diagnostics(&mut self, file: FileId, uri: Uri) {
        if self.publication.published.remove(&file).is_some() {
            self.outgoing.push(publish(uri, None, Vec::new()).into());
        }
    }

    fn publish_file(&mut self, file: FileId) {
        let physical = self.text.snapshot();
        let open = self.text.open.get(&file);
        let version = open.map(|document| document.version);
        let live = physical.file(file).map(|source| LiveDocument {
            source,
            client_version: version,
        });
        let items = self.publication.store.merged(
            file,
            live,
            |key| self.live_version(key),
            self.checks.active_run(),
        );
        let previous = self.publication.published.get(&file);
        if previous.is_none() && version.is_none() && items.is_empty() {
            return;
        }
        let uri = open
            .map(|document| document.uri.clone())
            .or_else(|| live.and_then(|live| source_uri(live.source.name())))
            .or_else(|| previous.map(|previous| previous.uri.clone()));
        let Some(uri) = uri else {
            return;
        };
        if previous.is_some_and(|previous| {
            previous.uri == uri && previous.version == version && previous.items == items
        }) {
            return;
        }
        if version.is_none() && items.is_empty() {
            self.publication.published.remove(&file);
        } else {
            self.publication.published.insert(
                file,
                Published {
                    uri: uri.clone(),
                    version,
                    items: items.clone(),
                },
            );
        }
        self.outgoing.push(publish(uri, version, items).into());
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

fn lint_for(
    analysis: &Analysis,
    files: &[(Arc<SourceFile>, i32)],
    enabled: bool,
    cancel: &CancellationToken,
) -> BTreeMap<FileId, Vec<DiagnosticRecord>> {
    let mut by_file = BTreeMap::<_, Vec<_>>::new();
    if enabled && let Analysis::View(view) = analysis {
        let ids = files.iter().map(|(file, _)| file.id());
        match lint_files(view, ids, cancel)
            .and_then(|evidence| evidence.replay(&Policy::default(), cancel))
        {
            Ok(records) => {
                for record in records {
                    if let Some(span) = record.span {
                        by_file.entry(span.file).or_default().push(record);
                    }
                }
            }
            Err(error) if cancel.check().is_ok() => {
                eprintln!("kagari-analyzer: cannot compute lint diagnostics: {error}");
            }
            Err(_) => {}
        }
    }
    by_file
}

fn publish(uri: Uri, version: Option<i32>, items: Vec<Diagnostic>) -> Notification {
    Notification::new(
        PublishDiagnostics::METHOD.into(),
        PublishDiagnosticsParams::new(uri, items, version),
    )
}
