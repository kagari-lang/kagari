//! LSP event loop: all document, graph, request and publication commits happen here.

mod contexts;
mod discovery;
mod publication;
mod requests;
mod sync;

use crate::{
    coordinator::{BuildMetrics, ContextOutcome, Coordinator},
    diagnostics::DiagnosticUpdate,
    handlers::lifecycle::Lifecycle,
    scheduler::Pool,
    state::{
        ContextKey, ContextSlot, ContextVersion, ServerConfig, WorldSnapshot, text::TextState,
    },
    transport::{TraceEvent, TraceSink, TraceSourceCache},
};
use crossbeam_channel::{Receiver, Sender, after, never, select, unbounded};

use kagari_source::source_database::SourceDatabase;
use lsp_server::{Connection, Message, Response};
use std::{
    collections::BTreeMap,
    io::{self, Error, ErrorKind},
    path::PathBuf,
    process::ExitCode,
    sync::Arc,
    thread,
    time::Duration,
};

use self::{
    discovery::{DiscoveryReport, Roots},
    publication::Publication,
    requests::Requests,
};

enum Event {
    Discovered {
        root: u64,
        discovery: u64,
        result: Result<Box<DiscoveryReport>, String>,
    },
    Context(
        ContextKey,
        ContextVersion,
        ContextOutcome,
        Option<BuildMetrics>,
    ),
    Reply(u64, Response),
    Diagnostics(Vec<DiagnosticUpdate>),
}

pub(crate) struct MainLoop<'a> {
    trace: &'a TraceSink,
    lifecycle: Lifecycle,
    config: ServerConfig,
    world: Arc<WorldSnapshot>,
    cwd: PathBuf,
    text: TextState,
    roots: Roots,
    contexts: BTreeMap<ContextKey, ContextSlot>,
    next_context: u64,
    requests: Requests,
    publication: Publication,
    outgoing: Vec<Message>,
    events: Receiver<Event>,
    emit: Sender<Event>,
    discovery: Pool,
    interactive: Pool,
    syntax: Pool,
    diagnostics: Pool,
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
    pub(crate) request: Option<TestRequestHook>,
    pub(crate) diagnostic: Option<TestDiagnosticHook>,
    pub(crate) build: Option<BuildHook>,
    pub(crate) publish_diagnostics: Option<TestPublishHook>,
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
        Ok(Self {
            trace,
            lifecycle: Lifecycle::Uninitialized,
            config,
            world: Arc::new(WorldSnapshot::default()),
            cwd,
            text: TextState::new(sources),
            roots: Roots::default(),
            contexts: BTreeMap::new(),
            next_context: 0,
            requests: Requests::default(),
            publication: Publication::default(),
            outgoing: Vec::new(),
            events,
            emit,
            discovery: Pool::spawn("kagari-discovery", 2)?,
            interactive: Pool::spawn("kagari-interactive", workers)?,
            syntax: Pool::spawn("kagari-syntax", 1)?,
            diagnostics: Pool::spawn("kagari-diagnostics", 1)?,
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
                    Ok(Message::Response(response)) => { self.watch_response(response); None }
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
    }

    fn handle_event(&mut self, event: Event) {
        if self.lifecycle != Lifecycle::Running {
            return;
        }
        match event {
            Event::Discovered {
                root,
                discovery,
                result,
            } => self.commit_discovery(root, discovery, result),
            Event::Context(key, version, outcome, metrics) => {
                if let Some(metrics) = metrics {
                    self.record_phase(
                        "semanticPreparation",
                        metrics.elapsed,
                        outcome.trace_status(),
                        Some(metrics.cache),
                    );
                }
                if let Some(context) = self.contexts.get_mut(&key)
                    && context.version == version
                {
                    context.outcome = Some(outcome);
                    self.publish_context(&key);
                }
            }
            Event::Reply(serial, response) => self.complete_worker(serial, response),
            Event::Diagnostics(updates) => self.publish_updates(updates),
        }
    }

    fn record_phase(
        &self,
        method: &str,
        elapsed: Duration,
        status: &str,
        source_cache: Option<TraceSourceCache>,
    ) {
        if let Err(error) = self.trace.record(TraceEvent {
            method,
            generation: Some(self.world.generation),
            elapsed_ms: elapsed.as_secs_f64() * 1000.0,
            cache: None,
            status,
            source_cache,
        }) {
            eprintln!("kagari-analyzer: could not write trace: {error}");
        }
    }
}
