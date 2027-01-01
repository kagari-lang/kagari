//! An in-memory LSP peer for tests of the real server loop.

use crate::{
    cli::TraceTarget,
    main_loop::{Hooks, MainLoop},
    protocol::{local_file_path, source_uri},
    state::ServerConfig,
    transport::TraceSink,
};
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, bounded};
use kagari_source::line_index::{LineIndex, PositionEncoding};
use lsp_server::{
    Connection, ErrorCode, Message, Notification, Request, RequestId, Response, ResponseError,
};
use lsp_types::{
    ClientCapabilities, DidChangeTextDocumentParams, DidCloseTextDocumentParams,
    DidOpenTextDocumentParams, DidSaveTextDocumentParams, GotoDefinitionParams,
    GotoDefinitionResponse, InitializeParams, InitializedParams, Location, Position,
    PositionEncodingKind, ProgressParams, PublishDiagnosticsParams, ServerCapabilities,
    ShowMessageParams, TextDocumentContentChangeEvent, TextDocumentIdentifier, TextDocumentItem,
    TextDocumentPositionParams, Uri, VersionedTextDocumentIdentifier, WorkspaceFolder,
    notification::{
        DidChangeTextDocument, DidCloseTextDocument, DidOpenTextDocument, DidSaveTextDocument,
        Exit, Initialized, Notification as NotificationMethod, Progress, PublishDiagnostics,
        ShowMessage,
    },
    request::{
        GotoDefinition, Initialize, Request as RequestMethod, Shutdown, WorkDoneProgressCreate,
    },
};
use serde_json::{Value, from_value};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    env, fs, io,
    path::{Path, PathBuf},
    process::{self, ExitCode},
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const TIMEOUT: Duration = Duration::from_secs(15);
const HOOK_TIMEOUT: Duration = Duration::from_secs(30);

type Reply = Result<Value, ResponseError>;

pub(super) struct TestLspClient {
    pub(super) capabilities: ServerCapabilities,
    connection: Connection,
    worker: JoinHandle<()>,
    done: Receiver<io::Result<ExitCode>>,
    next_id: i32,
    pending: HashSet<RequestId>,
    replies: HashMap<RequestId, Reply>,
    diagnostics: Vec<PublishDiagnosticsParams>,
    pub(super) messages: Vec<ShowMessageParams>,
    progress: Vec<ProgressParams>,
    diagnostic_cursor: HashMap<(Uri, i32), usize>,
    registrations: Vec<Value>,
}

impl TestLspClient {
    pub(super) fn start(cwd: &Path, roots: &[&Path], hooks: Hooks) -> Self {
        Self::start_with_capabilities(cwd, roots, hooks, ClientCapabilities::default())
    }

    pub(super) fn start_with_capabilities(
        cwd: &Path,
        roots: &[&Path],
        hooks: Hooks,
        capabilities: ClientCapabilities,
    ) -> Self {
        let (connection, server) = Connection::memory();
        let (finished, done) = bounded(1);
        let cwd = cwd.to_owned();
        let worker = thread::spawn(move || {
            let trace = TraceSink::open(TraceTarget::Off).unwrap();
            let result = MainLoop::new(cwd, ServerConfig::new(0, 1), &trace)
                .map(|main| main.with_hooks(hooks))
                .and_then(|main| main.run(server));
            let _ = finished.send(result);
        });
        let mut client = Self {
            capabilities: ServerCapabilities::default(),
            connection,
            worker,
            done,
            next_id: 0,
            pending: HashSet::new(),
            replies: HashMap::new(),
            diagnostics: Vec::new(),
            messages: Vec::new(),
            progress: Vec::new(),
            diagnostic_cursor: HashMap::new(),
            registrations: Vec::new(),
        };
        let initialized = client
            .roundtrip::<Initialize>(InitializeParams {
                workspace_folders: Some(roots.iter().map(|root| folder(root)).collect()),
                capabilities,
                ..InitializeParams::default()
            })
            .unwrap();
        assert_eq!(
            initialized.capabilities.position_encoding,
            Some(PositionEncodingKind::UTF16)
        );
        client.capabilities = initialized.capabilities;
        client.notify::<Initialized>(InitializedParams {});
        client
    }

    pub(super) fn notify<N: NotificationMethod>(&self, params: N::Params) {
        self.send(Notification::new(N::METHOD.into(), params).into());
    }

    pub(super) fn request<R: RequestMethod>(&mut self, params: R::Params) -> RequestId {
        let id = self.allocate_id();
        self.request_with_id::<R>(id.clone(), params);
        id
    }

    pub(super) fn request_with_id<R: RequestMethod>(&mut self, id: RequestId, params: R::Params) {
        self.send_request(Request::new(id, R::METHOD.into(), params));
    }

    pub(super) fn roundtrip<R: RequestMethod>(
        &mut self,
        params: R::Params,
    ) -> Result<R::Result, ResponseError> {
        let id = self.request::<R>(params);
        self.response(&id)
            .map(|value| from_value(value).expect("typed LSP result"))
    }

    pub(super) fn pending(&self, id: &RequestId) -> bool {
        self.pending.contains(id)
    }

    pub(super) fn response(&mut self, id: &RequestId) -> Reply {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Some(reply) = self.replies.remove(id) {
                return reply;
            }
            assert!(self.pending.contains(id), "no outstanding LSP request {id}");
            self.receive(deadline, &format!("response to request {id}"));
        }
    }

    /// A reply on the main loop proves earlier client messages were admitted,
    /// without relying on a semantic worker or letting a discovery gate go.
    pub(super) fn fence(&mut self) {
        let id = self.allocate_id();
        self.send_request(Request::new(id.clone(), "test/fence".into(), ()));
        assert_eq!(
            self.response(&id).unwrap_err().code,
            ErrorCode::MethodNotFound as i32
        );
    }

    pub(super) fn open(&self, uri: &Uri, version: i32, text: &str) {
        self.notify::<DidOpenTextDocument>(DidOpenTextDocumentParams {
            text_document: TextDocumentItem::new(
                uri.clone(),
                "kagari".into(),
                version,
                text.into(),
            ),
        });
    }

    pub(super) fn change(&self, uri: &Uri, version: i32, text: &str) {
        self.notify::<DidChangeTextDocument>(DidChangeTextDocumentParams {
            text_document: VersionedTextDocumentIdentifier::new(uri.clone(), version),
            content_changes: vec![TextDocumentContentChangeEvent {
                range: None,
                range_length: None,
                text: text.into(),
            }],
        });
    }

    pub(super) fn close(&self, uri: &Uri) {
        self.notify::<DidCloseTextDocument>(DidCloseTextDocumentParams {
            text_document: TextDocumentIdentifier::new(uri.clone()),
        });
    }

    pub(super) fn save(&self, uri: &Uri) {
        self.notify::<DidSaveTextDocument>(DidSaveTextDocumentParams {
            text_document: TextDocumentIdentifier::new(uri.clone()),
            text: None,
        });
    }

    pub(super) fn publications(
        &self,
        uri: &Uri,
    ) -> impl Iterator<Item = &PublishDiagnosticsParams> {
        self.diagnostics.iter().filter(move |p| p.uri == *uri)
    }

    pub(super) fn wait_publication(
        &mut self,
        matches: impl Fn(&PublishDiagnosticsParams) -> bool,
    ) -> PublishDiagnosticsParams {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Some(publication) = self
                .diagnostics
                .iter()
                .find(|publication| matches(publication))
            {
                return publication.clone();
            }
            self.receive(deadline, "workspace diagnostic publication");
        }
    }

    pub(super) fn wait_registration(&mut self, pattern: &str, count: usize) {
        let deadline = Instant::now() + TIMEOUT;
        while self
            .registrations
            .iter()
            .filter(|params| params.to_string().contains(pattern))
            .count()
            < count
        {
            self.receive(deadline, "dynamic watch registration");
        }
    }

    pub(super) fn wait_progress(
        &mut self,
        matches: impl Fn(&ProgressParams) -> bool,
    ) -> ProgressParams {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Some(progress) = self.progress.iter().find(|progress| matches(progress)) {
                return progress.clone();
            }
            self.receive(deadline, "workspace check progress");
        }
    }

    pub(super) fn definition(&mut self, uri: &Uri, position: Position) -> Option<Location> {
        let value = self
            .roundtrip::<GotoDefinition>(definition_at(uri, position))
            .unwrap();
        value.map(|result| match result {
            GotoDefinitionResponse::Scalar(location) => location,
            _ => panic!("expected one definition location, got {result:?}"),
        })
    }

    /// Wait for the next nonempty publication for this URI/version. Empty clears
    /// and publications for other documents remain available in the transcript.
    pub(super) fn wait_diagnostics(&mut self, uri: &Uri, version: i32) -> PublishDiagnosticsParams {
        let key = (uri.clone(), version);
        let mut start = self
            .diagnostic_cursor
            .get(&key)
            .copied()
            .unwrap_or_default();
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Some((offset, publication)) =
                self.diagnostics[start..].iter().enumerate().find(|(_, p)| {
                    &p.uri == uri && p.version == Some(version) && !p.diagnostics.is_empty()
                })
            {
                self.diagnostic_cursor.insert(key, start + offset + 1);
                return publication.clone();
            }
            start = self.diagnostics.len();
            self.receive(
                deadline,
                &format!(
                    "nonempty diagnostics for {} at version {version}",
                    uri.as_str()
                ),
            );
        }
    }

    pub(super) fn shutdown(mut self) -> Vec<PublishDiagnosticsParams> {
        self.roundtrip::<Shutdown>(()).unwrap();
        self.notify::<Exit>(());
        let status = self
            .done
            .recv_timeout(TIMEOUT)
            .expect("server did not exit")
            .unwrap();
        assert_eq!(status, ExitCode::SUCCESS);
        for message in self.connection.receiver.clone().try_iter() {
            self.record(message);
        }
        self.worker.join().unwrap();
        assert!(
            self.pending.is_empty() && self.replies.is_empty(),
            "uncollected replies: {:?}, pending: {:?}",
            self.replies,
            self.pending
        );
        self.diagnostics
    }

    fn allocate_id(&mut self) -> RequestId {
        self.next_id += 1;
        self.next_id.into()
    }

    fn send_request(&mut self, request: Request) {
        let id = &request.id;
        assert!(
            !self.replies.contains_key(id) && self.pending.insert(id.clone()),
            "request ID {id} already in use"
        );
        self.send(request.into());
    }

    fn send(&self, message: Message) {
        self.connection
            .sender
            .send(message)
            .expect("LSP server disconnected");
    }

    fn receive(&mut self, deadline: Instant, waiting_for: &str) {
        let message = self
            .connection
            .receiver
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap_or_else(|error| {
                panic!(
                    "waiting for {waiting_for}: {error}; diagnostics so far: {:?}",
                    self.diagnostics
                )
            });
        self.record(message);
    }

    fn record(&mut self, message: Message) {
        match message {
            Message::Response(response) => {
                assert!(
                    self.pending.remove(&response.id),
                    "duplicate or unsolicited response: {response:?}"
                );
                self.replies.insert(response.id, response.response_result);
            }
            Message::Notification(notification)
                if notification.method == PublishDiagnostics::METHOD =>
            {
                self.diagnostics
                    .push(from_value(notification.params).expect("publishDiagnostics payload"));
            }
            Message::Notification(notification) if notification.method == Progress::METHOD => {
                self.progress
                    .push(from_value(notification.params).expect("progress payload"));
            }
            Message::Notification(notification) if notification.method == ShowMessage::METHOD => {
                self.messages
                    .push(from_value(notification.params).expect("showMessage payload"));
            }
            Message::Notification(_) => {}
            Message::Request(request) if request.method == WorkDoneProgressCreate::METHOD => {
                self.send(Response::new_ok(request.id, ()).into());
            }
            Message::Request(request) if request.method == "client/registerCapability" => {
                self.registrations.push(request.params);
                self.send(Response::new_ok(request.id, ()).into());
            }
            Message::Request(request) if request.method == "client/unregisterCapability" => {
                self.send(Response::new_ok(request.id, ()).into());
            }
            Message::Request(request) => panic!("unexpected server request: {request:?}"),
        }
    }
}

pub(super) fn definition_at(uri: &Uri, position: Position) -> GotoDefinitionParams {
    GotoDefinitionParams {
        text_document_position_params: TextDocumentPositionParams::new(
            TextDocumentIdentifier::new(uri.clone()),
            position,
        ),
        work_done_progress_params: Default::default(),
        partial_result_params: Default::default(),
    }
}

pub(super) fn file_uri(path: &Path) -> Uri {
    source_uri(path.to_str().unwrap()).expect("local file URI")
}

pub(super) fn folder(path: &Path) -> WorkspaceFolder {
    WorkspaceFolder {
        uri: file_uri(path),
        name: path.file_name().unwrap().to_str().unwrap().into(),
    }
}

pub(super) struct MarkedSource {
    pub(super) text: String,
    positions: BTreeMap<u32, Position>,
}

impl MarkedSource {
    pub(super) fn new(marked: &str) -> Self {
        let mut tail = marked;
        let mut text = String::new();
        let mut offsets = BTreeMap::new();
        while let Some((prefix, after_dollar)) = tail.split_once('$') {
            text.push_str(prefix);
            let digits = after_dollar.bytes().take_while(u8::is_ascii_digit).count();
            if digits == 0 {
                text.push('$');
            } else {
                let id = after_dollar[..digits]
                    .parse()
                    .expect("numeric caret marker");
                assert!(
                    offsets.insert(id, text.len()).is_none(),
                    "duplicate caret ${id}"
                );
            }
            tail = &after_dollar[digits..];
        }
        text.push_str(tail);
        let index = LineIndex::new(&text);
        let positions = offsets
            .into_iter()
            .map(|(id, offset)| {
                let position = index
                    .position(&text, offset, PositionEncoding::Utf16)
                    .expect("valid UTF-16 caret");
                (
                    id,
                    Position::new(
                        position.line.try_into().unwrap(),
                        position.character.try_into().unwrap(),
                    ),
                )
            })
            .collect();
        Self { text, positions }
    }

    pub(super) fn caret(&self, id: u32) -> Position {
        self.positions[&id]
    }
}

pub(super) struct Gate {
    label: &'static str,
    entered: Receiver<()>,
    resume: Sender<()>,
}

impl Gate {
    pub(super) fn new(label: &'static str) -> (Self, impl Fn() + Send + Sync + 'static) {
        let (arrive, entered) = bounded(1);
        let (resume, proceed) = bounded(0);
        let fired = AtomicBool::new(false);
        let hook = move || {
            if fired.swap(true, Ordering::Relaxed) || arrive.try_send(()).is_err() {
                return;
            }
            match proceed.recv_timeout(HOOK_TIMEOUT) {
                Ok(()) | Err(RecvTimeoutError::Disconnected) => {}
                Err(RecvTimeoutError::Timeout) => panic!("test never released {label}"),
            }
        };
        (
            Self {
                label,
                entered,
                resume,
            },
            hook,
        )
    }

    pub(super) fn wait(&self) {
        self.entered
            .recv_timeout(TIMEOUT)
            .unwrap_or_else(|error| panic!("did not reach {}: {error}", self.label));
    }

    pub(super) fn release(self) {
        self.resume
            .send_timeout((), TIMEOUT)
            .unwrap_or_else(|error| panic!("cannot release {}: {error}", self.label));
    }
}

pub(super) struct Scratch(pub(super) PathBuf);

impl Scratch {
    pub(super) fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let temp = env::temp_dir();
        #[cfg(unix)]
        let temp = temp.canonicalize().expect("physical temp directory");
        loop {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = temp.join(format!("kagari-lsp-{}-{id}", process::id()));
            match fs::create_dir(&path) {
                Ok(()) => return Self(local_file_path(&file_uri(&path)).unwrap()),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("could not create {}: {error}", path.display()),
            }
        }
    }

    pub(super) fn package(&self, name: &str, text: &str) -> PathBuf {
        let root = self.0.join(name);
        fs::create_dir(&root).unwrap();
        fs::write(
            root.join("Kagari.toml"),
            format!("[package]\nname = '{name}'\nversion = '1.0.0'\nroot = 'root.kgr'\n"),
        )
        .unwrap();
        fs::write(root.join("root.kgr"), text).unwrap();
        root
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
