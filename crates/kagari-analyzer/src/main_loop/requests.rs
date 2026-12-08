//! Request admission, exact-input waiting and the single reply/cancellation registry.

use crate::{
    coordinator::ContextOutcome,
    handlers::{
        DocumentRequest, REFRESH_DECLARATIONS, decode,
        lifecycle::{self, Lifecycle},
    },
    main_loop::{Event, MainLoop, discovery::DiscoveryState},
    state::{ContextKey, ContextVersion},
    transport::TraceEvent,
};
use kagari_analyzer::workspace::discovery::DeclarationScan;
use kagari_base::cancellation::CancellationToken;
use kagari_sema::db::ProjectView;
use kagari_source::source::SourceFile;
use lsp_server::{ErrorCode, Request, RequestId, Response};
use lsp_types::{
    InitializeParams,
    request::{Initialize, Request as RequestMethod, Shutdown},
};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct Requests {
    active: HashMap<RequestId, Active>,
    next: u64,
}

struct Active {
    serial: u64,
    trace: RequestTrace,
    cancel: CancellationToken,
    // None denotes a dispatched worker, still cancellable by ID.
    pending: Option<Pending>,
}

struct RequestTrace {
    method: String,
    started: Option<Instant>,
    generation: Option<u64>,
    cache: Option<&'static str>,
}

impl Drop for Active {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

enum Pending {
    Document(WaitingDocument),
    Refresh(BTreeMap<u64, u64>),
}

struct WaitingDocument {
    request: DocumentRequest,
    file: Arc<SourceFile>,
    discovery: Option<BTreeMap<u64, u64>>,
    contexts: BTreeMap<ContextKey, ContextVersion>,
    waited: bool,
}

enum Admission {
    Wait,
    Empty,
    Error(ErrorCode, String),
    Document(Vec<Arc<ProjectView>>),
}

impl MainLoop<'_> {
    pub(super) fn handle_request(&mut self, request: Request) {
        let Request { id, method, params } = request;
        if self.requests.active.contains_key(&id) {
            // The outstanding request retains the ID and receives its one reply.
            eprintln!("kagari-analyzer: duplicate active LSP request ID {id}");
            return;
        }
        let trace = RequestTrace {
            method,
            started: self.trace.is_enabled().then(Instant::now),
            generation: (self.lifecycle == Lifecycle::Running && self.world.generation != 0)
                .then_some(self.world.generation),
            cache: None,
        };
        self.requests.next += 1;
        self.requests.active.insert(
            id.clone(),
            Active {
                serial: self.requests.next,
                trace,
                cancel: CancellationToken::default(),
                pending: None,
            },
        );
        let method = self.requests.active[&id].trace.method.clone();
        if let Err((code, error)) = self.route_request(&id, &method, params) {
            self.respond(Response::new_err(id, code as i32, error));
        }
    }

    fn route_request(
        &mut self,
        id: &RequestId,
        method: &str,
        params: Value,
    ) -> Result<(), (ErrorCode, String)> {
        let invalid = |error| (ErrorCode::InvalidParams, error);
        if self.lifecycle == Lifecycle::Shutdown {
            return Err((ErrorCode::InvalidRequest, "server has shut down".into()));
        }
        if method == Initialize::METHOD {
            if self.lifecycle != Lifecycle::Uninitialized {
                return Err((
                    ErrorCode::InvalidRequest,
                    "server is already initialized".into(),
                ));
            }
            let params: InitializeParams = decode(params).map_err(invalid)?;
            self.roots.watch_support = lifecycle::watch_support(&params);
            for root in lifecycle::roots(params, &self.cwd) {
                self.add_root(root);
            }
            self.lifecycle = Lifecycle::AwaitingInitialized;
            self.respond(Response::new_ok(id.clone(), lifecycle::capabilities()));
            return Ok(());
        }
        if self.lifecycle != Lifecycle::Running {
            return Err((
                ErrorCode::ServerNotInitialized,
                "server is not initialized".into(),
            ));
        }
        if method == Shutdown::METHOD {
            decode::<()>(params).map_err(invalid)?;
            self.lifecycle = Lifecycle::Shutdown;
            self.publication.stop();
            self.contexts.clear();
            for root in self.roots.entries.values_mut() {
                root.cancel_discovery();
            }
            let pending: Vec<_> = self
                .requests
                .active
                .keys()
                .filter(|key| *key != id)
                .cloned()
                .collect();
            for pending in pending {
                self.cancel_request(pending);
            }
            self.respond(Response::new_ok(id.clone(), ()));
            return Ok(());
        }
        if method == REFRESH_DECLARATIONS {
            decode::<()>(params).map_err(invalid)?;
            let roots: Vec<_> = self.roots.entries.keys().copied().collect();
            let waiting = roots
                .into_iter()
                .map(|root| {
                    (
                        root,
                        self.begin_discovery(root, DeclarationScan::RequireConfigured),
                    )
                })
                .collect();
            self.requests
                .active
                .get_mut(id)
                .expect("active request")
                .pending = Some(Pending::Refresh(waiting));
            self.changed(Duration::ZERO);
            return Ok(());
        }
        let Some(request) = DocumentRequest::parse(method, params) else {
            return Err((ErrorCode::MethodNotFound, "unsupported request".into()));
        };
        let request = request.map_err(invalid)?;
        let Some(file) = self
            .text
            .file(&self.world.sources, request.uri())
            .map_err(invalid)?
        else {
            self.respond(Response::new_ok(id.clone(), Value::Null));
            return Ok(());
        };
        if request.is_text_only() {
            self.dispatch(id.clone(), request, file, Vec::new(), None);
            return Ok(());
        }
        self.requests
            .active
            .get_mut(id)
            .expect("active request")
            .pending = Some(Pending::Document(WaitingDocument {
            request,
            file,
            discovery: None,
            contexts: BTreeMap::new(),
            waited: false,
        }));
        Ok(())
    }

    pub(super) fn advance_requests(&mut self) {
        let pending: Vec<_> = self
            .requests
            .active
            .iter()
            .filter(|(_, active)| active.pending.is_some())
            .map(|(id, _)| id.clone())
            .collect();
        for id in pending {
            let work = self
                .requests
                .active
                .get_mut(&id)
                .and_then(|active| active.pending.take())
                .expect("pending request");
            self.advance_request(id, work);
        }
    }

    fn advance_request(&mut self, id: RequestId, mut work: Pending) {
        let decision = match &mut work {
            Pending::Document(document) => self.admission(document),
            Pending::Refresh(waiting) => match self.discoveries(waiting) {
                Ok(true) => Admission::Empty,
                Ok(false) => Admission::Wait,
                Err((code, error)) => Admission::Error(code, error),
            },
        };
        match decision {
            Admission::Wait => {
                self.requests
                    .active
                    .get_mut(&id)
                    .expect("active request")
                    .pending = Some(work)
            }
            Admission::Empty => self.respond(Response::new_ok(id, Value::Null)),
            Admission::Error(code, error) => {
                self.respond(Response::new_err(id, code as i32, error))
            }
            Admission::Document(views) => {
                let Pending::Document(document) = work else {
                    unreachable!("document admission")
                };
                self.dispatch(
                    id,
                    document.request,
                    document.file,
                    views,
                    Some(if document.waited { "miss" } else { "hit" }),
                );
            }
        }
    }

    fn admission(&self, document: &mut WaitingDocument) -> Admission {
        let modified = || {
            Admission::Error(
                ErrorCode::ContentModified,
                "document or its analysis context changed".into(),
            )
        };
        if self
            .world
            .sources
            .file(document.file.id())
            .is_none_or(|file| file.revision() != document.file.revision())
        {
            return modified();
        }
        let keys = self.context_keys(&document.file);
        let relevant = self.roots.relevant(document.file.name());
        let involved = relevant
            .iter()
            .copied()
            .chain(keys.iter().filter_map(ContextKey::root));
        let discovery = document.discovery.get_or_insert_with(|| {
            involved
                .clone()
                .map(|root| {
                    let state = &self.roots.entries[&root].state;
                    let id = match state {
                        DiscoveryState::Committed(id)
                        | DiscoveryState::InFlight(id)
                        | DiscoveryState::Failed(id, _) => *id,
                    };
                    (root, id)
                })
                .collect()
        });
        if involved
            .into_iter()
            .any(|root| !discovery.contains_key(&root))
        {
            return modified();
        }
        let discovered = match self.discoveries(discovery) {
            Ok(ready) => ready,
            Err((code, error)) => return Admission::Error(code, error),
        };
        // Pin already-known package contexts even while a different owning root
        // is discovering. A loose context is provisional until all owners are known.
        if document
            .contexts
            .iter()
            .any(|(key, version)| !keys.contains(key) || self.live_version(key) != Some(*version))
        {
            return modified();
        }
        for key in keys {
            if (discovered || matches!(key, ContextKey::Package(..)))
                && let Some(version) = self.live_version(&key)
            {
                document.contexts.insert(key, version);
            }
        }
        if !discovered {
            document.waited = true;
            return Admission::Wait;
        }
        let mut views = Vec::new();
        let mut waiting = false;
        for (key, version) in &document.contexts {
            match &self.contexts[key].outcome {
                Some(ContextOutcome::Ready(_)) => {
                    let Some((published, view)) = self.world.ready.get(key) else {
                        return modified();
                    };
                    if published != version {
                        return modified();
                    }
                    views.push(view.clone());
                }
                Some(ContextOutcome::RecoveryDiagnostics(_)) => return Admission::Empty,
                Some(ContextOutcome::Failed(message)) => {
                    return Admission::Error(ErrorCode::RequestFailed, message.clone());
                }
                Some(ContextOutcome::Superseded) => return modified(),
                None => waiting = true,
            }
        }
        if waiting {
            document.waited = true;
            Admission::Wait
        } else {
            Admission::Document(views)
        }
    }

    fn discoveries(&self, requirements: &BTreeMap<u64, u64>) -> Result<bool, (ErrorCode, String)> {
        let mut ready = true;
        for (&root, &id) in requirements {
            match self.roots.entries.get(&root).map(|root| &root.state) {
                Some(DiscoveryState::Committed(active)) if *active == id => {}
                Some(DiscoveryState::InFlight(active)) if *active == id => ready = false,
                Some(DiscoveryState::Failed(active, error)) if *active == id => {
                    return Err((ErrorCode::RequestFailed, error.clone()));
                }
                _ => {
                    return Err((
                        ErrorCode::ContentModified,
                        "workspace discovery was superseded".into(),
                    ));
                }
            }
        }
        Ok(ready)
    }

    fn dispatch(
        &mut self,
        id: RequestId,
        request: DocumentRequest,
        file: Arc<SourceFile>,
        views: Vec<Arc<ProjectView>>,
        cache: Option<&'static str>,
    ) {
        let active = self.requests.active.get_mut(&id).expect("active request");
        active.trace.cache = cache;
        let serial = active.serial;
        let cancel = active.cancel.clone();
        let emit = self.emit.clone();
        let reply_id = id.clone();
        #[cfg(test)]
        let hook = self.hooks.request.clone();
        let pool = if request.is_text_only() {
            &self.syntax
        } else {
            &self.interactive
        };
        let result = pool.submit(move || {
            #[cfg(test)]
            if let Some(hook) = hook {
                hook(&reply_id, &views);
            }
            if cancel.check().is_err() {
                return;
            }
            let reply = match request.run(&file, &views, &cancel) {
                Ok(value) => Response::new_ok(reply_id, value),
                Err(error) => Response::new_err(reply_id, ErrorCode::RequestFailed as i32, error),
            };
            let _ = emit.send(Event::Reply(serial, reply));
        });
        if let Err(error) = result {
            self.respond(Response::new_err(
                id,
                ErrorCode::RequestFailed as i32,
                error,
            ));
        }
    }

    pub(super) fn cancel_request(&mut self, id: RequestId) {
        self.respond(Response::new_err(
            id,
            ErrorCode::RequestCanceled as i32,
            "request cancelled".into(),
        ));
    }

    pub(super) fn complete_worker(&mut self, serial: u64, response: Response) {
        if self
            .requests
            .active
            .get(&response.id)
            .is_some_and(|active| active.serial == serial)
        {
            self.respond(response);
        }
    }

    fn respond(&mut self, response: Response) {
        let Some(active) = self.requests.active.remove(&response.id) else {
            return;
        };
        if let Some(started) = active.trace.started {
            let status = match &response.response_result {
                Ok(_) => "ok",
                Err(err) if err.code == ErrorCode::RequestCanceled as i32 => "cancelled",
                Err(err) if err.code == ErrorCode::ContentModified as i32 => "content_modified",
                Err(_) => "error",
            };
            if let Err(error) = self.trace.record(TraceEvent {
                method: &active.trace.method,
                generation: active.trace.generation,
                elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
                cache: active.trace.cache,
                status,
                source_cache: None,
            }) {
                eprintln!("kagari-analyzer: could not write trace: {error}");
            }
        }
        self.outgoing.push(response.into());
    }
}
