//! Real pipes and sockets: every request waits for its matching response.

use super::support::{Project, Running};
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpStream},
    path::Path,
    process::Stdio,
    sync::mpsc::{Receiver, sync_channel},
    thread,
    time::Duration,
};

const WAIT: Duration = Duration::from_secs(60);
const PROGRAM: &str = include_str!("fixtures/debugger.kgr");

struct Client {
    child: Running,
    writer: Box<dyn Write>,
    frames: Receiver<Option<Value>>,
    seq: u32,
}

impl Client {
    fn start(project: &Project, args: &[&str]) -> Self {
        let mut child = Running(
            project
                .command(args)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let (reader, writer): (Box<dyn Read + Send>, Box<dyn Write>) = if args[0] == "debug" {
            let stderr = child.0.stderr.take().unwrap();
            let (send, address) = sync_channel(1);
            thread::spawn(move || {
                let mut line = String::new();
                BufReader::new(stderr).read_line(&mut line).unwrap();
                let _ = send.send(line);
            });
            let line = address.recv_timeout(WAIT).unwrap();
            let addr: SocketAddr = line
                .trim()
                .strip_prefix("DAP listening on ")
                .unwrap_or_else(|| panic!("expected listener address: {line}"))
                .parse()
                .unwrap();
            assert_eq!(addr.ip(), Ipv4Addr::LOCALHOST);
            assert_ne!(addr.port(), 0);
            let stream = TcpStream::connect_timeout(&addr, WAIT).unwrap();
            stream.set_write_timeout(Some(WAIT)).unwrap();
            (Box::new(stream.try_clone().unwrap()), Box::new(stream))
        } else {
            (
                Box::new(child.0.stdout.take().unwrap()),
                Box::new(child.0.stdin.take().unwrap()),
            )
        };
        let (send, frames) = sync_channel(8);
        thread::spawn(move || {
            let mut reader = BufReader::new(reader.take(1024 * 1024));
            loop {
                let mut header = String::new();
                if reader.read_line(&mut header).unwrap() == 0 {
                    let _ = send.send(None);
                    break;
                }
                let length: usize = header
                    .strip_prefix("Content-Length: ")
                    .and_then(|s| s.strip_suffix("\r\n"))
                    .unwrap_or_else(|| panic!("non-DAP output: {header:?}"))
                    .parse()
                    .unwrap();
                assert!((1..=1024 * 1024).contains(&length));
                let mut blank = [0; 2];
                reader.read_exact(&mut blank).unwrap();
                assert_eq!(&blank, b"\r\n");
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                if send
                    .send(Some(serde_json::from_slice(&body).unwrap()))
                    .is_err()
                {
                    break;
                }
            }
        });
        let mut client = Self {
            child,
            writer,
            frames,
            seq: 0,
        };
        let capabilities = client.ok("initialize", json!({"adapterID":"kagari"}));
        assert_eq!(capabilities["supportsConfigurationDoneRequest"], true);
        client
    }

    fn read(&self) -> Value {
        self.frames
            .recv_timeout(WAIT)
            .unwrap()
            .expect("unexpected DAP EOF")
    }

    fn request(&mut self, command: &str, arguments: Value) -> Value {
        self.seq += 1;
        let body = json!({"seq":self.seq,"type":"request","command":command,"arguments":arguments})
            .to_string();
        write!(self.writer, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        self.writer.flush().unwrap();
        let reply = self.read();
        assert_eq!(reply["type"], "response", "{reply}");
        assert_eq!(reply["command"], command);
        assert_eq!(reply["request_seq"], self.seq);
        reply
    }

    fn ok(&mut self, command: &str, args: Value) -> Value {
        let mut reply = self.request(command, args);
        assert_eq!(reply["success"], true, "{reply}");
        reply["body"].take()
    }

    fn event(&self, name: &str) -> Value {
        let mut event = self.read();
        assert_eq!(event["type"], "event", "{event}");
        assert_eq!(event["event"], name, "{event}");
        event["body"].take()
    }

    fn disconnect(mut self) {
        self.ok("disconnect", json!({}));
        // Keep the client writer open: disconnect alone must release the process.
        assert_eq!(self.frames.recv_timeout(WAIT).unwrap(), None);
        assert!(self.child.0.wait().unwrap().success());
        if let Some(mut stdout) = self.child.0.stdout.take() {
            let mut bytes = Vec::new();
            stdout.read_to_end(&mut bytes).unwrap();
            assert!(bytes.is_empty(), "raw TCP debuggee output: {bytes:?}");
        }
    }
}

#[test]
fn stdio_launch_and_loopback_attach_inspect_before_output() {
    let project = Project::new();
    project.write("main.kgr", PROGRAM);
    let path = project.0.join("main.kgr");
    for tcp in [false, true] {
        let mut client = if tcp {
            let mut client = Client::start(&project, &["debug", path.to_str().unwrap()]);
            client.ok("attach", json!({}));
            client
        } else {
            let mut client = Client::start(&project, &["dap"]);
            client.ok("launch", json!({"program":"main.kgr"}));
            client
        };
        client.event("initialized");
        let sites = client.ok(
            "setBreakpoints",
            json!({"source":{"path":path},"breakpoints":[{"line":4}]}),
        );
        assert_eq!(sites["breakpoints"][0]["verified"], true, "{sites}");
        client.ok("configurationDone", json!({}));
        let stop = client.event("stopped");
        assert_eq!(stop["reason"], "breakpoint", "{stop}");
        let thread = json!({"threadId":stop["threadId"]});
        let stack = client.ok("stackTrace", thread.clone());
        let frame = &stack["stackFrames"][0];
        let source = Path::new(frame["source"]["path"].as_str().unwrap());
        assert_eq!(source.canonicalize().unwrap(), path, "{stack}");
        assert_eq!(frame["name"], "show", "{stack}");
        assert_eq!(stack["stackFrames"][1]["name"], "main", "{stack}");
        assert_eq!(frame["line"], 4, "{stack}");
        let scopes = client.ok("scopes", json!({"frameId":frame["id"]}));
        let locals = &scopes["scopes"][0]["variablesReference"];
        let vars = client.ok("variables", json!({"variablesReference":locals}));
        assert!(
            vars["variables"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v["name"] == "answer" && v["value"] == "42"),
            "{vars}"
        );
        client.ok("continue", thread);
        client.event("continued");
        let output = client.event("output");
        assert_eq!(output["category"], "stdout");
        assert_eq!(output["output"], "λ = 42\n");
        client.event("terminated");
        client.disconnect();
    }
}

#[test]
fn source_free_release_launch_can_disconnect_at_an_instruction_stop() {
    let project = Project::new();
    project.write("main.kgr", PROGRAM);
    let build = project.run(&[
        "compile",
        "main.kgr",
        "--single-file",
        "--release",
        "--kind",
        "app",
        "-o",
        "main.kapp",
    ]);
    assert!(build.status.success(), "{build:?}");
    fs::remove_file(project.0.join("main.kgr")).unwrap();
    let mut client = Client::start(&project, &["dap"]);
    client.ok("launch", json!({"program":"main.kapp", "stopOnEntry":true}));
    client.event("initialized");
    client.ok("configurationDone", json!({}));
    let stop = client.event("stopped");
    assert_eq!(stop["reason"], "pause");
    let stack = client.ok("stackTrace", json!({"threadId":stop["threadId"]}));
    let frame = &stack["stackFrames"][0];
    assert!(frame["instructionPointerReference"].is_string(), "{stack}");
    assert!(frame.get("source").is_none(), "{stack}");
    client.disconnect();
}

#[test]
fn disconnect_before_configuration_does_not_start_the_actor() {
    let project = Project::new();
    project.write("main.kgr", PROGRAM);
    let mut client = Client::start(&project, &["debug", "main.kgr", "--listen", "127.0.0.1:0"]);
    client.ok("attach", json!({}));
    client.event("initialized");
    client.disconnect();
}

#[test]
fn launch_rejects_outside_files_and_frames_compile_errors() {
    let project = Project::new();
    let outside = Project::new();
    outside.write("main.kgr", PROGRAM);
    project.write("bad.kgr", "fn (");
    for path in [outside.0.join("main.kgr"), project.0.join("bad.kgr")] {
        let mut client = Client::start(&project, &["dap"]);
        let reply = client.request("launch", json!({"program":path}));
        assert_eq!(reply["success"], false, "{reply}");
        let message = reply["message"].as_str().unwrap();
        if path.starts_with(&outside.0) {
            assert!(message.contains("current directory"), "{reply}");
        } else {
            assert!(message.starts_with('E'), "{reply}");
        }
        client.disconnect();
    }
}
