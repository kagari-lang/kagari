//! Request admission, exact-input waiting and the single reply/cancellation registry.

mod external_edits;
pub(super) mod file_rename;
pub(super) mod semantic_tokens;
mod text_edits;

use crate::{
    coordinator::ContextOutcome,
    handlers::{
        CompletionInput, DocumentRequest, REFRESH_DECLARATIONS, RUN_CHECK, RequestInput,
        SemanticRequest,
        code_lens::Capture as LensCapture,
        decode, formatting, inlay_hints,
        lifecycle::{self, ClientFeatures, Lifecycle},
        refactoring::{self, EditTarget, WorkspaceInputs},
    },
    library,
    main_loop::{Event, MainLoop, discovery::DiscoveryState},
    state::{ContextKey, ContextVersion},
    transport::{TraceEvent, TraceSignatureReuse},
};
use kagari_analyzer::workspace::{
    ProjectionError, discovery::DeclarationScan, module_files::ModuleFiles,
};
use kagari_base::cancellation::CancellationToken;
use kagari_sema::db::ProjectView;
use kagari_source::{
    identity::{FileId, Revision},
    source::SourceFile,
};
use lsp_server::{ErrorCode, Request, RequestId, Response};
use lsp_types::{
    InitializeParams, RenameFilesParams, WorkspaceSymbolParams,
    request::{
        CodeLensRefresh, Initialize, InlayHintRefreshRequest, InlayHintResolveRequest,
        PrepareRenameRequest, Rename, Request as RequestMethod, Shutdown, WillRenameFiles,
        WorkspaceSymbolRequest,
    },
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
    inputs: BTreeMap<u64, u64>,
    edit_generation: Option<u64>,
    external_paths: Vec<String>,
    owners: Option<OwnerInput>,
    text_edit: Option<text_edits::Input>,
    completion: Option<(FileId, CompletionInput)>,
    lens: Option<LensCapture>,
}

struct RequestTrace {
    method: String,
    started: Option<Instant>,
    generation: Option<u64>,
    cache: Option<&'static str>,
    signature_reuse: Option<TraceSignatureReuse>,
}

impl Drop for Active {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

enum Pending {
    Document(WaitingDocument),
    Refresh(BTreeMap<u64, u64>),
    WorkspaceSymbols(WorkspaceSymbolParams, BTreeMap<u64, u64>),
    FileRename(RenameFilesParams, BTreeMap<u64, u64>),
    Publication(Box<Event>),
}

struct WaitingDocument {
    request: DocumentRequest,
    file: Arc<SourceFile>,
    discovery: Option<BTreeMap<u64, u64>>,
    contexts: BTreeMap<ContextKey, ContextVersion>,
    waited: bool,
}

#[derive(PartialEq, Eq, Hash)]
struct DocumentStamp {
    file: FileId,
    revision: Revision,
    open: Option<(u64, i32)>,
    contexts: BTreeMap<ContextKey, ContextVersion>,
}

struct OwnerInput {
    file: FileId,
    revision: Revision,
    owners: BTreeMap<ContextKey, ContextVersion>,
}

#[derive(Default)]
struct DocumentInputs {
    views: Vec<Arc<ProjectView>>,
    owner_versions: Vec<ContextVersion>,
    module_files: Option<ModuleFiles>,
    workspace: Option<Box<WorkspaceInputs>>,
}

enum Admission {
    Wait,
    Empty,
    Error(ErrorCode, String),
    Document(DocumentInputs),
}

impl MainLoop<'_> {
    pub(super) fn refresh_presentation(&mut self, hints: bool, lenses: bool) {
        for (needed, method) in [
            (
                hints && self.client.refresh_inlay_hints,
                InlayHintRefreshRequest::METHOD,
            ),
            (
                lenses && self.client.refresh_code_lenses,
                CodeLensRefresh::METHOD,
            ),
        ] {
            if needed {
                self.requests.next += 1;
                let id = RequestId::from(format!("kagari-presentation-{}", self.requests.next));
                self.outgoing
                    .push(Request::new(id, method.to_owned(), ()).into());
            }
        }
    }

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
            signature_reuse: None,
        };
        self.requests.next += 1;
        self.requests.active.insert(
            id.clone(),
            Active {
                serial: self.requests.next,
                trace,
                cancel: CancellationToken::default(),
                pending: None,
                inputs: BTreeMap::new(),
                edit_generation: None,
                external_paths: Vec::new(),
                owners: None,
                text_edit: None,
                completion: None,
                lens: None,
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
            self.client = ClientFeatures::from_initialize(&params);
            self.tokens.negotiate(&params);
            self.set_check_progress(
                params
                    .capabilities
                    .window
                    .as_ref()
                    .is_some_and(|window| window.work_done_progress == Some(true)),
            );
            self.roots.watch_support = lifecycle::watch_support(&params);
            for root in lifecycle::roots(params, &self.cwd) {
                self.add_root(root);
            }
            self.lifecycle = Lifecycle::AwaitingInitialized;
            self.respond(Response::new_ok(
                id.clone(),
                lifecycle::capabilities(self.client, self.tokens.capability()),
            ));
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
            self.stop_checks();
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
        if method == InlayHintResolveRequest::METHOD && self.client.inlay_edit {
            let hint = inlay_hints::resolve(decode(params).map_err(invalid)?, |uri| {
                let file = self.text.file(&self.world.sources, uri).ok()??;
                self.hint_stamp(&file)
            })
            .map_err(invalid)?;
            self.respond(Response::new_ok(id.clone(), hint));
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
        if method == RUN_CHECK {
            decode::<()>(params).map_err(invalid)?;
            self.run_check();
            self.respond(Response::new_ok(id.clone(), ()));
            return Ok(());
        }
        let captures = || {
            self.roots
                .entries
                .keys()
                .map(|&root| (root, self.discovery_id(root)))
                .collect()
        };
        let workspace_request = match method {
            WorkspaceSymbolRequest::METHOD => Some(Pending::WorkspaceSymbols(
                decode(params.clone()).map_err(invalid)?,
                captures(),
            )),
            WillRenameFiles::METHOD => Some(Pending::FileRename(
                decode(params.clone()).map_err(invalid)?,
                captures(),
            )),
            _ => None,
        };
        if let Some(request) = workspace_request {
            self.requests
                .active
                .get_mut(id)
                .expect("active request")
                .pending = Some(request);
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
        if library::reserved(file.name()) && request.needs_editable_document() {
            self.respond(Response::new_ok(id.clone(), Value::Null));
            return Ok(());
        }
        let text_edit =
            if request.is_formatting() || matches!(request, DocumentRequest::SyntaxEdit(_)) {
                let Some(input) = self.text_edit_input(&request, &file) else {
                    self.respond(Response::new_ok(id.clone(), Value::Null));
                    return Ok(());
                };
                Some(input)
            } else {
                None
            };
        let active = self.requests.active.get_mut(id).expect("active request");
        active.text_edit = text_edit;
        if matches!(
            request,
            DocumentRequest::CodeLens(_) | DocumentRequest::ResolveLens(_)
        ) {
            active.lens = Some(LensCapture::new(
                file.id(),
                self.text.open.get(&file.id()),
                self.client.commands,
                self.config.code_lens,
            ));
        }
        if request.is_text_only() && !active.lens.is_some_and(|lens| lens.needs_target(&file)) {
            self.dispatch(id.clone(), request, file, DocumentInputs::default(), None);
            return Ok(());
        }
        if request.needs_completion_owners() {
            let open = self
                .text
                .open
                .get(&file.id())
                .map(|doc| (doc.epoch, doc.version));
            active.completion = Some((
                file.id(),
                CompletionInput {
                    config: self.config.completion,
                    open,
                },
            ));
        }
        active.pending = Some(Pending::Document(WaitingDocument {
            request,
            file,
            discovery: None,
            contexts: BTreeMap::new(),
            waited: false,
        }));
        Ok(())
    }

    pub(super) fn advance_requests(&mut self) {
        // A displaced root releases its check slot only on worker exit.
        let stale: Vec<_> = self
            .requests
            .active
            .iter()
            .filter(|(_, active)| {
                active.trace.method == "kagari/checkRoot"
                    && active
                        .owners
                        .as_ref()
                        .is_some_and(|input| !self.owners_current(input))
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in stale {
            self.respond(Response::new_err(
                id,
                ErrorCode::ContentModified as i32,
                "root inputs changed".into(),
            ));
        }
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
            Pending::Publication(_) => match self.discoveries(&self.requests.active[&id].inputs) {
                Ok(false) => Admission::Wait,
                Ok(true) => {
                    let Pending::Publication(event) = work else {
                        unreachable!()
                    };
                    self.handle_event(*event);
                    return;
                }
                Err((code, message)) => Admission::Error(code, message),
            },
            Pending::Refresh(waiting) => match self.workspace_ready(waiting) {
                Ok(true) => Admission::Empty,
                Ok(false) => Admission::Wait,
                Err((code, error)) => Admission::Error(code, error),
            },
            Pending::WorkspaceSymbols(_, roots)
                if roots.len() != self.roots.entries.len()
                    || self
                        .roots
                        .entries
                        .keys()
                        .any(|&id| roots.get(&id) != Some(&self.discovery_id(id))) =>
            {
                Admission::Error(
                    ErrorCode::ContentModified,
                    "workspace discovery was superseded".into(),
                )
            }
            Pending::WorkspaceSymbols(params, _) => match self.workspace_symbol_work(params) {
                Ok(Some(symbols)) => {
                    let Pending::WorkspaceSymbols(_, mut inputs) = work else {
                        unreachable!()
                    };
                    // Symbol search excludes failed roots; pin even pending roots
                    // until their original attempt has actually settled.
                    inputs.retain(|root, _| self.roots.committed(Some(*root)));
                    self.requests
                        .active
                        .get_mut(&id)
                        .expect("active request")
                        .inputs = inputs;
                    self.submit_workspace(id, false, move |cancel| {
                        (symbols.run(cancel), Vec::new())
                    });
                    return;
                }
                Ok(None) => Admission::Wait,
                Err(error) => Admission::Error(ErrorCode::RequestFailed, error),
            },
            Pending::FileRename(_, roots) => match self.discoveries(roots) {
                Ok(true)
                    if roots.len() == self.roots.entries.len()
                        && self.contexts.values().all(|slot| slot.outcome.is_some()) =>
                {
                    let Pending::FileRename(params, inputs) = work else {
                        unreachable!("file rename")
                    };
                    self.requests
                        .active
                        .get_mut(&id)
                        .expect("active request")
                        .inputs = inputs;
                    self.acquire_file_moves(id, params);
                    return;
                }
                Ok(true) if roots.len() != self.roots.entries.len() => Admission::Error(
                    ErrorCode::ContentModified,
                    "workspace folders changed".into(),
                ),
                Ok(_) => Admission::Wait,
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
            Admission::Document(inputs) => {
                let Pending::Document(document) = work else {
                    unreachable!("document admission")
                };
                self.requests
                    .active
                    .get_mut(&id)
                    .expect("active request")
                    .inputs = document.discovery.unwrap_or_default();
                if !inputs.owner_versions.is_empty()
                    || matches!(document.request, DocumentRequest::CheckRoot(_))
                    || (!library::reserved(document.file.name())
                        && matches!(
                            document.request,
                            DocumentRequest::Semantic(
                                SemanticRequest::Definition
                                    | SemanticRequest::Hover
                                    | SemanticRequest::Signature,
                                _
                            )
                        ))
                {
                    let active = self.requests.active.get_mut(&id).expect("active request");
                    active.owners = Some(OwnerInput {
                        file: document.file.id(),
                        revision: document.file.revision(),
                        owners: document.contexts,
                    });
                }
                self.dispatch(
                    id,
                    document.request,
                    document.file,
                    inputs,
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
        if !library::reserved(document.file.name())
            && self
                .world
                .sources
                .file(document.file.id())
                .is_none_or(|file| file.revision() != document.file.revision())
        {
            return modified();
        }
        let owners = self.context_keys(&document.file);
        if owners.is_empty() {
            return Admission::Empty;
        }
        let all_contexts = document.request.needs_all_contexts();
        let needs_workspace = document.request.needs_workspace_inputs();
        let rename = matches!(
            document.request,
            DocumentRequest::Semantic(
                SemanticRequest::PrepareRename | SemanticRequest::Rename(_),
                _
            )
        );
        let keys: Vec<_> = if all_contexts {
            self.contexts.keys().cloned().collect()
        } else {
            owners.clone()
        };
        let relevant = if all_contexts {
            self.roots.entries.keys().copied().collect()
        } else {
            let mut relevant = self.roots.dependencies(document.file.name());
            if owners.contains(&ContextKey::Rootless) || document.request.is_text_only() {
                relevant.extend(self.roots.provisional_roots(document.file.name()));
            }
            relevant
        };
        let involved = relevant
            .iter()
            .copied()
            .chain(keys.iter().filter_map(ContextKey::root));
        let discovery = document.discovery.get_or_insert_with(|| {
            involved
                .clone()
                .map(|root| (root, self.discovery_id(root)))
                .collect()
        });
        // A provisional route can resolve to a different file. Do not
        // inherit a failed result from that same, now unrelated, scan.
        if !all_contexts {
            discovery.retain(|root, id| {
                relevant.contains(root) || keys.iter().any(|key| key.root() == Some(*root))
                    || !matches!(self.roots.entries.get(root).map(|entry| &entry.state), Some(DiscoveryState::Failed(active, _)) if active == id)
            });
        }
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
        // Runnable lenses use committed module bindings, never semantic views.
        if document.request.is_text_only() {
            return if discovered {
                Admission::Document(DocumentInputs::default())
            } else {
                document.waited = true;
                Admission::Wait
            };
        }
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
        if !discovered
            || (matches!(document.request, DocumentRequest::CheckRoot(_))
                && !self.checks.available(self.config.max_check_threads.get()))
        {
            document.waited = true;
            return Admission::Wait;
        }
        let mut inputs = DocumentInputs::default();
        let needs_versions = document.request.needs_owner_versions(self.client);
        let mut consumers = Vec::new();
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
                    if owners.contains(key) {
                        inputs.views.push(view.clone());
                        if needs_versions {
                            inputs.owner_versions.push(*version);
                        }
                    }
                    if needs_workspace {
                        consumers.push(view.clone());
                    }
                }
                // Until the symbol is selected we don't know which importers
                // need to agree. Publication checks the actual targets.
                Some(ContextOutcome::RecoveryDiagnostics(_)) if !owners.contains(key) => {}
                Some(ContextOutcome::RecoveryDiagnostics(_)) if rename => {
                    return Admission::Error(
                        ErrorCode::RequestFailed,
                        "rename consumer has no semantic view".into(),
                    );
                }
                Some(ContextOutcome::RecoveryDiagnostics(_)) => return Admission::Empty,
                Some(ContextOutcome::Failed(_)) if rename && !owners.contains(key) => {}
                Some(ContextOutcome::Failed(_))
                    if !owners.contains(key)
                        && matches!(
                            &self.contexts[key].input,
                            Err(ProjectionError::StaleHost { files, .. }) if !files.contains(&document.file.id())
                        ) => {}
                Some(ContextOutcome::Failed(message)) => {
                    return Admission::Error(ErrorCode::RequestFailed, message.clone());
                }
                Some(ContextOutcome::Superseded) => return modified(),
                None => {
                    if matches!(document.request, DocumentRequest::CheckRoot(_)) {
                        self.coordinator.prioritize(key, *version);
                    }
                    waiting = true;
                }
            }
        }
        if waiting {
            document.waited = true;
            Admission::Wait
        } else {
            if matches!(
                document.request,
                DocumentRequest::Semantic(SemanticRequest::Completion, _)
            ) && !library::reserved(document.file.name())
                && owners
                    .iter()
                    .all(|key| matches!(key, ContextKey::Package(..)))
            {
                let graphs = owners.iter().filter_map(ContextKey::root).map(|root| {
                    self.roots.entries[&root]
                        .graph
                        .as_deref()
                        .expect("admitted package")
                });
                inputs.module_files = Some(ModuleFiles::new(self.text.open_paths(), graphs));
            }
            inputs.workspace = needs_workspace.then(|| Box::new(self.workspace_inputs(consumers)));
            Admission::Document(inputs)
        }
    }

    fn discovery_id(&self, root: u64) -> u64 {
        match self.roots.entries[&root].state {
            DiscoveryState::Committed(id)
            | DiscoveryState::InFlight(id)
            | DiscoveryState::Failed(id, _) => id,
        }
    }

    fn workspace_inputs(&self, views: Vec<Arc<ProjectView>>) -> WorkspaceInputs {
        // A quick fix commonly touches only the open file. Check editability on
        // the worker for actual targets instead of walking all files on main.
        let graphs = self
            .roots
            .entries
            .values()
            .filter_map(|root| root.graph.clone())
            .collect();

        WorkspaceInputs {
            views,
            physical: self.world.sources.clone(),
            graphs,
            open: self.text.open.clone(),
            touched: Default::default(),
        }
    }

    // A withheld view cannot vote on a rename. Its projected closure still
    // tells us whether it could consume an edited declaration.
    fn unavailable_consumer(
        &self,
        targets: impl Iterator<Item = FileId> + Clone,
    ) -> Option<String> {
        self.contexts.values().find_map(|slot| {
            if matches!(slot.outcome, Some(ContextOutcome::Ready(_))) {
                return None;
            }
            match &slot.input {
                Err(ProjectionError::StaleHost { message, files }) => targets
                    .clone()
                    .any(|id| files.contains(&id))
                    .then(|| message.clone()),
                Err(ProjectionError::Input(message)) => Some(message.clone()),
                Ok(snapshot) => targets
                    .clone()
                    .any(|id| snapshot.file(id).is_some())
                    .then(|| match &slot.outcome {
                        Some(ContextOutcome::Failed(message)) => message.clone(),
                        _ => "rename consumer has no semantic view".into(),
                    }),
            }
        })
    }

    fn workspace_ready(&self, roots: &BTreeMap<u64, u64>) -> Result<bool, (ErrorCode, String)> {
        let ready = self.discoveries(roots)?;
        if ready {
            for (key, slot) in &self.contexts {
                if key.root().is_some_and(|id| roots.contains_key(&id))
                    && let Err(ProjectionError::StaleHost { message, .. }) = &slot.input
                {
                    return Err((ErrorCode::RequestFailed, message.clone()));
                }
            }
        }
        Ok(ready)
    }

    fn discoveries(&self, requirements: &BTreeMap<u64, u64>) -> Result<bool, (ErrorCode, String)> {
        let mut ready = true;
        for (&root, &id) in requirements {
            match self.roots.entries.get(&root).map(|root| &root.state) {
                Some(DiscoveryState::Committed(active)) if *active == id => {
                    ready &= !self.roots.entries[&root].gated();
                }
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

    fn document_stamp(&self, file: &SourceFile) -> DocumentStamp {
        DocumentStamp {
            file: file.id(),
            revision: file.revision(),
            open: self
                .text
                .open
                .get(&file.id())
                .map(|open| (open.epoch, open.version)),
            contexts: self
                .context_keys(file)
                .into_iter()
                .filter_map(|key| Some((key.clone(), self.live_version(&key)?)))
                .collect(),
        }
    }

    fn hint_stamp(&self, file: &SourceFile) -> Option<u64> {
        if !self.client.inlay_edit
            || !self.config.inlay_hints.binding_types
            || !refactoring::editable(
                file,
                self.roots
                    .entries
                    .values()
                    .filter_map(|root| root.graph.as_deref()),
            )
            || self
                .roots
                .dependencies(file.name())
                .into_iter()
                .any(|root| !self.roots.committed(Some(root)) || self.roots.entries[&root].gated())
        {
            return None;
        }
        let stamp = self.document_stamp(file);
        stamp.open?;
        Some(inlay_hints::stamp(&stamp))
    }

    fn dispatch(
        &mut self,
        id: RequestId,
        request: DocumentRequest,
        file: Arc<SourceFile>,
        inputs: DocumentInputs,
        cache: Option<&'static str>,
    ) {
        let DocumentInputs {
            views,
            owner_versions,
            module_files,
            workspace,
        } = inputs;
        if let DocumentRequest::SemanticTokens(tokens) = request {
            self.dispatch_semantic_tokens(id, *tokens, file, views, cache);
            return;
        }
        let hint_stamp = match request {
            DocumentRequest::InlayHints(_) => self.hint_stamp(&file),
            _ => None,
        };
        let active = self.requests.active.get_mut(&id).expect("active request");
        active.trace.cache = cache;
        let root_check = matches!(request, DocumentRequest::CheckRoot(_));
        // Definitions borrow the client's URI spelling, but only their own
        // contexts determine freshness. A sibling may finish independently.
        active.edit_generation = (active.lens.is_some()
            || workspace.is_some()
                && !matches!(
                    request,
                    DocumentRequest::Semantic(SemanticRequest::Definition, _)
                ))
        .then_some(self.world.generation);
        let open_files: Vec<_> = if root_check {
            self.text.open.keys().copied().collect()
        } else {
            Vec::new()
        };
        let format = request.is_formatting().then(|| formatting::Settings {
            projects: self.roots.format_options(file.name()),
            max_width: self.config.format_width.clone(),
        });
        let serial = active.serial;
        let tracing = active.trace.started.is_some();
        let cancel = active.cancel.clone();
        let emit = self.emit.clone();
        let reply_id = id.clone();
        let client = self.client;
        let inlay_hints = self.config.inlay_hints;
        let code_lens = active
            .lens
            .map(|lens| {
                lens.input(
                    &file,
                    self.roots
                        .entries
                        .values()
                        .filter_map(|root| root.graph.as_deref()),
                )
            })
            .unwrap_or_default();
        let completion = active
            .completion
            .map(|(_, input)| input)
            .unwrap_or_default();
        let generation = self.world.generation;
        let lexical = request
            .uses_lexical_index()
            .then(|| self.world.lexical_index.clone())
            .flatten();
        #[cfg(test)]
        let hook = self.hooks.request.clone();
        let pool = if root_check {
            self.checks.running += 1;
            &self.check_workers
        } else if request.is_text_only() {
            &self.syntax
        } else {
            &self.interactive
        };
        let result = pool.submit(move || {
            #[cfg(test)]
            if let Some(hook) = hook {
                hook(&reply_id, &views);
            }
            if !root_check && cancel.check().is_err() {
                return;
            }
            let input = RequestInput {
                open_files: &open_files,
                views: &views,
                owner_versions: &owner_versions,
                module_files: module_files.as_ref(),
                lexical: lexical.as_deref(),
                client,
                workspace: workspace.as_deref(),
                inlay_hints,
                hint_stamp,
                code_lens,
                completion,
                format: format.as_ref(),
                generation,
            };
            let reply = match request.run(&file, &input, &cancel) {
                Ok(value) => Response::new_ok(reply_id, value),
                Err(error) => Response::new_err(reply_id, ErrorCode::RequestFailed as i32, error),
            };
            let mut signature_reuse = None;
            if tracing && reply.response_result.is_ok() {
                for reuse in views.iter().filter_map(|view| view.signature_reuse()) {
                    let total = signature_reuse.get_or_insert_with(TraceSignatureReuse::default);
                    total.type_surfaces |= reuse.type_surfaces;
                    total.callable_contracts += reuse.callable_contracts;
                }
            }
            let targets = workspace
                .map(|workspace| workspace.into_targets())
                .unwrap_or_default();
            let _ = emit.send(Event::Reply(serial, reply, signature_reuse, targets));
            if root_check {
                drop(views);
                let _ = emit.send(Event::RootFinished);
            }
        });
        if let Err(error) = result {
            if root_check {
                self.checks.running -= 1;
            }
            self.respond(Response::new_err(
                id,
                ErrorCode::RequestFailed as i32,
                error,
            ));
        }
    }

    fn submit_workspace(
        &mut self,
        id: RequestId,
        edit: bool,
        run: impl FnOnce(&CancellationToken) -> (Result<Value, String>, Vec<EditTarget>)
        + Send
        + 'static,
    ) {
        let active = self
            .requests
            .active
            .get_mut(&id)
            .expect("active workspace request");
        active.edit_generation = edit.then_some(self.world.generation);
        let serial = active.serial;
        let cancel = active.cancel.clone();
        let emit = self.emit.clone();
        let reply_id = id.clone();
        #[cfg(test)]
        let hook = self.hooks.request.clone();
        let pool = if edit {
            &self.interactive
        } else {
            &self.syntax
        };
        if let Err(error) = pool.submit(move || {
            if cancel.check().is_err() {
                return;
            }
            #[cfg(test)]
            if edit && let Some(hook) = hook {
                hook(&reply_id, &[]);
            }
            let (result, targets) = run(&cancel);
            let reply = match result {
                Ok(value) => Response::new_ok(reply_id, value),
                Err(error) => Response::new_err(reply_id, ErrorCode::RequestFailed as i32, error),
            };
            let _ = emit.send(Event::Reply(serial, reply, None, targets));
        }) {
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

    // A reply already in flight must cross the same gate as new admissions.
    // Keep it on its cancellable request, not on the discovery or check run.
    pub(super) fn gate_reply(&mut self, event: Event) -> Option<Event> {
        let (id, serial) = match &event {
            Event::Reply(serial, response, ..) | Event::LooseEditsChecked(serial, response, _) => {
                (&response.id, *serial)
            }
            Event::TokenReply(reply) => (&reply.id, reply.serial),
            Event::FileMoves(moves) => (&moves.id, moves.serial),
            _ => return Some(event),
        };
        let active = self
            .requests
            .active
            .get(id)
            .filter(|active| active.serial == serial)?;
        match self.discoveries(&active.inputs) {
            Ok(true) => Some(event),
            Ok(false) => {
                let active = self.requests.active.get_mut(id).expect("active request");
                active.pending = Some(Pending::Publication(Box::new(event)));
                None
            }
            Err((code, message)) => {
                self.respond(Response::new_err(id.clone(), code as i32, message));
                None
            }
        }
    }

    pub(super) fn complete_worker(
        &mut self,
        serial: u64,
        response: Response,
        signature_reuse: Option<TraceSignatureReuse>,
        targets: Vec<EditTarget>,
    ) {
        let Some(active) = self
            .requests
            .active
            .get_mut(&response.id)
            .filter(|active| active.serial == serial)
        else {
            return;
        };
        active.trace.signature_reuse = signature_reuse;
        if cfg!(windows)
            && !targets.is_empty()
            && response.response_result.is_ok()
            && active.edit_generation == Some(self.world.generation)
        {
            let paths = self.loose_edit_candidates(&targets);
            if !paths.is_empty() {
                return self.check_loose_edits(serial, response, targets, paths);
            }
        }
        self.publish_reply(serial, response, targets);
    }

    pub(super) fn publish_reply(
        &mut self,
        serial: u64,
        response: Response,
        targets: Vec<EditTarget>,
    ) {
        let Some(active) = self
            .requests
            .active
            .get_mut(&response.id)
            .filter(|active| active.serial == serial)
        else {
            return;
        };
        let lens_changed = active.lens.is_some_and(|lens| {
            !lens.current(
                self.text.open.get(&lens.file),
                self.client.commands,
                self.config.code_lens,
            )
        });
        let completion_changed = active.completion.is_some_and(|(file, input)| {
            self.text
                .open
                .get(&file)
                .map(|doc| (doc.epoch, doc.version))
                != input.open
                || self.config.completion.postfix.enable != input.postfix.enable
        });
        let text_edit = active.text_edit.take();
        // The generation covers discovery, ownership and semantic inputs.
        // A same-text version advance alone doesn't move that generation.
        let workspace_changed = active
            .edit_generation
            .is_some_and(|generation| generation != self.world.generation)
            || targets.iter().any(|target| {
                self.world
                    .sources
                    .file(target.file)
                    .is_none_or(|file| file.revision() != target.revision)
                    || match (&target.open, self.text.open.get(&target.file)) {
                        (Some(captured), Some(live)) => {
                            captured.epoch != live.epoch
                                || captured.uri != live.uri
                                || (!self.client.document_changes
                                    && captured.version != live.version)
                        }
                        (None, None) => false,
                        _ => true,
                    }
            });
        let rename = matches!(
            active.trace.method.as_str(),
            Rename::METHOD | PrepareRenameRequest::METHOD | WillRenameFiles::METHOD
        );
        let owner_changed = active
            .owners
            .take()
            .is_some_and(|input| !self.owners_current(&input));
        let response = if text_edit.is_some_and(|input| !self.text_edit_current(&input)) {
            Response::new_err(
                response.id,
                ErrorCode::ContentModified as i32,
                "document changed during the edit request".into(),
            )
        } else if workspace_changed || owner_changed || completion_changed || lens_changed {
            Response::new_err(
                response.id,
                ErrorCode::ContentModified as i32,
                "workspace changed during the request".into(),
            )
        } else if rename
            && !targets.is_empty()
            && let Some(message) =
                self.unavailable_consumer(targets.iter().map(|target| target.file))
        {
            Response::new_err(response.id, ErrorCode::RequestFailed as i32, message)
        } else {
            response
        };
        self.respond(response);
    }

    fn owners_current(&self, input: &OwnerInput) -> bool {
        let Some(file) = self.world.sources.file(input.file) else {
            return false;
        };
        if file.revision() != input.revision {
            return false;
        }
        let owners = self.context_keys(file);
        owners.len() == input.owners.len()
            && owners.iter().all(|key| {
                input
                    .owners
                    .get(key)
                    .is_some_and(|&version| self.live_version(key) == Some(version))
            })
    }

    fn respond(&mut self, response: Response) {
        let Some(active) = self.requests.active.remove(&response.id) else {
            return;
        };
        if let Some(started) = active.trace.started {
            let completed = Instant::now();
            let status = match &response.response_result {
                Ok(_) => "ok",
                Err(err) if err.code == ErrorCode::RequestCanceled as i32 => "cancelled",
                Err(err) if err.code == ErrorCode::ContentModified as i32 => "content_modified",
                Err(_) => "error",
            };
            self.record_trace(TraceEvent {
                method: &active.trace.method,
                generation: active.trace.generation,
                elapsed_ms: completed.duration_since(started).as_secs_f64() * 1000.0,
                at_ms: self.trace.timestamp(completed),
                cache: active.trace.cache,
                status,
                source_cache: None,
                signature_reuse: active.trace.signature_reuse,
                document_version: None,
                run_id: None,
            });
        }
        self.outgoing.push(response.into());
    }
}
