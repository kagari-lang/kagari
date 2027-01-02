use std::{
    ffi::OsStr,
    fmt::Write as _,
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{self, Child, ChildStdin, Command, ExitStatus, Stdio},
    sync::mpsc::{self, Receiver},
    thread,
    time::{Duration, Instant},
};

use kagari_base::identity::ModuleIdentity;
use kagari_source::{declaration_tree::profile, source_database::normalize_source_name};
use lsp_server::{ErrorCode, Message, Notification, Request, Response};
use rstest::rstest;
use serde_json::{Value, from_str, json};

const TIMEOUT: Duration = Duration::from_secs(10);
const MAX_FRAME_BYTES: usize = 64 * 1024;
const MAX_HEADER_BYTES: usize = 8 * 1024;
const MAX_STDERR_BYTES: usize = 64 * 1024;

struct Server {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: Receiver<io::Result<Option<Value>>>,
    stderr: Receiver<io::Result<Vec<u8>>>,
    first_stderr_line: Receiver<io::Result<Vec<u8>>>,
}

impl Server {
    fn spawn() -> Self {
        Self::launch([] as [&str; 0])
    }

    fn launch(args: impl IntoIterator<Item = impl AsRef<OsStr>>) -> Self {
        let (stdout_tx, stdout) = mpsc::channel();
        let (stderr_tx, stderr) = mpsc::channel();
        let (first_stderr_tx, first_stderr_line) = mpsc::channel();
        let mut server = Self {
            child: Command::new(env!("CARGO_BIN_EXE_kagari-analyzer"))
                .args(args)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("spawn kagari-analyzer"),
            stdin: None,
            stdout,
            stderr,
            first_stderr_line,
        };
        server.stdin = server.child.stdin.take();
        let stdout = server.child.stdout.take().expect("child stdout");
        let stderr = server.child.stderr.take().expect("child stderr");
        thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                let frame = read_frame(&mut reader);
                let finished = !matches!(&frame, Ok(Some(_)));
                if stdout_tx.send(frame).is_err() || finished {
                    break;
                }
            }
        });
        thread::spawn(move || {
            let mut reader = BufReader::new(stderr);
            let mut first = Vec::new();
            let result = reader
                .by_ref()
                .take(MAX_STDERR_BYTES as u64)
                .read_until(b'\n', &mut first);
            let _ = first_stderr_tx.send(result.map(|_| first.clone()));
            let _ = stderr_tx.send(drain_stderr(reader, first));
        });
        server
    }

    fn send(&mut self, message: Message) {
        let mut bytes = Vec::new();
        message.write(&mut bytes).expect("encode LSP message");
        // Keep writes below pipe capacity; responses/barriers bound queued input.
        assert!(bytes.len() < 4096, "test input must remain small");
        self.write_raw(&bytes);
    }

    fn write_raw(&mut self, bytes: &[u8]) {
        let stdin = self.stdin.as_mut().expect("stdin is still open");
        stdin.write_all(bytes).expect("write child stdin");
        stdin.flush().expect("flush child stdin");
    }

    fn request(&mut self, id: i32, method: &str, params: Value) {
        self.send(Message::Request(Request::new(
            id.into(),
            method.to_owned(),
            params,
        )));
    }

    fn notify(&mut self, method: &str, params: Value) {
        self.send(Message::Notification(Notification::new(
            method.to_owned(),
            params,
        )));
    }

    fn output(&self) -> Option<Value> {
        self.stdout
            .recv_timeout(TIMEOUT)
            .expect("timed out or reader stopped while awaiting stdout")
            .expect("stdout must contain only complete Content-Length-framed JSON")
    }

    fn result(&self, id: i32) -> Value {
        let response = self.output().expect("response before stdout EOF");
        assert_result(response, id)
    }

    fn error(&self, id: i32, code: i32) {
        self.assert_error(
            self.output().expect("error response before stdout EOF"),
            id,
            code,
        );
    }

    fn assert_error(&self, response: Value, id: i32, code: i32) {
        let message = response["error"]["message"]
            .as_str()
            .filter(|message| !message.is_empty())
            .expect("error response has a nonempty message");
        assert_eq!(
            response,
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {"code": code, "message": message}
            })
        );
    }

    fn initialize(&mut self, id: i32) {
        self.request(id, "initialize", initialize_params());
        let result = self.result(id);
        assert_eq!(
            result["capabilities"],
            json!({
                "positionEncoding": "utf-16",
                "textDocumentSync": {"openClose": true, "change": 2, "save": true},
                "definitionProvider": true,
                "implementationProvider": true,
                "referencesProvider": true,
                "renameProvider": {"prepareProvider": true},
                "workspaceSymbolProvider": true,
                "codeActionProvider": {"codeActionKinds": ["quickfix", "refactor.rewrite", "refactor.extract", "refactor.inline", "source.organizeImports"], "resolveProvider": true},
                "typeDefinitionProvider": true,
                "callHierarchyProvider": true,
                "typeHierarchyProvider": true,
                "inlayHintProvider": true,
                "codeLensProvider": {"resolveProvider": true},
                "documentHighlightProvider": true,
                "hoverProvider": true,
                "completionProvider": {
                    "completionItem": {"labelDetailsSupport": true},
                    "resolveProvider": true, "triggerCharacters": [".", ":"]
                },
                "signatureHelpProvider": {"triggerCharacters": ["(", ",", "<"]},
                "documentSymbolProvider": true,
                "foldingRangeProvider": true,
                "selectionRangeProvider": true,
                "documentFormattingProvider": true,
                "documentRangeFormattingProvider": true,
                "documentOnTypeFormattingProvider": {
                    "firstTriggerCharacter": ";", "moreTriggerCharacter": ["}"]
                },
                "experimental": {"kagari": {"joinLines": true, "moveItem": true}},
                "workspace": {
                    "workspaceFolders": {"supported": true, "changeNotifications": true},
                    "fileOperations": {"willRename": {"filters": [{"scheme": "file", "pattern": {"glob": "**/*.kgr"}}]}}
                }
            }),
            "advertise exactly the implemented protocol features"
        );
        self.notify("initialized", json!({}));
    }

    fn shutdown(&mut self, id: i32) {
        self.request(id, "shutdown", Value::Null);
        assert_eq!(self.result(id), Value::Null);
    }

    fn finish(&mut self, expected_code: Option<i32>) -> String {
        let status = self.wait();
        let stderr = self
            .stderr
            .recv_timeout(TIMEOUT)
            .expect("timed out or reader stopped while draining stderr")
            .expect("read child stderr");
        let stderr = String::from_utf8_lossy(&stderr).into_owned();
        assert_eq!(
            self.output(),
            None,
            "unexpected trailing protocol output; stderr: {stderr}"
        );
        match expected_code {
            Some(code) => assert_eq!(
                status.code(),
                Some(code),
                "unexpected exit status; stderr: {stderr}"
            ),
            None => assert!(
                !status.success(),
                "unexpected successful exit; stderr: {stderr}"
            ),
        }
        stderr
    }

    fn wait(&mut self) -> ExitStatus {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Some(status) = self.child.try_wait().expect("poll child status") {
                return status;
            }
            assert!(Instant::now() < deadline, "analyzer did not exit in time");
            thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        // Also runs during assertion failures and timeouts; never leave a child behind.
        drop(self.stdin.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn assert_result(response: Value, id: i32) -> Value {
    let result = response
        .get("result")
        .expect("successful response has a result")
        .clone();
    assert_eq!(
        response,
        json!({"jsonrpc": "2.0", "id": id, "result": result}),
        "expected exactly this response, not a notification or another request's reply"
    );
    result
}

fn initialize_params() -> Value {
    json!({
        "processId": null,
        "rootUri": null,
        "workspaceFolders": [],
        "capabilities": {
            "general": {"positionEncodings": ["utf-8", "utf-16", "utf-32"]}
        }
    })
}

fn invalid_output(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

// Parse framing strictly so logs, partial headers/bodies and trailing bytes cannot
// disappear behind a permissive line reader or a JSON-only response assertion.
fn read_frame(reader: &mut impl BufRead) -> io::Result<Option<Value>> {
    let mut header_bytes = 0;
    let mut content_length = None;
    loop {
        let mut line = String::new();
        let count = (&mut *reader)
            .take(MAX_HEADER_BYTES as u64 + 1)
            .read_line(&mut line)?;
        if count == 0 {
            return if header_bytes == 0 {
                Ok(None)
            } else {
                Err(invalid_output("stdout ended inside an LSP header"))
            };
        }
        header_bytes += count;
        if header_bytes > MAX_HEADER_BYTES || !line.ends_with("\r\n") {
            return Err(invalid_output("invalid or oversized LSP header"));
        }
        if line == "\r\n" {
            break;
        }
        let (name, value) = line[..line.len() - 2]
            .split_once(':')
            .ok_or_else(|| invalid_output("non-header text on stdout"))?;
        if name.eq_ignore_ascii_case("Content-Length") {
            let value = value.trim();
            if content_length.is_some() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(invalid_output("invalid or duplicate Content-Length"));
            }
            content_length = Some(
                value
                    .parse::<usize>()
                    .map_err(|_| invalid_output("invalid Content-Length"))?,
            );
        } else if !name.eq_ignore_ascii_case("Content-Type") {
            return Err(invalid_output("unexpected header or log on stdout"));
        }
    }
    let length = content_length.ok_or_else(|| invalid_output("missing Content-Length"))?;
    if length > MAX_FRAME_BYTES {
        return Err(invalid_output("oversized LSP body"));
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    serde_json::from_slice(&body)
        .map(Some)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

fn drain_stderr(mut reader: impl Read, mut retained: Vec<u8>) -> io::Result<Vec<u8>> {
    let mut buffer = [0; 4096];
    loop {
        let count = reader.read(&mut buffer)?;
        if count == 0 {
            return Ok(retained);
        }
        // Keep draining even if a failing server logs excessively.
        let keep = count.min(MAX_STDERR_BYTES - retained.len());
        retained.extend_from_slice(&buffer[..keep]);
    }
}

#[test]
fn stdio_refreshes_presentation_only_for_changed_settings() {
    let mut server = Server::spawn();
    let mut params = initialize_params();
    params["capabilities"]["workspace"] = json!({
        "inlayHint": {"refreshSupport": true},
        "codeLens": {"refreshSupport": true}
    });
    server.request(1, "initialize", params);
    let _ = server.result(1);
    server.notify("initialized", json!({}));

    let settings = json!({"settings": {"kagari": {
        "codeLens": {"references": true}, "inlayHints": {"bindingTypes": false}
    }}});
    server.notify("workspace/didChangeConfiguration", settings.clone());
    for method in ["workspace/inlayHint/refresh", "workspace/codeLens/refresh"] {
        let request = server.output().expect("refresh request");
        assert_eq!(request["method"], method);
        let id = request["id"].as_str().expect("refresh request ID");
        server.send(Response::new_ok(id.to_owned().into(), ()).into());
    }
    server.notify("workspace/didChangeConfiguration", settings);
    server.shutdown(2);
    server.notify("exit", Value::Null);
    server.finish(Some(0));
}

#[test]
fn stdio_initializes_synchronizes_and_exits_with_stdin_open() {
    let mut server = Server::spawn();
    server.initialize(1);
    let uri = "untitled:Unicode-stdio.kgr";
    server.notify(
        "textDocument/didOpen",
        json!({"textDocument": {
            "uri": uri,
            "languageId": "kagari",
            "version": 1,
            "text": "val greeting = \"你好😀\"; val scalar: char = '🙂'; val escaped = '\\u{1F642_}';\r\n"
        }}),
    );
    server.notify(
        "textDocument/didChange",
        json!({
            "textDocument": {"uri": uri, "version": 2},
            "contentChanges": [{"text": "fn broken( 😀\r\n"}]
        }),
    );
    server.notify(
        "textDocument/didChange",
        json!({
            "textDocument": {"uri": uri, "version": 3},
            "contentChanges": [{"text": ""}]
        }),
    );
    server.notify(
        "textDocument/didClose",
        json!({"textDocument": {"uri": uri}}),
    );
    server.notify("kagari/unsupportedNotification", json!({}));

    server.request(2, "kagari/unsupportedRequest", json!({}));
    let response = response_after_diagnostics(|| server.output(), uri, 3);
    server.assert_error(response, 2, -32601);
    server.shutdown(3);
    server.notify("exit", Value::Null);
    assert!(server.stdin.is_some());
    // In particular, do not close stdin here: exit must not wait for transport EOF.
    server.finish(Some(0));
}

#[test]
fn stdio_rejects_invalid_requests_without_corrupting_lifecycle() {
    let mut server = Server::spawn();
    server.request(1, "shutdown", Value::Null);
    server.error(1, -32002);
    server.request(2, "initialize", json!({"capabilities": 42}));
    server.error(2, -32602);
    server.initialize(3);
    server.request(4, "initialize", initialize_params());
    server.error(4, -32600);
    server.request(5, "shutdown", json!({}));
    server.error(5, -32602);
    server.request(6, "textDocument/hover", Value::Null);
    server.error(6, -32602);
    server.shutdown(7);
    server.request(8, "shutdown", Value::Null);
    server.error(8, -32600);
    server.request(9, "kagari/unsupportedRequest", json!({}));
    server.error(9, -32600);
    server.notify("exit", Value::Null);
    server.finish(Some(0));
}

#[test]
fn stdio_exit_without_shutdown_is_failure() {
    let mut server = Server::spawn();
    server.initialize(1);
    server.notify("exit", Value::Null);
    // The non-graceful exit also has to terminate with the input pipe still open.
    server.finish(Some(1));
}

#[test]
fn stdio_unexpected_eof_and_malformed_framing_are_failures() {
    let mut server = Server::spawn();
    server.initialize(1);
    drop(server.stdin.take());
    server.finish(None);

    let mut server = Server::spawn();
    server.write_raw(b"Content-Length: not-a-number\r\n\r\n");
    server.finish(None);
}

fn tcp_client(stream: TcpStream) -> BufReader<TcpStream> {
    stream
        .set_read_timeout(Some(TIMEOUT))
        .expect("set socket read timeout");
    stream
        .set_write_timeout(Some(TIMEOUT))
        .expect("set socket write timeout");
    BufReader::new(stream)
}

fn connect_to_server(server: &Server) -> BufReader<TcpStream> {
    let line = server
        .first_stderr_line
        .recv_timeout(TIMEOUT)
        .expect("server must announce its port before accepting")
        .expect("read listen announcement");
    let line = String::from_utf8(line).expect("UTF-8 listen announcement");
    assert!(
        line.ends_with('\n'),
        "unterminated listen announcement: {line:?}"
    );
    let addr: SocketAddr = line
        .trim_end()
        .strip_prefix("kagari-analyzer: listening on ")
        .expect("listen announcement on stderr")
        .parse()
        .expect("bound socket address");
    assert!(addr.ip().is_loopback());
    assert_ne!(addr.port(), 0, "announce the actual OS-assigned port");
    tcp_client(TcpStream::connect_timeout(&addr, TIMEOUT).expect("connect to analyzer"))
}

fn accept_server(listener: TcpListener) -> BufReader<TcpStream> {
    listener
        .set_nonblocking(true)
        .expect("make test listener pollable");
    let deadline = Instant::now() + TIMEOUT;
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                stream
                    .set_nonblocking(false)
                    .expect("use blocking socket with I/O timeouts");
                return tcp_client(stream);
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                assert!(
                    Instant::now() < deadline,
                    "analyzer did not connect in time"
                );
                thread::sleep(Duration::from_millis(10));
            }
            Err(error) => panic!("accept analyzer connection: {error}"),
        }
    }
}

fn send_tcp(client: &mut BufReader<TcpStream>, message: impl Into<Message>) {
    message
        .into()
        .write(client.get_mut())
        .expect("write TCP LSP frame");
}

fn tcp_result(client: &mut BufReader<TcpStream>, id: i32) -> Value {
    let response = read_frame(client)
        .expect("valid TCP LSP frame")
        .expect("response before TCP EOF");
    assert_result(response, id)
}

fn initialize_tcp(client: &mut BufReader<TcpStream>) {
    send_tcp(
        client,
        Request::new(1.into(), "initialize".into(), initialize_params()),
    );
    assert_eq!(
        tcp_result(client, 1)["serverInfo"]["name"],
        "kagari-analyzer"
    );
    send_tcp(client, Notification::new("initialized".into(), json!({})));
}

fn response_after_diagnostics(
    mut output: impl FnMut() -> Option<Value>,
    uri: &str,
    max_version: i64,
) -> Value {
    loop {
        let value = output().expect("response before EOF");
        if value.get("method").is_none() {
            return value;
        }
        assert_eq!(value["method"], "textDocument/publishDiagnostics");
        assert_eq!(value["params"]["uri"], uri);
        assert!(value["params"]["diagnostics"].is_array());
        let version = &value["params"]["version"];
        assert!(
            version.is_null()
                || version
                    .as_i64()
                    .is_some_and(|v| (1..=max_version).contains(&v))
        );
    }
}

fn assert_trace_line(
    line: &str,
    method: &str,
    status: &str,
    generation: Option<u64>,
    semantic: bool,
) {
    let mut record: Value = from_str(line).expect("one JSON object per trace line");
    let elapsed = record
        .as_object_mut()
        .expect("trace object")
        .remove("elapsed_ms")
        .and_then(|elapsed| elapsed.as_f64())
        .expect("numeric request duration");
    assert!(elapsed.is_finite() && elapsed >= 0.0);
    let at = record
        .as_object_mut()
        .unwrap()
        .remove("at_ms")
        .and_then(|at| at.as_f64())
        .expect("numeric trace timestamp");
    assert!(at.is_finite() && at >= elapsed);
    let cache = record
        .as_object_mut()
        .unwrap()
        .remove("cache")
        .expect("trace cache field");
    if semantic {
        assert!(matches!(cache.as_str(), Some("hit" | "miss")));
        assert_eq!(
            record.as_object_mut().unwrap().remove("signature_reuse"),
            Some(json!({"type_surfaces": false, "callable_contracts": 0}))
        );
    } else {
        assert_eq!(cache, Value::Null);
    }
    assert_eq!(
        record,
        json!({"method": method, "generation": generation, "status": status})
    );
}

#[test]
fn tcp_listen_announces_port_and_serves_hover_before_orderly_exit() {
    let mut server = Server::launch([
        "--listen",
        "127.0.0.1:0",
        "--trace",
        "stderr",
        "--max-check-threads",
        "1",
    ]);
    let mut client = connect_to_server(&server);
    initialize_tcp(&mut client);
    let uri = "untitled:tcp-counter.kgr";
    send_tcp(
        &mut client,
        Notification::new(
            "textDocument/didOpen".into(),
            json!({
                "textDocument": {"uri": uri, "version": 1, "languageId": "kagari", "text": include_str!("fixtures/lsp/protocol-core-counter.kgr")}
            }),
        ),
    );
    send_tcp(
        &mut client,
        Request::new(
            2.into(),
            "textDocument/hover".into(),
            json!({
                "textDocument": {"uri": uri}, "position": {"line": 6, "character": 14}
            }),
        ),
    );
    let reply = response_after_diagnostics(|| read_frame(&mut client).unwrap(), uri, 1);
    let hover = assert_result(reply, 2);
    assert!(
        hover["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("The current count.")
    );
    // Keep the socket open until after exit and verify the shutdown reply was flushed.
    send_tcp(
        &mut client,
        Request::new(3.into(), "shutdown".into(), Value::Null),
    );
    send_tcp(&mut client, Notification::new("exit".into(), Value::Null));
    let stderr = server.finish(Some(0));
    let reply = response_after_diagnostics(|| read_frame(&mut client).unwrap(), uri, 1);
    assert_eq!(assert_result(reply, 3), Value::Null);
    assert_eq!(read_frame(&mut client).expect("TCP EOF after reply"), None);
    let traces: Vec<_> = stderr
        .lines()
        .skip(1)
        .filter(|line| {
            let record: Value = from_str(line).expect("one JSON object per trace line");
            match record["method"].as_str() {
                Some("semanticPreparation") => {
                    assert_eq!(record["status"], "ok");
                    assert_eq!(record["generation"], 2);
                    assert_eq!(record["context_version"], 1);
                    assert!(record["source_revision"].is_u64());
                    assert!(record["queued_ms"].as_f64().unwrap() >= 0.0);
                    assert_eq!(record["source_cache"]["hits"], 0);
                    assert!(record["source_cache"]["misses"].as_u64().unwrap() > 0);
                    false
                }
                Some("projectionAssembly") => {
                    assert_trace_line(line, "projectionAssembly", "ok", Some(2), false);
                    false
                }
                Some("lexicalIndex") => {
                    assert!(matches!(
                        record["status"].as_str(),
                        Some("ok" | "superseded")
                    ));
                    false
                }
                Some("openDiagnostics") => {
                    assert_eq!(record["status"], "ready");
                    assert_eq!(record["document_version"], 1);
                    assert_eq!(record["context_version"], 1);
                    assert!(record["source_revision"].is_u64());
                    assert!(record["diagnostic_count"].is_u64());
                    false
                }
                _ => true,
            }
        })
        .collect();
    assert_eq!(traces.len(), 3, "unexpected stderr: {stderr}");
    assert_trace_line(traces[0], "initialize", "ok", None, false);
    assert_trace_line(traces[1], "textDocument/hover", "ok", Some(2), true);
    assert_trace_line(traces[2], "shutdown", "ok", Some(2), false);
}

#[test]
fn tcp_connect_drains_responses_on_input_eof_but_requires_exit() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind editor socket");
    let addr = listener.local_addr().expect("editor address").to_string();
    let mut server = Server::launch(["--connect", &addr]);
    let mut client = accept_server(listener);
    initialize_tcp(&mut client);
    send_tcp(
        &mut client,
        Request::new(2.into(), "shutdown".into(), Value::Null),
    );
    client
        .get_ref()
        .shutdown(Shutdown::Write)
        .expect("half-close editor input");
    assert!(
        server
            .finish(Some(1))
            .contains("input closed without an exit notification")
    );
    assert_eq!(tcp_result(&mut client, 2), Value::Null);
    assert_eq!(read_frame(&mut client).expect("TCP EOF after reply"), None);
}

#[test]
fn tcp_socket_alias_exits_without_waiting_for_peer_eof() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind editor socket");
    let port = listener
        .local_addr()
        .expect("editor address")
        .port()
        .to_string();
    let mut server = Server::launch(["--socket", &port]);
    let mut client = accept_server(listener);
    send_tcp(&mut client, Notification::new("exit".into(), Value::Null));
    assert!(
        server
            .finish(Some(1))
            .contains("exit requires a completed shutdown")
    );
    assert_eq!(read_frame(&mut client).expect("TCP EOF after exit"), None);
}

#[test]
fn tcp_read_preserves_a_partial_frame_and_reports_errors_without_peer_eof() {
    let mut server = Server::launch(["--listen", "127.0.0.1:0"]);
    let mut client = connect_to_server(&server);
    initialize_tcp(&mut client);
    client
        .get_mut()
        .write_all(b"Content-Length: 4\r\n\r\nn")
        .expect("write partial TCP frame");
    // Cross a socket read poll interval before completing the invalid payload.
    thread::sleep(Duration::from_millis(500));
    client
        .get_mut()
        .write_all(b"ope")
        .expect("complete TCP frame");
    let stderr = server.finish(Some(1));
    assert!(
        stderr.contains("LSP TCP read failed: malformed LSP payload"),
        "unexpected stderr: {stderr}"
    );
}

#[test]
fn stdio_trace_file_records_request_errors_without_polluting_stdout() {
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("kagari-analyzer-trace-{}.jsonl", process::id()));
    let mut server = Server::launch([
        OsStr::new("--stdio"),
        OsStr::new("--trace"),
        path.as_os_str(),
    ]);
    let method = "invalid\nmethod";
    server.request(1, method, Value::Null);
    server.error(1, -32002);
    server.notify("exit", Value::Null);
    assert!(!server.finish(Some(1)).contains("elapsed_ms"));
    let log = fs::read_to_string(&path).expect("read trace file");
    fs::remove_file(path).expect("remove trace file");
    let mut lines = log.lines();
    assert_trace_line(
        lines.next().expect("request error trace"),
        method,
        "error",
        None,
        false,
    );
    assert_eq!(lines.next(), None);
}

#[rstest]
#[case::non_loopback_listen(&["--listen", "0.0.0.0:0"], "requires a loopback address")]
#[case::non_loopback_connect(&["--connect", "[::]:12345"], "requires a loopback address")]
#[case::host_name(&["--connect", "localhost:12345"], "expects a numeric IP address and port")]
#[case::multiple_transports(&["--listen", "127.0.0.1:0", "--socket", "12345"], "transport mode may only be specified once")]
#[case::connect_to_zero(&["--socket", "0"], "requires a nonzero port")]
#[case::out_of_range_port(&["--socket", "65536"], "expects a port number")]
#[case::missing_value(&["--trace", "--stdio"], "--trace requires a value")]
#[case::negative_delay(&["--debounce-ms", "-1"], "--debounce-ms expects a nonnegative integer")]
#[case::zero_threads(&["--max-check-threads", "0"], "--max-check-threads expects a positive integer")]
#[case::duplicate_knob(&["--debounce-ms", "0", "--debounce-ms", "1"], "--debounce-ms may only be specified once")]
#[case::unknown_flag(&["--not-a-flag"], "unrecognized argument")]
fn launch_rejects_invalid_options_before_opening_transport(
    #[case] args: &[&str],
    #[case] diagnostic: &str,
) {
    let mut server = Server::launch(args);
    let stderr = server.finish(Some(1));
    assert!(stderr.contains(diagnostic), "unexpected stderr: {stderr}");
    assert!(
        !stderr.contains("listening on"),
        "unexpected listen announcement: {stderr}"
    );
}

#[test]
fn stdio_refreshes_rootless_sdk_declarations_without_reopening_the_overlay() {
    let scratch = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    let root = scratch.path().canonicalize().unwrap();
    #[cfg(not(unix))]
    let root = scratch.path();
    let declarations = root.join(".kagari-host/declarations");
    let publish = |text: &str| {
        let app = ModuleIdentity::new("app", Vec::<String>::new()).unwrap();
        profile::publish(&declarations, vec![(app, text.to_owned())], &[], None).unwrap();
    };
    let app = include_str!("fixtures/lsp/standalone-app.kgr");
    publish(app);
    let provider = declarations.join("app.kgr");
    let normalized = normalize_source_name(provider.to_str().unwrap()).unwrap();
    let target = check_file_uri(Path::new(&normalized));
    let plugins = root.join("plugins");
    fs::create_dir(&plugins).unwrap();
    let plugin = plugins.join("plugin.kgr");
    fs::write(&plugin, "").unwrap();
    let uri = check_file_uri(&plugin);

    let mut server = Server::spawn();
    server.initialize(1);
    server.notify(
        "textDocument/didOpen",
        json!({"textDocument": {
            "uri": uri, "languageId": "kagari", "version": 1,
            "text": include_str!("fixtures/lsp/standalone-plugin.kgr")
        }}),
    );
    let diagnostics = |message: Value| {
        assert_eq!(message["method"], "textDocument/publishDiagnostics");
        assert_eq!(message["params"]["uri"], uri);
        assert_eq!(message["params"]["version"], 1);
        message["params"]["diagnostics"].clone()
    };
    assert_eq!(diagnostics(server.output().unwrap()), json!([]));
    let check_call = |server: &mut Server, id: i32, label: &str, line: u32| {
        let at = |character: u32| json!({"textDocument": {"uri": uri}, "position": {"line": 3, "character": character}});
        server.request(id, "textDocument/hover", at(5));
        let hover = server.result(id);
        assert!(
            hover["contents"]["value"].as_str().unwrap().contains(label),
            "{hover}"
        );
        server.request(id + 1, "textDocument/definition", at(5));
        let definition = server.result(id + 1);
        assert_eq!(definition["uri"], target);
        assert_eq!(
            definition["range"]["start"],
            json!({"line": line, "character": 14})
        );
        server.request(id + 2, "textDocument/signatureHelp", at(9));
        let help = server.result(id + 2);
        assert_eq!(help["signatures"][0]["label"], label);
    };
    check_call(&mut server, 2, "fn read(index: i32) -> i32", 4);

    // Refresh replies and diagnostic changes travel independently.
    let refresh = |server: &mut Server, id| {
        server.request(id, "kagari/refreshDeclarations", Value::Null);
        let mut reply = None;
        let mut items = None;
        while reply.is_none() || items.is_none() {
            let message = server.output().expect("refresh response or diagnostics");
            match message.get("method").and_then(Value::as_str) {
                Some("window/showMessage") => {
                    assert_eq!(message["params"]["type"], 1);
                    assert!(
                        message["params"]["message"]
                            .as_str()
                            .unwrap()
                            .contains("do not match the SDK profile")
                    );
                }
                Some(_) => assert!(items.replace(diagnostics(message)).is_none()),
                None => assert!(reply.replace(message).is_none()),
            }
        }
        (reply.unwrap(), items.unwrap())
    };
    let changed = format!("// Updated SDK\n{}", app.replace("index:", "offset:"));
    fs::write(&provider, &changed).unwrap();
    let (error, items) = refresh(&mut server, 5);
    server.assert_error(error, 5, ErrorCode::RequestFailed as i32);
    assert_eq!(items[0]["source"], "kagari-host");
    assert!(
        items[0]["message"]
            .as_str()
            .unwrap()
            .contains("do not match the SDK profile")
    );

    publish(&changed);
    let (reply, items) = refresh(&mut server, 6);
    assert_eq!(assert_result(reply, 6), Value::Null);
    assert_eq!(items, json!([]));
    check_call(&mut server, 7, "fn read(offset: i32) -> i32", 5);
    assert_eq!(fs::read_to_string(plugin).unwrap(), "");
    server.shutdown(10);
    server.notify("exit", Value::Null);
    server.finish(Some(0));
}

#[test]
fn stdio_save_checks_closed_workspace_files() {
    let scratch = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    let root = scratch.path().canonicalize().unwrap();
    #[cfg(not(unix))]
    let root = scratch.path().to_owned();
    fs::write(
        root.join("Kagari.toml"),
        "[workspace]\nmembers = ['app', 'lib']\n",
    )
    .unwrap();
    let app = root.join("app");
    let provider = root.join("lib");
    for (directory, name, source) in [
        (&app, "app", include_str!("fixtures/lsp/check-app.kgr")),
        (&provider, "lib", include_str!("fixtures/lsp/check-lib.kgr")),
    ] {
        fs::create_dir(directory).unwrap();
        let mut manifest =
            format!("[package]\nname = '{name}'\nversion = '1.0.0'\nroot = 'root.kgr'\n");
        if name == "app" {
            manifest.push_str("[dependencies]\ndep = { package = 'lib', path = '../lib' }\n");
        }
        fs::write(directory.join("Kagari.toml"), manifest).unwrap();
        fs::write(directory.join("root.kgr"), source).unwrap();
    }
    let mut server = Server::spawn();
    start_check_workspace(&mut server, &root);
    let app_file = check_file_uri(&app.join("root.kgr"));
    server.notify(
        "textDocument/didSave",
        json!({"textDocument": {"uri": app_file}}),
    );

    let message = server.output().expect("closed-file check diagnostics");
    assert_eq!(message["method"], "textDocument/publishDiagnostics");
    let normalized = normalize_source_name(&app_file).unwrap();
    let expected_uri = check_file_uri(Path::new(&normalized));
    assert_eq!(message["params"]["uri"], expected_uri);
    assert!(message["params"]["version"].is_null());
    assert_eq!(message["params"]["diagnostics"][0]["code"], "E0229");
    assert_eq!(message["params"]["diagnostics"][0]["severity"], 1);
    server.shutdown(2);
    server.notify("exit", Value::Null);
    server.finish(Some(0));
}

#[cfg(any(unix, windows))]
#[test]
fn stdio_external_check_preemption_and_shutdown_terminate_descendants() {
    let scratch = tempfile::tempdir().unwrap();
    let mut server = Server::spawn();
    start_check_workspace(&mut server, scratch.path());
    #[cfg(unix)]
    let (program, args) = (
        "/bin/sh",
        vec![
            "-c",
            "sleep 60 & child=$!; printf '%s' \"$child\" > ready; wait \"$child\"",
        ],
    );
    #[cfg(windows)]
    let (program, args) = (
        "powershell.exe",
        vec![
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            r#"
        $child = Start-Process powershell.exe -ArgumentList '-NoProfile -NonInteractive -Command Start-Sleep -Seconds 60' -PassThru
        [IO.File]::WriteAllText((Join-Path (Get-Location) ready), $child.Id.ToString())
        Wait-Process -Id $child.Id
        "#,
        ],
    );
    server.notify(
        "workspace/didChangeConfiguration",
        json!({"settings": {"kagari": {
            "checkOnSave": {"mode": "external", "command": {"program": program, "args": args}}
        }}}),
    );
    let document = check_file_uri(&scratch.path().join("unused.kgr"));
    let ready = scratch.path().join("ready");
    server.notify(
        "textDocument/didSave",
        json!({"textDocument": {"uri": document}}),
    );
    let first = wait_for_child(&ready, None);
    assert!(child_running(first));

    server.notify(
        "textDocument/didSave",
        json!({"textDocument": {"uri": document}}),
    );
    let second = wait_for_child(&ready, Some(first));
    assert!(child_running(second));
    assert_child_stopped(first);

    server.shutdown(2);
    server.notify("exit", Value::Null);
    server.finish(Some(0));
    assert_child_stopped(second);
}

fn start_check_workspace(server: &mut Server, root: &Path) {
    let mut params = initialize_params();
    params["workspaceFolders"] = json!([{"uri": check_file_uri(root), "name": "check"}]);
    server.request(1, "initialize", params);
    assert_eq!(server.result(1)["serverInfo"]["name"], "kagari-analyzer");
    server.notify("initialized", json!({}));
}

fn check_file_uri(path: &Path) -> String {
    let path = path.to_str().unwrap().replace('\\', "/");
    let mut uri = String::from(if path.starts_with('/') {
        "file://"
    } else {
        "file:///"
    });
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b':' | b'-' | b'_' | b'.' | b'~') {
            uri.push(char::from(byte));
        } else {
            write!(uri, "%{byte:02X}").unwrap();
        }
    }
    uri
}

#[cfg(any(unix, windows))]
fn wait_for_child(ready: &Path, previous: Option<u32>) -> u32 {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        if let Ok(pid) = fs::read_to_string(ready).unwrap_or_default().parse::<u32>()
            && Some(pid) != previous
        {
            return pid;
        }
        assert!(
            Instant::now() < deadline,
            "external check never started a descendant"
        );
        thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(any(unix, windows))]
fn assert_child_stopped(pid: u32) {
    let deadline = Instant::now() + TIMEOUT;
    while child_running(pid) {
        assert!(
            Instant::now() < deadline,
            "external check left descendant {pid} running"
        );
        thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(unix)]
fn child_running(pid: u32) -> bool {
    let output = Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .unwrap();
    let state = String::from_utf8_lossy(&output.stdout);
    output.status.success() && !state.trim().is_empty() && !state.trim().starts_with('Z')
}

#[cfg(windows)]
fn child_running(pid: u32) -> bool {
    let query = format!(
        "if (Get-Process -Id {pid} -ErrorAction SilentlyContinue) {{ exit 0 }} else {{ exit 1 }}"
    );
    Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", &query])
        .status()
        .unwrap()
        .success()
}
