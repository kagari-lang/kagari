//! Debounced Lane 2 diagnostics and admission against live inputs.

use crate::{
    check_runner::CheckAnalysis,
    coordinator::ContextOutcome,
    diagnostics::{
        DiagnosticInputStamp, DiagnosticSource, DiagnosticStore, DiagnosticUpdate, LiveDocument,
    },
    language::diagnostics::project,
    main_loop::{Event, MainLoop, TraceContext, WorkerTrace},
    protocol::source_uri,
    state::{ContextKey, ContextVersion, RunId},
    transport::TraceEvent,
};
use kagari_base::cancellation::CancellationToken;
use kagari_lint::{lint_files, policy::Policy, registry::LintId};
use kagari_source::{identity::FileId, source::SourceFile};
use lsp_server::Notification;
use lsp_types::{
    Diagnostic, DiagnosticSeverity, DiagnosticTag, PublishDiagnosticsParams, Uri,
    notification::{Notification as NotificationMethod, PublishDiagnostics},
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    mem,
    sync::Arc,
    time::{Duration, Instant},
};

// Only coalesce a transient empty publication. Analysis and its
// independent debounce continue while the previous underline is visible.
const CLEAR_WINDOW: Duration = Duration::from_millis(40);

#[derive(Default)]
pub(super) struct Publication {
    store: DiagnosticStore,
    published: BTreeMap<FileId, Published>,
    deferred: BTreeSet<FileId>,
    pending_clear: Option<(FileId, Instant)>,
    next: u64,
    run: Option<Run>,
    busy: bool,
}

pub(super) struct OpenTiming {
    generation: u64,
    queued: Duration,
    elapsed: Duration,
}

#[derive(Serialize)]
struct OpenTrace {
    #[serde(flatten)]
    worker: WorkerTrace<'static>,
    file_id: FileId,
    diagnostic_count: usize,
}

impl OpenTrace {
    fn from_batch(timing: OpenTiming, updates: &[DiagnosticUpdate], at_ms: f64) -> Option<Self> {
        let update = updates.first()?;
        let DiagnosticInputStamp::Open {
            revision,
            client_version,
        } = update.stamp
        else {
            return None;
        };
        Some(Self {
            file_id: update.file,
            diagnostic_count: updates.iter().map(|update| update.items.len()).sum(),
            worker: WorkerTrace {
                context: Some(TraceContext::new(&update.context, update.version)),
                source_revision: Some(revision),
                queued_ms: timing.queued.as_secs_f64() * 1000.0,
                event: TraceEvent {
                    method: "openDiagnostics",
                    generation: Some(timing.generation),
                    elapsed_ms: timing.elapsed.as_secs_f64() * 1000.0,
                    at_ms,
                    cache: None,
                    status: "ready",
                    source_cache: None,
                    signature_reuse: None,
                    document_version: Some(client_version),
                    run_id: Some(update.run.0),
                },
            },
        })
    }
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
    submitted: BTreeSet<(ContextVersion, bool)>,
    focus: Option<FileId>,
}

impl Drop for Run {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl Publication {
    pub(super) fn focus(&mut self, file: Option<FileId>) {
        if let Some(run) = &mut self.run {
            run.focus = file;
        }
    }

    pub(super) fn focused_file(&self) -> Option<FileId> {
        self.run.as_ref()?.focus
    }

    pub(super) fn finish(&mut self) {
        self.busy = false;
    }

    pub(super) fn remaining(&self) -> Option<Duration> {
        let clear = self
            .pending_clear
            .map(|(_, deadline)| deadline.saturating_duration_since(Instant::now()));
        self.debounce_remaining().into_iter().chain(clear).min()
    }

    fn debounce_remaining(&self) -> Option<Duration> {
        let (start, delay) = self.run.as_ref()?.debounce?;
        Some(delay.saturating_sub(start.elapsed()))
    }

    pub(super) fn stop(&mut self) {
        self.run = None;
        self.pending_clear = None;
    }
}

impl MainLoop<'_> {
    pub(super) fn restart_diagnostics(&mut self, delay: Duration, edit: Option<FileId>) {
        // Only the currently edited file can wait. Save, reconfiguration
        // and changing a dependency all end a previous edit's wait.
        if let Some((previous, _)) = self.publication.pending_clear
            && Some(previous) != edit
        {
            self.publication.pending_clear = None;
            self.publish_file(previous);
        }
        let now = Instant::now();
        let publication = &mut self.publication;
        if let Some(file) = edit
            && publication.pending_clear.is_none()
            && publication
                .published
                .get(&file)
                .is_some_and(|prev| !prev.items.is_empty())
        {
            #[cfg(test)]
            let window = self.hooks.clear_window.unwrap_or(CLEAR_WINDOW);
            #[cfg(not(test))]
            let window = CLEAR_WINDOW;
            publication.pending_clear = Some((file, now + window));
        }
        publication.next += 1;
        publication.run = Some(Run {
            id: RunId(publication.next),
            debounce: (!delay.is_zero()).then_some((now, delay)),
            focus: edit,
            cancel: CancellationToken::default(),
            submitted: BTreeSet::new(),
        });
    }

    fn awaiting_replacement(&self, file: FileId) -> bool {
        let Some(run) = &self.publication.run else {
            return false;
        };
        let mut waiting = false;
        for (key, slot) in &self.contexts {
            if !slot.files.contains(&file) {
                continue;
            }
            if !self.roots.committed(key.root()) {
                // Checking this overlay can reuse the existing graph.
                // Actual discovery withdraws the owner immediately.
                if !self.roots.inspecting_overlay(key.root(), file) {
                    return false;
                }
                waiting = true;
            } else if !self.publication.store.has_open_diagnostics(
                file,
                key,
                self.config.lint_enabled,
            ) {
                // The worker emits updates before its finish event. A
                // finished submission without a result cannot confirm clean.
                if matches!(
                    slot.outcome,
                    Some(ContextOutcome::Failed(_) | ContextOutcome::Superseded)
                ) || (!self.publication.busy
                    && run
                        .submitted
                        .contains(&(slot.version, run.focus == Some(file))))
                {
                    return false;
                }
                waiting = true;
            }
        }
        waiting
    }

    fn flush_clear(&mut self) {
        if let Some((file, deadline)) = self.publication.pending_clear
            && (Instant::now() >= deadline || !self.awaiting_replacement(file))
        {
            self.publication.pending_clear = None;
            self.publish_file(file);
        }
    }

    pub(super) fn schedule_diagnostics(&mut self) {
        // Check even on turns with queued traffic or a busy worker.
        self.flush_clear();
        if self
            .publication
            .debounce_remaining()
            .is_some_and(|delay| !delay.is_zero())
        {
            return;
        }
        let Some(run) = &mut self.publication.run else {
            return;
        };
        run.debounce = None;
        // Only Main retains the pending selection. A blocked worker pins one
        // view regardless of how many edits replace that selection.
        if self.publication.busy {
            return;
        }
        let physical = self.text.snapshot();
        let tracing = self.trace.is_enabled();
        let generation = self.world.generation;
        let focus = run.focus;
        // Dispatch the edited file in every ready owning context before
        // the other open files. A context version identifies one slot.
        let focused = focus.into_iter().flat_map(|file| {
            self.contexts
                .iter()
                .filter(move |(_, slot)| slot.files.contains(&file))
        });
        let candidates = focused
            .map(|entry| (entry, true))
            .chain(self.contexts.iter().map(|entry| (entry, false)));
        let preparing_focus = focus.is_some_and(|file| {
            self.contexts.iter().any(|(key, slot)| {
                slot.files.contains(&file)
                    && self.roots.committed(key.root())
                    && slot.outcome.is_none()
            })
        });
        for ((key, slot), priority) in candidates {
            if !priority && preparing_focus {
                return;
            }
            if slot.files.is_empty()
                || !self.roots.committed(key.root())
                || run.submitted.contains(&(slot.version, priority))
            {
                continue;
            }
            // Acquisition failures have no semantic view. Stamp their contribution
            // like open analysis so repair, edits and close invalidate it normally.
            if matches!(key, ContextKey::Standalone(..))
                && let Some(ContextOutcome::Failed(message)) = &slot.outcome
            {
                run.submitted.insert((slot.version, priority));
                for &id in slot
                    .files
                    .iter()
                    .filter(|&&id| (Some(id) == focus) == priority)
                {
                    let Some(file) = physical.file(id) else {
                        continue;
                    };
                    let Some(document) = self.text.open.get(&id) else {
                        continue;
                    };
                    let diagnostic = Diagnostic {
                        source: Some("kagari-host".into()),
                        severity: Some(DiagnosticSeverity::ERROR),
                        message: message.clone(),
                        ..Default::default()
                    };
                    let update = DiagnosticUpdate {
                        run: run.id,
                        file: id,
                        source: DiagnosticSource::Sema,
                        context: key.clone(),
                        version: slot.version,
                        stamp: DiagnosticInputStamp::Open {
                            revision: file.revision(),
                            client_version: document.version,
                        },
                        items: vec![diagnostic],
                    };
                    let _ = self.emit.send(Event::Diagnostics(vec![update], None));
                }
                continue;
            }
            let analysis = match &slot.outcome {
                Some(ContextOutcome::Ready(view)) => CheckAnalysis::View(view.clone()),
                Some(ContextOutcome::RecoveryDiagnostics(records)) => {
                    CheckAnalysis::Recovery(Arc::new(records.clone()))
                }
                _ => continue,
            };
            run.submitted.insert((slot.version, priority));
            let files: Vec<_> = slot
                .files
                .iter()
                .filter(|&&id| (Some(id) == focus) == priority)
                // Edits and saves prune changed documents and contexts before
                // dispatch. Keep admitted contributions from independent roots.
                .filter(|&&id| {
                    focus.is_none()
                        || priority
                        || !self.publication.store.has_open_diagnostics(
                            id,
                            key,
                            self.config.lint_enabled,
                        )
                })
                .filter_map(|id| {
                    Some((physical.file(*id)?.clone(), self.text.open.get(id)?.version))
                })
                .collect();
            if files.is_empty() {
                continue;
            }
            let emit = self.emit.clone();
            let run_id = run.id;
            let version = slot.version;
            let cancel = run.cancel.clone();
            let lint_enabled = self.config.lint_enabled;
            let unused_tag = self.client.unused_tag;
            let key = key.clone();
            #[cfg(test)]
            let hook = self.hooks.diagnostic.clone();
            #[cfg(test)]
            let before_publish = self.hooks.publish_diagnostics.clone();
            let submitted = tracing.then(Instant::now);
            let compute = move || {
                let started = submitted.map(|submitted| (Instant::now(), submitted.elapsed()));
                #[cfg(test)]
                if let Some(hook) = hook {
                    hook(&key);
                }
                let inputs = files.iter().map(|(file, _)| file.as_ref());
                let mut records = match analysis.diagnostics_for(inputs, false, &cancel) {
                    Ok(records) => records,
                    Err(error) => {
                        if cancel.check().is_ok() {
                            eprintln!("kagari-analyzer: cannot compute diagnostics: {error}");
                        }
                        return;
                    }
                };
                let mut lint = lint_for(&analysis, &files, lint_enabled, unused_tag, &cancel);
                for (file, client_version) in files {
                    if cancel.check().is_err() {
                        break;
                    }
                    let items = records.remove(&file.id()).unwrap_or_default();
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
                        let items = lint.remove(&file.id()).unwrap_or_default();
                        updates.push(update(DiagnosticSource::Lint, items));
                    }
                    let trace = started.map(|(started, queued)| OpenTiming {
                        generation,
                        queued,
                        elapsed: started.elapsed(),
                    });
                    let _ = emit.send(Event::Diagnostics(updates, trace));
                }
            };
            let finished = self.emit.clone();
            if let Err(error) = self.diagnostics.submit(move || {
                compute();
                let _ = finished.send(Event::OpenFinished);
            }) {
                eprintln!("kagari-analyzer: {error}");
            } else {
                self.publication.busy = true;
                return;
            }
        }
        // A failed submission will have no worker completion event.
        self.flush_clear();
    }

    pub(super) fn prune_diagnostics(&mut self) {
        self.invalidate_checks();
        // Discovery can withdraw a context and later restore the same slot.
        if let Some(run) = &mut self.publication.run {
            for (key, slot) in &self.contexts {
                if !self.roots.committed(key.root()) {
                    run.submitted.remove(&(slot.version, true));
                    run.submitted.remove(&(slot.version, false));
                }
            }
        }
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
        self.flush_deferred_diagnostics();
    }

    pub(super) fn flush_deferred_diagnostics(&mut self) {
        for file in mem::take(&mut self.publication.deferred) {
            // A superseding edit can evict the last never-published update.
            // Its disappearance isn't a clean verdict for the new version.
            if self.publication.store.contributors(file).next().is_some()
                || self
                    .publication
                    .published
                    .get(&file)
                    .is_some_and(|old| !old.items.is_empty())
            {
                self.publish_file(file);
            }
        }
    }

    pub(super) fn publish_updates(
        &mut self,
        updates: Vec<DiagnosticUpdate>,
        trace: Option<OpenTiming>,
    ) {
        let trace = trace.and_then(|timing| {
            OpenTrace::from_batch(timing, &updates, self.trace.timestamp(Instant::now()))
        });
        let physical = self.text.snapshot();
        let active_open = self.publication.run.as_ref().map(|run| run.id);
        let mut affected = BTreeSet::new();
        for update in updates {
            let file = update.file;
            let version = self.live_version(&update.context);
            let active = if update.source.workspace() {
                self.checks.active_target(&update.context, update.version)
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
        for &file in &affected {
            self.publish_file(file);
        }
        if let Some(mut trace) = trace {
            if !affected.contains(&trace.file_id) {
                trace.worker.event.status = "superseded";
            }
            self.record_trace(trace);
        }
    }

    pub(super) fn clear_lint(&mut self) {
        for file in self.publication.store.remove_source(DiagnosticSource::Lint) {
            self.publish_file(file);
        }
    }

    pub(super) fn close_diagnostics(&mut self, file: FileId, uri: Uri) {
        self.publication.deferred.remove(&file);
        if self
            .publication
            .pending_clear
            .is_some_and(|(id, _)| id == file)
        {
            self.publication.pending_clear = None;
        }
        if self.publication.published.remove(&file).is_some() {
            self.outgoing.push(publish(uri, None, Vec::new()).into());
        }
    }

    fn publish_file(&mut self, file: FileId) {
        // Keep accepting stamped contributions into the normal store. Only
        // the merge waits, including closed consumers absent from slot.files.
        if self.roots.entries.iter().any(|(&id, root)| {
            root.gated()
                && (self
                    .publication
                    .store
                    .contributors(file)
                    .any(|key| key.root() == Some(id))
                    || root
                        .graph
                        .as_ref()
                        .is_some_and(|graph| !graph.owners(file).is_empty())
                    || self
                        .contexts
                        .iter()
                        .any(|(key, slot)| key.root() == Some(id) && slot.files.contains(&file)))
        }) {
            self.publication.deferred.insert(file);
            return;
        }
        self.publication.deferred.remove(&file);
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
        if self
            .publication
            .pending_clear
            .is_some_and(|(id, _)| id == file)
        {
            if items.is_empty() {
                return;
            }
            self.publication.pending_clear = None;
        }
        let previous = self.publication.published.get(&file);
        if items.is_empty() {
            if previous.is_none() && version.is_none() {
                return;
            }
            // A previously clean file has no invalidation to send, even when
            // the first owner is healthy. Wait for the remaining owners.
            if version.is_some()
                && previous.is_none_or(|prev| prev.items.is_empty())
                && self.awaiting_replacement(file)
            {
                return;
            }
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

fn lint_for(
    analysis: &CheckAnalysis,
    files: &[(Arc<SourceFile>, i32)],
    enabled: bool,
    unused_tag: bool,
    cancel: &CancellationToken,
) -> BTreeMap<FileId, Vec<Diagnostic>> {
    let mut by_file = BTreeMap::<_, Vec<_>>::new();
    if enabled && let CheckAnalysis::View(view) = analysis {
        let selected: BTreeMap<_, _> = files
            .iter()
            .map(|(file, _)| (file.id(), file.as_ref()))
            .collect();
        match lint_files(view, selected.keys().copied(), cancel)
            .and_then(|evidence| evidence.replay(&Policy::default(), cancel))
        {
            Ok(records) => {
                for record in records {
                    if cancel.check().is_err() {
                        return BTreeMap::new();
                    }
                    // Only these rules report the binding name itself. Dimming
                    // an entire statement could hide an effectful initializer.
                    let unused = unused_tag
                        && matches!(
                            LintId::parse(&record.code),
                            Some(LintId::UnusedBinding | LintId::UnusedParameter)
                        );
                    if let Some(span) = record.span
                        && let Some(file) = selected.get(&span.file)
                        && let Some(mut item) =
                            project(file, "kagari-lint", record, |id| view.source(id))
                    {
                        if unused {
                            item.tags = Some(vec![DiagnosticTag::UNNECESSARY]);
                        }
                        by_file.entry(span.file).or_default().push(item);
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
