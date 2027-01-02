//! Main owns run admission, exact context requirements and work-done progress.

#[cfg(test)]
use super::TestPublishHook;
use super::{Event, MainLoop, discovery::DiscoveryState};
use crate::{
    check_runner::{CheckAnalysis, CheckContext, CheckFile, CheckJob},
    coordinator::ContextOutcome,
    scheduler::Pool,
    state::{
        CheckOnSaveMode, ContextKey, ContextSlot, ContextVersion, ExternalCheckCommand, RunId,
    },
};
use crossbeam_channel::Sender;
use kagari_base::cancellation::CancellationToken;
use lsp_server::{Message, Notification, Request, RequestId, Response};
use lsp_types::{
    NumberOrString, ProgressParams, ProgressParamsValue, ProgressToken, WorkDoneProgress,
    WorkDoneProgressBegin, WorkDoneProgressCreateParams, WorkDoneProgressEnd,
    WorkDoneProgressReport,
    notification::{Notification as NotificationMethod, Progress},
    request::{Request as RequestMethod, WorkDoneProgressCreate},
};
use std::{
    collections::{BTreeMap, VecDeque},
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

pub(super) struct Checks {
    capacity: usize,
    pub(super) running: usize,
    next_run: u64,
    progress_supported: bool,
    run: Option<CheckRun>,
}

impl Checks {
    pub(super) fn new(capacity: usize) -> Self {
        Self {
            capacity,
            running: 0,
            next_run: 0,
            progress_supported: false,
            run: None,
        }
    }

    /// A conflicted capture has not supplied contexts yet. Advance just that
    /// reservation; never reconstruct dispatched targets or restart a run.
    pub(super) fn retry_discovery(&mut self, root: u64, previous: u64, next: u64) {
        if let Some(run) = &mut self.run
            && let Some(waiting) = run.discoveries.get_mut(&root)
            && *waiting == previous
        {
            *waiting = next;
        }
    }

    pub(super) fn available(&self, limit: usize) -> bool {
        self.running < self.capacity.min(limit)
    }

    pub(super) fn accepts(&self, worker: &CheckWorker) -> bool {
        self.run.as_ref().is_some_and(|run| {
            run.id == worker.run
                && worker
                    .target
                    .as_ref()
                    .is_none_or(|(key, version)| run.accepts(key, *version))
        })
    }

    pub(super) fn active_target(&self, key: &ContextKey, version: ContextVersion) -> Option<RunId> {
        self.run
            .as_ref()
            .filter(|run| run.accepts(key, version))
            .map(|run| run.id)
    }

    pub(super) fn active_run(&self) -> Option<RunId> {
        // Retain the completed run while its results still match live inputs.
        self.run.as_ref().map(|run| run.id)
    }
}

enum ProgressState {
    Disabled,
    Requested,
    Running,
}

struct CheckRun {
    id: RunId,
    command: Option<Arc<ExternalCheckCommand>>,
    cancel: CancellationToken,
    discoveries: BTreeMap<u64, u64>,
    contexts: BTreeMap<ContextKey, ContextVersion>,
    // Keep even finished versions until the run ends. An edit to an
    // earlier target must not leave a later "workspace complete" verdict.
    dispatched: BTreeMap<ContextKey, (ContextVersion, CancellationToken)>,
    superseded: bool,
    external_roots: VecDeque<PathBuf>,
    progress: ProgressState,
    outstanding: usize,
    finished: usize,
    failed: usize,
    complete: bool,
    trace_started: Option<Instant>,
}

impl CheckRun {
    fn accepts(&self, key: &ContextKey, version: ContextVersion) -> bool {
        self.dispatched
            .get(key)
            .is_some_and(|(expected, _)| *expected == version)
    }

    fn token(&self) -> ProgressToken {
        NumberOrString::String(format!("kagari-check-{}", self.id.0))
    }

    fn request_id(&self) -> RequestId {
        RequestId::from(format!("kagari-check-progress-{}", self.id.0))
    }

    fn end_message(&self) -> String {
        if self.superseded {
            "Workspace check superseded".into()
        } else if self.failed > 0 {
            format!("{} workspace checks could not complete", self.failed)
        } else if self.finished == 0 {
            "No current package contexts to check".into()
        } else {
            "Workspace check complete".into()
        }
    }

    fn progress_end(&mut self, message: String) -> Option<Message> {
        let active = matches!(self.progress, ProgressState::Running);
        self.progress = ProgressState::Disabled;
        active.then(|| {
            progress(
                self.token(),
                WorkDoneProgress::End(WorkDoneProgressEnd {
                    message: Some(message),
                }),
            )
        })
    }
}

impl Drop for CheckRun {
    fn drop(&mut self) {
        self.cancel.cancel();
        for (_, cancel) in self.dispatched.values() {
            cancel.cancel();
        }
    }
}

impl MainLoop<'_> {
    pub(crate) fn set_check_progress(&mut self, supported: bool) {
        self.checks.progress_supported = supported;
    }

    pub(crate) fn run_check(&mut self) {
        self.start_check(true);
    }

    pub(super) fn check_on_save(&mut self) {
        self.start_check(false);
    }

    fn start_check(&mut self, manual: bool) {
        let command = match &self.config.check_on_save {
            CheckOnSaveMode::External { command } => Some(Arc::new(command.clone())),
            CheckOnSaveMode::InProcess => None,
            CheckOnSaveMode::Off if manual => None,
            CheckOnSaveMode::Off => return,
        };
        self.stop_checks();
        self.checks.next_run += 1;
        let mut run = CheckRun {
            id: RunId(self.checks.next_run),
            command,
            cancel: CancellationToken::default(),
            discoveries: BTreeMap::new(),
            contexts: BTreeMap::new(),
            external_roots: VecDeque::new(),
            progress: ProgressState::Disabled,
            outstanding: 0,
            dispatched: BTreeMap::new(),
            superseded: false,
            finished: 0,
            failed: 0,
            complete: false,
            trace_started: self.trace.is_enabled().then(Instant::now),
        };
        for (&id, root) in &self.roots.entries {
            if root.rootless {
                continue;
            }
            if run
                .command
                .as_ref()
                .is_some_and(|command| !command.verified_input)
            {
                run.external_roots.push_back(root.path.clone());
                continue;
            }
            match root.state {
                DiscoveryState::InFlight(discovery) => {
                    run.discoveries.insert(id, discovery);
                }
                DiscoveryState::Committed(_) => {
                    bind_contexts(&mut run.contexts, &self.contexts, id)
                }
                DiscoveryState::Failed(_, _) => run.failed += 1,
            }
        }
        if self.checks.progress_supported {
            run.progress = ProgressState::Requested;
            self.outgoing.push(
                Request::new(
                    run.request_id(),
                    WorkDoneProgressCreate::METHOD.into(),
                    WorkDoneProgressCreateParams { token: run.token() },
                )
                .into(),
            );
        }
        if let Some(started) = run.trace_started {
            self.record_check("workspaceCheck", run.id, "started", started, Duration::ZERO);
        }
        self.checks.run = Some(run);
        self.prune_diagnostics();
    }

    pub(crate) fn stop_checks(&mut self) {
        if let Some(mut run) = self.checks.run.take() {
            if let Some(end) = run.progress_end("Workspace check cancelled".into()) {
                self.outgoing.push(end);
            }
            if !run.complete
                && let Some(started) = run.trace_started
            {
                self.finish_check_trace(run.id, "cancelled", started);
            }
        }
    }

    pub(super) fn cancel_check_progress(&mut self, token: ProgressToken) {
        if self
            .checks
            .run
            .as_ref()
            .is_some_and(|run| run.token() == token && !run.complete)
        {
            self.stop_checks();
            self.prune_diagnostics();
        }
    }

    pub(super) fn check_progress_response(&mut self, response: &Response) -> bool {
        let Some(run) = &mut self.checks.run else {
            return false;
        };
        if run.request_id() != response.id {
            return false;
        }
        if !matches!(run.progress, ProgressState::Requested) {
            return true;
        }
        if response.response_result.is_err() {
            run.progress = ProgressState::Disabled;
            return true;
        }
        run.progress = ProgressState::Running;
        self.outgoing.push(progress(
            run.token(),
            WorkDoneProgress::Begin(WorkDoneProgressBegin {
                title: "Kagari workspace check".into(),
                cancellable: Some(true),
                ..Default::default()
            }),
        ));
        if run.complete
            && let Some(end) = run.progress_end(run.end_message())
        {
            self.outgoing.push(end);
        }
        true
    }

    // Called with diagnostic invalidation, including the transition into
    // pending discovery. Unrelated roots keep their worker and results.
    pub(super) fn invalidate_checks(&mut self) {
        let Some(run) = self.checks.run.as_mut().filter(|run| !run.complete) else {
            return;
        };
        run.dispatched.retain(|key, (version, cancel)| {
            if self.roots.committed(key.root())
                && self
                    .contexts
                    .get(key)
                    .is_some_and(|slot| slot.version == *version)
            {
                return true;
            }
            cancel.cancel();
            run.superseded = true;
            false
        });
    }

    pub(super) fn schedule_checks(&mut self) {
        let Some(run) = &mut self.checks.run else {
            return;
        };
        if run.complete {
            return;
        }
        run.discoveries.retain(|&id, discovery| {
            match self.roots.entries.get(&id).map(|root| &root.state) {
                Some(DiscoveryState::InFlight(current)) if current == discovery => return true,
                Some(DiscoveryState::Committed(current)) if current == discovery => {
                    bind_contexts(&mut run.contexts, &self.contexts, id);
                }
                Some(DiscoveryState::Failed(current, _)) if current == discovery => run.failed += 1,
                _ => run.superseded = true,
            }
            false
        });
        let capacity = self
            .checks
            .capacity
            .min(self.config.max_check_threads.get());
        let snapshot = self.text.snapshot();
        let dispatch = Dispatch {
            workers: &self.check_workers,
            emit: &self.emit,
            generation: self.world.generation,
            tracing: run.trace_started.is_some(),
            #[cfg(test)]
            before_publish: self.hooks.publish_check.as_ref(),
        };
        run.contexts.retain(|key, version| {
            let root = key
                .root()
                .and_then(|id| self.roots.entries.get(&id))
                .filter(|root| matches!(root.state, DiscoveryState::Committed(_)));
            let slot = self
                .contexts
                .get(key)
                .filter(|slot| slot.version == *version);
            let Some((root, slot)) = root.zip(slot) else {
                run.superseded = true;
                return false;
            };
            let analysis = match &slot.outcome {
                Some(ContextOutcome::Ready(view)) if self.checks.running < capacity => {
                    CheckAnalysis::View(view.clone())
                }
                Some(ContextOutcome::RecoveryDiagnostics(records))
                    if self.checks.running < capacity =>
                {
                    CheckAnalysis::Recovery(Arc::new(records.clone()))
                }
                Some(ContextOutcome::Failed(_)) => {
                    run.failed += 1;
                    return false;
                }
                Some(ContextOutcome::Superseded) => {
                    run.superseded = true;
                    return false;
                }
                _ => return true,
            };
            let file = |id| {
                Some(CheckFile {
                    source: snapshot.file(id)?.clone(),
                    client_version: self.text.open.get(&id).map(|open| open.version),
                })
            };
            let files = match &analysis {
                CheckAnalysis::View(view) => view
                    .physical_sources()
                    .files()
                    .filter_map(|source| file(source.id()))
                    .collect(),
                CheckAnalysis::Recovery(records) => {
                    records.keys().copied().filter_map(file).collect()
                }
            };
            let context = CheckContext {
                key: key.clone(),
                focus: self.publication.focused_file(),
                version: *version,
                analysis,
                files,
            };
            let job = if let Some(command) = &run.command {
                CheckJob::Verified(context, command.clone(), root.path.clone())
            } else {
                CheckJob::InProcess(context)
            };
            let cancel = CancellationToken::default();
            if dispatch.submit(run.id, &cancel, job) {
                run.dispatched.insert(key.clone(), (*version, cancel));
                self.checks.running += 1;
                run.outstanding += 1;
            } else {
                run.failed += 1;
            }
            false
        });
        while self.checks.running < capacity {
            let Some(root) = run.external_roots.pop_front() else {
                break;
            };
            let command = run.command.clone().expect("external check command");
            if dispatch.submit(run.id, &run.cancel, CheckJob::External(command, root)) {
                self.checks.running += 1;
                run.outstanding += 1;
            } else {
                run.failed += 1;
            }
        }
        if run.discoveries.is_empty()
            && run.contexts.is_empty()
            && run.external_roots.is_empty()
            && run.outstanding == 0
        {
            run.complete = true;
            run.dispatched.clear();
            if matches!(run.progress, ProgressState::Running)
                && let Some(end) = run.progress_end(run.end_message())
            {
                self.outgoing.push(end);
            }
            if let Some(started) = run.trace_started {
                let id = run.id;
                let status = if run.superseded {
                    "superseded"
                } else if run.failed == 0 {
                    "completed"
                } else {
                    "error"
                };
                self.finish_check_trace(id, status, started);
            }
        }
    }

    fn finish_check_trace(&self, run: RunId, status: &str, started: Instant) {
        let now = Instant::now();
        self.record_check(
            "workspaceCheck",
            run,
            status,
            now,
            now.duration_since(started),
        );
    }

    pub(super) fn check_finished(&mut self, worker: CheckWorker, result: Result<(), String>) {
        self.checks.running -= 1;
        let Some(run) = self.checks.run.as_mut().filter(|run| run.id == worker.run) else {
            return;
        };
        run.outstanding -= 1;
        if let Some((key, version)) = worker.target
            && !run.accepts(&key, version)
        {
            return;
        }
        run.finished += 1;
        if let Err(error) = result {
            run.failed += 1;
            eprintln!("kagari-analyzer: {error}");
        }
        if matches!(run.progress, ProgressState::Running) {
            self.outgoing.push(progress(
                run.token(),
                WorkDoneProgress::Report(WorkDoneProgressReport {
                    message: Some(format!("{} workspace checks finished", run.finished)),
                    ..Default::default()
                }),
            ));
        }
    }
}

fn bind_contexts(
    pending: &mut BTreeMap<ContextKey, ContextVersion>,
    live: &BTreeMap<ContextKey, ContextSlot>,
    root: u64,
) {
    pending.extend(live.iter().filter_map(|(key, slot)| match key {
        ContextKey::Package(owner, _) if *owner == root => Some((key.clone(), slot.version)),
        _ => None,
    }));
}

#[derive(Clone)]
pub(super) struct CheckWorker {
    pub(super) run: RunId,
    pub(super) target: Option<(ContextKey, ContextVersion)>,
    pub(super) generation: u64,
}

struct Dispatch<'a> {
    generation: u64,
    workers: &'a Pool,
    emit: &'a Sender<Event>,
    tracing: bool,
    #[cfg(test)]
    before_publish: Option<&'a TestPublishHook>,
}

impl Dispatch<'_> {
    fn submit(&self, run: RunId, cancel: &CancellationToken, job: CheckJob) -> bool {
        let worker = CheckWorker {
            run,
            generation: self.generation,
            target: match &job {
                CheckJob::InProcess(context) | CheckJob::Verified(context, ..) => {
                    Some((context.key.clone(), context.version))
                }
                CheckJob::External(..) => None,
            },
        };
        let emit = self.emit.clone();
        let cancel = cancel.clone();
        let tracing = self.tracing;
        #[cfg(test)]
        let before_publish = self.before_publish.cloned();
        let submitted = tracing.then(Instant::now);
        let result = self.workers.submit(move || {
            let started = submitted.map(|queued| (Instant::now(), queued));
            if let Some((at, queued)) = started {
                let _ = emit.send(Event::CheckWorkerTrace {
                    worker: worker.clone(),
                    queued: at.duration_since(queued),
                    status: "started",
                    at,
                    elapsed: Duration::ZERO,
                });
            }
            let result = job.execute(run, &cancel, |update| {
                #[cfg(test)]
                if let Some(before_publish) = &before_publish {
                    before_publish(&update);
                }
                let _ = emit.send(Event::Diagnostics(vec![update], None));
            });
            if let Some((started, queued)) = started {
                let at = Instant::now();
                let status = if cancel.check().is_err() {
                    "cancelled"
                } else if result.is_ok() {
                    "completed"
                } else {
                    "error"
                };
                let _ = emit.send(Event::CheckWorkerTrace {
                    worker: worker.clone(),
                    queued: started.duration_since(queued),
                    status,
                    at,
                    elapsed: at.duration_since(started),
                });
            }
            let _ = emit.send(Event::CheckFinished(worker, result));
        });
        if let Err(error) = result {
            eprintln!("kagari-analyzer: {error}");
            false
        } else {
            true
        }
    }
}

fn progress(token: ProgressToken, done: WorkDoneProgress) -> Message {
    Notification::new(
        Progress::METHOD.into(),
        ProgressParams {
            token,
            value: ProgressParamsValue::WorkDone(done),
        },
    )
    .into()
}
