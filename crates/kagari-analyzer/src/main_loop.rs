//! LSP event loop: all document, graph, request and publication commits happen here.

mod checks;
mod contexts;
mod discovery;
mod indexing;
mod publication;
mod requests;
mod sync;

use crate::{
    coordinator::{BuildMetrics, ContextOutcome, Coordinator},
    diagnostics::DiagnosticUpdate,
    handlers::lifecycle::{ClientFeatures, Lifecycle},
    handlers::{refactoring::EditTarget, semantic_tokens::TokenHistory},
    scheduler::Pool,
    state::{
        ContextKey, ContextSlot, ContextVersion, RunId, ServerConfig, WorldSnapshot,
        text::TextState,
    },
    transport::{TraceEvent, TraceSignatureReuse, TraceSink},
    watch::WatchTarget,
};
use crossbeam_channel::{Receiver, Sender, after, never, select, unbounded};

use kagari_analyzer::{lexical_index::LexicalIndex, workspace::discovery::DiscoveryError};
use kagari_base::cancellation::Cancelled;
use kagari_source::{identity::Revision, source_database::SourceDatabase};
use lsp_server::{Connection, Message, Response};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    io::{self, Error, ErrorKind},
    path::PathBuf,
    process::ExitCode,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use self::{
    checks::{CheckWorker, Checks},
    discovery::{DiscoveryReport, OverlayReport, Roots},
    indexing::Indexing,
    publication::{OpenTiming, Publication},
    requests::{Requests, file_rename::FileMoves, semantic_tokens::TokenReply},
};

enum Event {
    TokenReply(Box<TokenReply>),
    Indexed(
        Revision,
        Result<Arc<LexicalIndex>, Cancelled>,
        Option<Duration>,
    ),
    Discovered {
        root: u64,
        discovery: u64,
        target: Option<Box<WatchTarget>>,
        result: Result<Box<DiscoveryReport>, DiscoveryError>,
    },
    EchoInspected {
        root: u64,
        discovery: u64,
        paths: BTreeMap<String, u64>,
        equal: bool,
    },
    OverlayInspected {
        root: u64,
        discovery: u64,
        report: OverlayReport,
    },
    Context(
        ContextKey,
        ContextVersion,
        ContextOutcome,
        Option<BuildMetrics>,
    ),
    FileMoves(Box<FileMoves>),
    Reply(u64, Response, Option<TraceSignatureReuse>, Vec<EditTarget>),
    LooseEditsChecked(u64, Response, Vec<EditTarget>),
    Diagnostics(Vec<DiagnosticUpdate>, Option<OpenTiming>),
    OpenFinished,
    RootFinished,
    CheckWorkerTrace {
        worker: CheckWorker,
        queued: Duration,
        status: &'static str,
        at: Instant,
        elapsed: Duration,
    },
    CheckFinished(CheckWorker, Result<(), String>),
}

#[derive(Serialize)]
struct WorkerTrace<'a> {
    #[serde(flatten)]
    event: TraceEvent<'a>,
    #[serde(flatten)]
    context: Option<TraceContext>,
    queued_ms: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_revision: Option<Revision>,
}

#[derive(Serialize)]
struct TraceContext {
    root: Option<u64>,
    package: Option<String>,
    context_version: u64,
}

impl TraceContext {
    fn new(key: &ContextKey, version: ContextVersion) -> Self {
        Self {
            root: key.root(),
            package: match key {
                ContextKey::Package(_, selection) => Some(selection.family.name().to_owned()),
                _ => None,
            },
            context_version: version.0,
        }
    }
}

pub(crate) struct MainLoop<'a> {
    trace: &'a TraceSink,
    lifecycle: Lifecycle,
    client: ClientFeatures,
    config: ServerConfig,
    world: Arc<WorldSnapshot>,
    cwd: PathBuf,
    text: TextState,
    roots: Roots,
    contexts: BTreeMap<ContextKey, ContextSlot>,
    next_context: u64,
    requests: Requests,
    tokens: TokenHistory,
    publication: Publication,
    checks: Checks,
    outgoing: Vec<Message>,
    events: Receiver<Event>,
    emit: Sender<Event>,
    discovery: Pool,
    indexing: Indexing,
    interactive: Pool,
    syntax: Pool,
    diagnostics: Pool,
    check_workers: Pool,
    coordinator: Coordinator,
    #[cfg(test)]
    hooks: Hooks,
}

#[cfg(test)]
use crate::coordinator::BuildHook;
#[cfg(test)]
use kagari_sema::db::ProjectView;
#[cfg(test)]
use lsp_server::RequestId;

#[cfg(test)]
#[derive(Clone, Default)]
pub(crate) struct Hooks {
    pub(crate) discover: Option<TestDiscoveryHook>,
    pub(crate) discovered: Option<TestDiscoveredHook>,
    pub(crate) inspected: Option<TestDiscoveredHook>,
    pub(crate) request: Option<TestRequestHook>,
    pub(crate) diagnostic: Option<TestDiagnosticHook>,
    /// Separate worker-order assertions from the production deadline on slow CI runners.
    pub(crate) clear_window: Option<Duration>,
    pub(crate) build: Option<BuildHook>,
    pub(crate) publish_diagnostics: Option<TestPublishHook>,
    pub(crate) publish_check: Option<TestPublishHook>,
}

#[cfg(test)]
type TestDiscoveryHook =
    std::sync::Arc<dyn Fn(&std::path::Path, u64) -> Result<(), String> + Send + Sync>;
#[cfg(test)]
type TestDiscoveredHook = std::sync::Arc<dyn Fn(&std::path::Path, u64) + Send + Sync>;

#[cfg(test)]
type TestRequestHook = Arc<dyn Fn(&RequestId, &[Arc<ProjectView>]) + Send + Sync>;
#[cfg(test)]
type TestDiagnosticHook = Arc<dyn Fn(&ContextKey) + Send + Sync>;

#[cfg(test)]
type TestPublishHook = Arc<dyn Fn(&DiagnosticUpdate) + Send + Sync>;

impl<'a> MainLoop<'a> {
    pub(crate) fn new(
        cwd: PathBuf,
        config: ServerConfig,
        trace: &'a TraceSink,
    ) -> io::Result<Self> {
        let sources = SourceDatabase::new(
            cwd.to_str()
                .ok_or_else(|| Error::other("workspace path is not UTF-8"))?,
        )
        .map_err(Error::other)?;
        let (emit, events) = unbounded();
        let completion = emit.clone();
        let coordinator = Coordinator::spawn(
            sources.root().to_owned(),
            trace.is_enabled(),
            move |key, version, outcome, metrics| {
                let _ = completion.send(Event::Context(key, version, outcome, metrics));
            },
        )?;
        // Keep resource use practical on hosts reporting very large CPU counts.
        let workers = thread::available_parallelism()
            .map_or(2, |cores| cores.get().saturating_sub(1).clamp(2, 8));
        let check_workers =
            thread::available_parallelism().map_or(1, |cores| (cores.get() / 2).max(1));
        Ok(Self {
            trace,
            lifecycle: Lifecycle::Uninitialized,
            client: ClientFeatures::default(),
            config,
            world: Arc::new(WorldSnapshot::default()),
            cwd,
            text: TextState::new(sources),
            roots: Roots::default(),
            contexts: BTreeMap::new(),
            next_context: 0,
            requests: Requests::default(),
            tokens: TokenHistory::default(),
            publication: Publication::default(),
            checks: Checks::new(check_workers),
            outgoing: Vec::new(),
            events,
            emit,
            discovery: Pool::spawn("kagari-discovery", 2)?,
            indexing: Indexing::new()?,
            interactive: Pool::spawn("kagari-interactive", workers)?,
            syntax: Pool::spawn("kagari-syntax", 1)?,
            diagnostics: Pool::spawn("kagari-diagnostics", 1)?,
            check_workers: Pool::spawn("kagari-check", check_workers)?,
            coordinator,
            #[cfg(test)]
            hooks: Hooks::default(),
        })
    }

    #[cfg(test)]
    pub(crate) fn with_hooks(mut self, hooks: Hooks) -> Self {
        self.hooks = hooks;
        self
    }

    pub(crate) fn run(mut self, connection: Connection) -> io::Result<ExitCode> {
        loop {
            let tick = self
                .publication
                .remaining()
                .map_or_else(never, |delay| after(delay.min(Duration::from_secs(3600))));
            let exit = select! {
                recv(connection.receiver) -> message => match message {
                    Ok(Message::Request(request)) => { self.handle_request(request); None }
                    Ok(Message::Notification(notification)) => self.handle_notification(notification),
                    Ok(Message::Response(response)) => {
                        if !self.lens_refresh_response(&response.id)
                            && !self.check_progress_response(&response)
                        {
                            self.watch_response(response);
                        }
                        None
                    }
                    Err(_) => {
                        eprintln!("kagari-analyzer: LSP input closed without an exit notification");
                        Some(ExitCode::FAILURE)
                    }
                },
                recv(self.events) -> event => {
                    self.handle_event(event.expect("main loop retains its event sender"));
                    None
                },
                recv(tick) -> _ => None,
            };
            if self.lifecycle == Lifecycle::Running {
                self.advance_requests();
                self.schedule_diagnostics();
                self.schedule_checks();
            }
            for message in self.outgoing.drain(..) {
                connection
                    .sender
                    .send(message)
                    .map_err(|_| Error::new(ErrorKind::BrokenPipe, "LSP output disconnected"))?;
            }
            if let Some(status) = exit {
                return Ok(status);
            }
        }
    }

    fn next_generation(&mut self) {
        let world = Arc::make_mut(&mut self.world);
        world.generation = world
            .generation
            .checked_add(1)
            .expect("world generation exhausted");
        world.sources = self.text.snapshot();
        self.offer_lexical_index();
    }

    fn handle_event(&mut self, event: Event) {
        if self.lifecycle != Lifecycle::Running {
            return;
        }
        let Some(event) = self.gate_reply(event) else {
            return;
        };
        match event {
            Event::Indexed(revision, result, elapsed) => {
                self.finish_lexical_index(revision, result, elapsed)
            }
            Event::Discovered {
                root,
                discovery,
                target,
                result,
            } => self.commit_discovery(root, discovery, target, result),
            Event::EchoInspected {
                root,
                discovery,
                paths,
                equal,
            } => self.finish_echoes(root, discovery, paths, equal),
            Event::OverlayInspected {
                root,
                discovery,
                report,
            } => self.commit_overlay(root, discovery, report),
            Event::Context(key, version, outcome, metrics) => {
                if let Some(metrics) = metrics {
                    self.record_trace(WorkerTrace {
                        context: Some(TraceContext::new(&key, version)),
                        source_revision: Some(metrics.revision),
                        queued_ms: metrics.queued.as_secs_f64() * 1000.0,
                        event: TraceEvent {
                            method: "semanticPreparation",
                            generation: Some(metrics.generation),
                            elapsed_ms: metrics.elapsed.as_secs_f64() * 1000.0,
                            at_ms: self.trace.timestamp(Instant::now()),
                            cache: None,
                            status: outcome.trace_status(),
                            source_cache: Some(metrics.cache),
                            signature_reuse: None,
                            document_version: None,
                            run_id: None,
                        },
                    });
                }
                if let Some(context) = self.contexts.get_mut(&key)
                    && context.version == version
                {
                    context.outcome = Some(outcome);
                    self.publish_context(&key);
                }
            }
            Event::FileMoves(moves) => self.admit_file_moves(*moves),
            Event::Reply(serial, response, signature_reuse, targets) => {
                self.complete_worker(serial, response, signature_reuse, targets)
            }
            Event::LooseEditsChecked(serial, response, targets) => {
                self.publish_reply(serial, response, targets)
            }
            Event::TokenReply(reply) => self.finish_semantic_tokens(*reply),
            Event::Diagnostics(updates, trace) => self.publish_updates(updates, trace),
            Event::OpenFinished => self.publication.finish(),
            Event::RootFinished => self.checks.running -= 1,
            Event::CheckWorkerTrace {
                worker,
                queued,
                status,
                at,
                elapsed,
            } => {
                let context = worker
                    .target
                    .as_ref()
                    .map(|(key, version)| TraceContext::new(key, *version));
                let status = if status != "started" && !self.checks.accepts(&worker) {
                    "superseded"
                } else {
                    status
                };
                self.record_trace(WorkerTrace {
                    context,
                    source_revision: None,
                    queued_ms: queued.as_secs_f64() * 1000.0,
                    event: TraceEvent {
                        method: "workspaceCheckWorker",
                        generation: Some(worker.generation),
                        elapsed_ms: elapsed.as_secs_f64() * 1000.0,
                        at_ms: self.trace.timestamp(at),
                        cache: None,
                        status,
                        source_cache: None,
                        signature_reuse: None,
                        document_version: None,
                        run_id: Some(worker.run.0),
                    },
                })
            }
            Event::CheckFinished(run, result) => self.check_finished(run, result),
        }
    }

    fn record_phase(&self, method: &str, elapsed: Duration, status: &str) {
        self.record_trace(TraceEvent {
            method,
            generation: Some(self.world.generation),
            elapsed_ms: elapsed.as_secs_f64() * 1000.0,
            at_ms: self.trace.timestamp(Instant::now()),
            cache: None,
            status,
            source_cache: None,
            signature_reuse: None,
            document_version: None,
            run_id: None,
        });
    }

    fn record_check(&self, method: &str, run: RunId, status: &str, at: Instant, elapsed: Duration) {
        self.record_trace(TraceEvent {
            method,
            generation: Some(self.world.generation),
            elapsed_ms: elapsed.as_secs_f64() * 1000.0,
            at_ms: self.trace.timestamp(at),
            cache: None,
            status,
            source_cache: None,
            signature_reuse: None,
            document_version: None,
            run_id: Some(run.0),
        });
    }

    fn record_trace(&self, event: impl Serialize) {
        if let Err(error) = self.trace.record(event) {
            eprintln!("kagari-analyzer: could not write trace: {error}");
        }
    }
}
