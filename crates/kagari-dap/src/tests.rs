mod variables;

use std::{
    collections::VecDeque,
    io::{self, BufRead, BufReader, Cursor, Read, Write},
    net::{SocketAddr, TcpStream},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use kagari_runtime::debugger::{
    BreakpointRule, DebugCommand, DebugError, HitCondition, MAX_HANDLES, MAX_OUTPUT_EVENTS,
    MAX_PAGE, Page, StopReason, ThreadKind, ThreadState,
};
use serde_json::{Value, json};

use super::*;
use crate::{
    actor::{Edit, Event, Frame, FrameKey, Inspection, Motion, Parent, Row, ThreadPage},
    transport::TcpServer,
};

const WAIT: Duration = Duration::from_secs(5);
const ACTIVE: ThreadKind = ThreadKind::Sync(1);
const SITE: Breakpoint = Breakpoint {
    image_id: u64::MAX,
    body_index: 3,
    pc: 7,
};
const PATH: &str = "checked/例.kgr";

struct Map;

impl Sources for Map {
    fn location(&self, site: Breakpoint, _: Option<&FrameOrigin>) -> Option<Location> {
        (site == SITE).then(|| Location {
            path: PATH.into(),
            fingerprint: None,
            line: 4,
            column: 2,
        })
    }

    fn resolve(&self, path: &str, line: u32, column: Option<u32>) -> Option<Breakpoint> {
        (path == PATH && line == 4 && column.is_none_or(|n| n == 2)).then_some(SITE)
    }
}

#[derive(Default)]
struct Fake {
    attached: AtomicBool,
    stopped: AtomicBool,
    traps: AtomicBool,
    rules: Mutex<Vec<BreakpointRule>>,
    motions: Mutex<Vec<Motion>>,
    stops: Mutex<VecDeque<PendingStop>>,
    edits: Mutex<Vec<String>>,
    released: AtomicBool,
    large_scope: AtomicBool,
    budget: AtomicBool,
    log: AtomicBool,
    detached: Mutex<Option<Sender<()>>>,
    filter_ack: Mutex<Option<Sender<()>>>,
    inspecting: Mutex<Option<(Sender<()>, Receiver<()>)>>,
}

impl Fake {
    fn target(self: &Arc<Self>) -> Target {
        Target {
            actor: self.clone(),
            claimed: Arc::default(),
            sources: None,
        }
    }

    fn stop(&self, reason: StopReason) {
        self.stop_with(reason, vec![(ACTIVE, ThreadState::Active)]);
    }

    fn stop_with(&self, reason: StopReason, threads: Vec<(ThreadKind, ThreadState)>) {
        self.stops
            .lock()
            .unwrap()
            .push_back(PendingStop { reason, threads });
    }

    fn detached(&self) -> Receiver<()> {
        let (tx, rx) = mpsc::channel();
        *self.detached.lock().unwrap() = Some(tx);
        rx
    }
}

impl Actor for Fake {
    fn command(&self, command: DebugCommand) -> Result<(), DebugError> {
        match command {
            DebugCommand::Attach => {
                if self.attached.swap(true, Ordering::SeqCst) {
                    return Err(DebugError::AlreadyAttached);
                }
            }
            DebugCommand::Detach => {
                assert!(self.attached.swap(false, Ordering::SeqCst));
                self.stopped.store(false, Ordering::SeqCst);
                if let Some(tx) = self.detached.lock().unwrap().take() {
                    let _ = tx.send(());
                }
            }
            DebugCommand::SetBreakOnTrap(enabled) => {
                self.traps.store(enabled, Ordering::SeqCst);
                if let Some(ack) = self.filter_ack.lock().unwrap().as_ref() {
                    ack.send(()).unwrap();
                }
            }
            DebugCommand::SetBreakpointRules(rules) => {
                if rules
                    .iter()
                    .any(|r| r.condition.as_deref() == Some("bad()"))
                {
                    return Err(DebugError::Evaluation("bad".into()));
                }
                *self.rules.lock().unwrap() = rules;
            }
            DebugCommand::Pause => self.stop(StopReason::Pause),
            other => panic!("unexpected {other:?}"),
        }
        Ok(())
    }

    fn poll(self: Arc<Self>) -> Result<Option<Event>, DebugError> {
        if self.log.swap(false, Ordering::SeqCst) {
            return Ok(Some(Event::Log(SITE, "hit 1".into())));
        }
        let pending = self.stops.lock().unwrap().pop_front();
        Ok(pending.map(|PendingStop { reason, threads }| {
            self.stopped.store(true, Ordering::SeqCst);
            Event::Stop {
                thread: threads[0].0,
                site: SITE,
                reason,
                diagnostic: (reason == StopReason::Trap).then(|| "E101".into()),
                inspection: Box::new(Paused(self, threads)),
            }
        }))
    }
}

struct PendingStop {
    reason: StopReason,
    threads: Vec<(ThreadKind, ThreadState)>,
}

struct Paused(Arc<Fake>, Vec<(ThreadKind, ThreadState)>);

impl Inspection for Paused {
    fn is_current(&self) -> bool {
        self.0.stopped.load(Ordering::SeqCst)
    }

    fn release_handles(&mut self) -> Result<(), DebugError> {
        self.0.released.store(true, Ordering::SeqCst);
        Ok(())
    }

    fn resume(&self, motion: Motion) -> Result<(), DebugError> {
        if !self.0.stopped.swap(false, Ordering::SeqCst) {
            return Err(DebugError::StaleStop);
        }
        self.0.motions.lock().unwrap().push(motion);
        Ok(())
    }

    fn threads(&mut self, page: Page) -> Result<ThreadPage, DebugError> {
        assert!(page.count <= MAX_PAGE);
        Ok((
            self.1.len(),
            self.1
                .iter()
                .skip(page.start)
                .take(page.count)
                .copied()
                .collect(),
        ))
    }

    fn stack(&self, thread: ThreadKind, page: Page) -> Result<(usize, Vec<Frame>), DebugError> {
        if let Some((entered, release)) = self.0.inspecting.lock().unwrap().take() {
            entered.send(()).unwrap();
            release.recv_timeout(WAIT).unwrap();
        }
        if !self.0.stopped.load(Ordering::SeqCst) {
            return Err(DebugError::StaleStop);
        }
        let state = self
            .1
            .iter()
            .find(|t| t.0 == thread)
            .ok_or(DebugError::Unavailable)?
            .1;
        if !matches!(state, ThreadState::Active | ThreadState::Waiting) {
            return Ok((0, Vec::new()));
        }
        Ok((
            1,
            if page.count == 0 || page.start > 0 {
                Vec::new()
            } else {
                vec![Frame {
                    depth: 0,
                    name: if state == ThreadState::Waiting {
                        "saved"
                    } else {
                        "main"
                    }
                    .into(),
                    site: SITE,
                    origin: None,
                }]
            },
        ))
    }

    fn variables(
        &mut self,
        parent: Parent,
        page: Page,
        getters: bool,
    ) -> Result<(usize, Vec<Row>), DebugError> {
        assert!(!getters);
        assert!(page.count <= MAX_PAGE);
        if self.0.budget.swap(false, Ordering::SeqCst) {
            return Err(DebugError::Budget);
        }
        let edits = self.0.edits.lock().unwrap();
        let mut rows = match parent {
            Parent::Locals(FrameKey { thread, depth: 0 }) if thread != self.1[0].0 => {
                vec![
                    row(0, "x", "i32", "13", 0),
                    row(1, "saved", "[i32]", "array", 1),
                ]
            }
            Parent::Children(1) => vec![row(6, "[0]", "i32", "37", 0)],
            Parent::Locals(FrameKey { depth: 0, .. }) => {
                let mut locals = vec![
                    row(0, "x", "i32", edits.first().map_or("3", String::as_str), 0),
                    row(
                        1,
                        "s",
                        "String",
                        &format!("{:?}", edits.get(1).map_or("hi", String::as_str)),
                        0,
                    ),
                    row(2, "a", "[i32]", &format!("[{ARRAY_LEN}]"), ARRAY_LEN),
                    row(3, "holder", "Holder", "Holder", 1),
                    row(4, "empty", "[i32]", "[0]", 0),
                ];
                if self.0.large_scope.load(Ordering::SeqCst) {
                    locals.extend(
                        (5..=MAX_PAGE).map(|i| row(ARRAY_LEN + i, &format!("x{i}"), "i32", "0", 0)),
                    );
                }
                locals
            }
            Parent::Children(3) => {
                let len = match edits.last().map(String::as_str) {
                    Some("empty") => 0,
                    Some("a") => ARRAY_LEN,
                    _ => 1,
                };
                vec![row(5, "items", "[i32]", &format!("[{len}]"), len)]
            }
            Parent::Children(2 | 5) => {
                let rows = (page.start..ARRAY_LEN)
                    .take(page.count)
                    .map(|i| row(6 + i, &format!("[{i}]"), "i32", "4", 0))
                    .collect();
                return Ok((ARRAY_LEN, rows));
            }
            _ => return Err(DebugError::StaleHandle),
        };
        let total = rows.len();
        rows.truncate(page.start.saturating_add(page.count));
        Ok((total, rows.into_iter().skip(page.start).collect()))
    }

    fn edit(&mut self, handle: usize, value: Edit) -> Result<(), DebugError> {
        match (handle, value) {
            (0, Edit::Scalar(text)) => self
                .0
                .edits
                .lock()
                .unwrap()
                .push(text.parse::<i32>().unwrap().to_string()),
            (1, Edit::String(text)) => self.0.edits.lock().unwrap().push(text),
            (5, Edit::Reference(4)) => self.0.edits.lock().unwrap().push("empty".into()),
            (5, Edit::Reference(2)) => self.0.edits.lock().unwrap().push("a".into()),
            _ => return Err(DebugError::TypeMismatch),
        }
        Ok(())
    }

    fn evaluate(&self, depth: usize, expression: String) -> Result<String, DebugError> {
        assert_eq!(depth, 0);
        if expression == "x + 1" {
            Ok("4".into())
        } else {
            Err(DebugError::Unavailable)
        }
    }
}

const ARRAY_LEN: usize = MAX_HANDLES + MAX_PAGE;

fn row(handle: usize, name: &str, ty: &str, value: &str, children: usize) -> Row {
    Row {
        name: name.into(),
        ty: ty.into(),
        value: value.into(),
        handle,
        children,
        indexed: ty.starts_with('['),
        writable: true,
    }
}

fn frame(seq: i32, command: &str, arguments: Value) -> Vec<u8> {
    let text =
        json!({"type":"request","seq":seq,"command":command,"arguments":arguments}).to_string();
    format!("Content-Length: {}\r\n\r\n{text}", text.len()).into_bytes()
}

fn receive(input: &mut impl BufRead) -> Value {
    let mut line = String::new();
    input.read_line(&mut line).unwrap();
    let len = line
        .strip_prefix("Content-Length: ")
        .unwrap()
        .trim()
        .parse::<usize>()
        .unwrap();
    let mut bytes = vec![0; len + 2];
    input.read_exact(&mut bytes).unwrap();
    assert_eq!(&bytes[..2], b"\r\n");
    serde_json::from_slice(&bytes[2..]).unwrap()
}

struct Input(Receiver<Vec<u8>>, Cursor<Vec<u8>>);

impl Read for Input {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        if self.1.fill_buf()?.is_empty() {
            let Ok(next) = self.0.recv() else {
                return Ok(0);
            };
            self.1 = Cursor::new(next);
        }
        self.1.read(bytes)
    }
}

struct Output(Sender<Vec<u8>>, Vec<u8>);

impl Write for Output {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.1.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0
            .send(std::mem::take(&mut self.1))
            .map_err(io::Error::other)
    }
}

struct Client {
    tx: Sender<Vec<u8>>,
    rx: Receiver<Vec<u8>>,
    worker: JoinHandle<io::Result<()>>,
    seq: i32,
    response: i32,
}

impl Client {
    fn new(adapter: Adapter) -> Self {
        let (tx, input) = mpsc::channel();
        let (output, rx) = mpsc::channel();
        let worker = thread::spawn(move || {
            transport::serve(
                Input(input, Cursor::default()),
                Output(output, Vec::new()),
                adapter,
            )
        });
        Self {
            tx,
            rx,
            worker,
            seq: 0,
            response: 0,
        }
    }

    fn send(&mut self, command: &str, args: Value) {
        self.seq += 1;
        self.tx.send(frame(self.seq, command, args)).unwrap();
    }

    fn read(&mut self) -> Value {
        let bytes = self.rx.recv_timeout(WAIT).unwrap();
        let message = receive(&mut bytes.as_slice());
        self.response += 1;
        assert_eq!(message["seq"], self.response);
        message
    }

    fn event(&mut self, name: &str) -> Value {
        let message = self.read();
        assert_eq!(message["event"], name, "{message}");
        message["body"].clone()
    }

    fn request(&mut self, command: &str, args: Value, success: bool) -> Value {
        self.send(command, args);
        let response = self.read();
        assert_eq!(response["request_seq"], self.seq, "{response}");
        assert_eq!(response["success"], success, "{response}");
        response["body"].clone()
    }

    fn ok(&mut self, command: &str, args: Value) -> Value {
        self.request(command, args, true)
    }

    fn reject(&mut self, command: &str, args: Value) {
        self.request(command, args, false);
    }

    fn attach(actor: &Arc<Fake>) -> Self {
        let mut client = Self::new(Adapter::attach(actor.target()));
        client.ok("initialize", json!({}));
        client.ok("attach", json!({}));
        client.event("initialized");
        client.ok("configurationDone", json!({}));
        client
    }

    fn disconnect(mut self) {
        self.ok("disconnect", json!({}));
        self.worker.join().unwrap().unwrap();
    }
}

#[test]
fn launch_admission_configuration_breakpoint_transactions_and_output() {
    let actor = Arc::<Fake>::default();
    let host = actor.clone();
    let (tx, rx) = mpsc::channel();
    let mut client = Client::new(Adapter::launch(move |program, notices| {
        assert_eq!(program, "例");
        Ok(Launch::new(host.target().with_sources(Map), move || {
            assert!(notices.output("λ\n"));
            tx.send(notices).unwrap();
        }))
    }));
    client.reject("threads", json!({}));
    let caps = client.ok(
        "initialize",
        json!({"linesStartAt1":false,"columnsStartAt1":false}),
    );
    assert_eq!(caps["supportsLogPoints"], true);
    assert_ne!(caps["supportsGotoTargetsRequest"], true);
    client.reject("attach", json!({}));
    client.ok("launch", json!({"program":"例"}));
    client.event("initialized");
    assert!(rx.try_recv().is_err());
    let result = client.ok("setBreakpoints",json!({"source":{"path":PATH},"breakpoints":[
        {"line":3,"column":1,"condition":"x > 0","hitCondition":"% 3","logMessage":"x={x}"},{"line":7}]}));
    assert_eq!(result["breakpoints"][0]["verified"], true);
    assert_eq!(result["breakpoints"][1]["verified"], false);
    let rule = actor.rules.lock().unwrap()[0].clone();
    assert_eq!(rule.hit_condition, Some(HitCondition::Every(3)));
    assert_eq!(rule.log_message.as_deref(), Some("x={x}"));
    client.reject(
        "setBreakpoints",
        json!({"source":{"path":PATH},"breakpoints":[{"line":3,"condition":"bad()"}]}),
    );
    client.reject("source", json!({"source":{"path":"../../Cargo.toml"}}));
    let unknown = client.ok(
        "setBreakpoints",
        json!({"source":{"path":"../../Cargo.toml"},"breakpoints":[{"line":3}]}),
    );
    assert_eq!(unknown["breakpoints"][0]["verified"], false);
    assert!(rule.counter_id.is_some());
    assert_eq!(actor.rules.lock().unwrap()[0].counter_id, rule.counter_id);
    assert_eq!(
        actor.rules.lock().unwrap()[0].condition.as_deref(),
        Some("x > 0")
    );
    client.ok("setExceptionBreakpoints", json!({"filters":["trap"]}));
    assert!(actor.traps.load(Ordering::SeqCst));
    client.ok("configurationDone", json!({}));
    let notices = rx.recv_timeout(WAIT).unwrap();
    assert_eq!(client.event("output")["output"], "λ\n");
    actor.log.store(true, Ordering::SeqCst);
    assert_eq!(client.event("output")["line"], 3);
    actor.stop(StopReason::Trap);
    assert_eq!(client.event("stopped")["reason"], "exception");
    assert_eq!(
        client.ok("exceptionInfo", json!({"threadId":1}))["exceptionId"],
        "E101"
    );
    let stack = client.ok("stackTrace", json!({"threadId":1}));
    assert_eq!(stack["stackFrames"][0]["source"]["path"], PATH);
    client.ok("continue", json!({"threadId":1}));
    client.event("continued");
    actor.stop(StopReason::Breakpoint);
    client.event("stopped");
    client.reject("goto", json!({"threadId":1,"targetId":1}));
    client.ok(
        "runToCursor",
        json!({"threadId":1,"source":{"path":PATH},"line":3}),
    );
    client.event("continued");
    notices.terminated();
    client.event("terminated");
    assert!(!actor.attached.load(Ordering::SeqCst));
    client.disconnect();
}

#[test]
fn source_free_controls_paging_edits_and_expired_ids() {
    let actor = Arc::<Fake>::default();
    let mut client = Client::attach(&actor);
    assert_eq!(client.ok("threads", json!({}))["threads"][0]["id"], 1);
    client.reject("pause", json!({"threadId":0}));
    client.ok("pause", json!({"threadId":1}));
    let stop = client.event("stopped");
    assert_eq!(stop["allThreadsStopped"], true);
    let stop_id = stop["stopId"].as_i64().unwrap();
    assert!(stop_id > 0);
    let stack = client.ok("stackTrace", json!({"threadId":1}));
    let frame = &stack["stackFrames"][0];
    assert!(frame.get("source").is_none());
    let id = frame["id"].as_i64().unwrap();
    assert!(id > 1);
    let site = &frame["instructionPointerReference"];
    assert_eq!(site, "18446744073709551615:3:7");
    let bp = client.ok("setInstructionBreakpoints",json!({"breakpoints":[{"instructionReference":site,"hitCondition":">= 5"},{"instructionReference":"1:3:7"}]}));
    assert_eq!(bp["breakpoints"][1]["verified"], false);
    assert_eq!(
        actor.rules.lock().unwrap()[0].hit_condition,
        Some(HitCondition::AtLeast(5))
    );
    client.reject("scopes", json!({"frameId":1}));
    let scopes = client.ok("scopes", json!({"frameId":id}));
    let scope = &scopes["scopes"][0]["variablesReference"];
    client.reject(
        "variables",
        json!({"variablesReference":scope,"count":MAX_PAGE+1}),
    );
    let vars = client.ok("variables", json!({"variablesReference":scope}));
    let array = &vars["variables"][2]["variablesReference"];
    assert_eq!(
        client.ok(
            "variables",
            json!({"variablesReference":array,"filter":"indexed","start":199,"count":1})
        )["variables"][0]["value"],
        "4"
    );
    assert_eq!(
        client.ok("evaluate", json!({"frameId":id,"expression":"x + 1"}))["result"],
        "4"
    );
    client.reject("evaluate", json!({"frameId":id,"expression":"f()"}));
    let edited = client.ok(
        "setVariable",
        json!({"variablesReference":scope,"name":"x","value":"008"}),
    );
    assert_eq!(edited["value"], "8");
    let edited = client.ok(
        "setVariable",
        json!({"variablesReference":scope,"name":"s","value":"\"new\""}),
    );
    assert_eq!(edited["value"], "\"new\"");
    assert_eq!(*actor.edits.lock().unwrap(), ["8", "new"]);
    for stale in [array, scope] {
        client.reject("variables", json!({"variablesReference":stale}));
    }
    for cmd in ["next", "stepIn", "stepOut", "runToCursor", "continue"] {
        client.ok(cmd, json!({"threadId":1,"instructionReference":site}));
        client.event("continued");
        actor.stop(StopReason::Step);
        client.event("stopped");
        client.reject("scopes", json!({"frameId":id}));
    }
    assert_eq!(
        *actor.motions.lock().unwrap(),
        [
            Motion::Over,
            Motion::Into,
            Motion::Out,
            Motion::Cursor(SITE),
            Motion::Continue
        ]
    );
    let stack = client.ok("stackTrace", json!({"threadId":1}));
    let fresh = &stack["stackFrames"][0]["id"];
    assert_ne!(fresh, id);
    client.reject("continue", json!({"threadId":1,"stopId":stop_id}));
    actor.stopped.store(false, Ordering::SeqCst);
    let continued = client.event("continued");
    assert_eq!(continued["threadId"], 1);
    assert_eq!(continued["allThreadsContinued"], true);
    client.reject("scopes", json!({"frameId":fresh}));
    client.disconnect();
}

#[test]
fn task_survives_await_while_frames_and_retired_threads_expire() {
    let actor = Arc::<Fake>::default();
    let mut client = Client::attach(&actor);
    let task = ThreadKind::Task(1);
    actor.stop_with(StopReason::Breakpoint, vec![(task, ThreadState::Active)]);
    let first = client.event("stopped");
    let task_id = first["threadId"].as_i64().unwrap();
    assert!(task_id > 0);
    let stack = client.ok("stackTrace", json!({"threadId":task_id}));
    let before = &stack["stackFrames"][0]["id"];
    client.ok("next", json!({"threadId":task_id}));
    assert_eq!(client.event("continued")["threadId"], task_id);

    // Same numeric payload, different execution kind. Both frames have depth zero.
    actor.stop_with(
        StopReason::Breakpoint,
        vec![(ACTIVE, ThreadState::Active), (task, ThreadState::Waiting)],
    );
    let second = client.event("stopped");
    let sync = second["threadId"].as_i64().unwrap();
    assert_ne!(task_id, sync);
    let threads = client.ok("threads", json!({}));
    assert_eq!(
        threads["threads"],
        json!([{"id":sync,"name":"Sync 1 (Active)"},{"id":task_id,"name":"Task 1 (Waiting)"}])
    );
    client.reject("scopes", json!({"frameId":before}));
    client.reject("stackTrace", json!({"threadId":second["stopId"]}));
    client.reject(
        "stackTrace",
        json!({"threadId":task_id,"stopId":first["stopId"]}),
    );
    for motion in ["continue", "stepIn", "next", "stepOut", "runToCursor"] {
        client.reject(
            motion,
            json!({"threadId":task_id,"instructionReference":instruction_reference(SITE)}),
        );
    }
    let active = client.ok("stackTrace", json!({"threadId":sync}));
    let active_frame = &active["stackFrames"][0]["id"];
    let parked = client.ok("stackTrace", json!({"threadId":task_id}));
    assert_eq!(parked["stackFrames"][0]["name"], "saved");
    let saved = &parked["stackFrames"][0]["id"];
    assert_ne!(active_frame, saved);
    assert_ne!(before, saved);
    let scopes = client.ok("scopes", json!({"frameId":saved}));
    let saved_scope = &scopes["scopes"][0]["variablesReference"];
    let scopes = client.ok("scopes", json!({"frameId":active_frame}));
    let live_scope = &scopes["scopes"][0]["variablesReference"];
    assert_ne!(saved_scope, live_scope);
    let vars = client.ok("variables", json!({"variablesReference":saved_scope}));
    assert_eq!(vars["variables"][0]["value"], "13");
    let child = &vars["variables"][1]["variablesReference"];
    let values = client.ok("variables", json!({"variablesReference":child}));
    assert_eq!(values["variables"][0]["value"], "37");
    for (rows, reference, name) in [(&vars, saved_scope, "x"), (&values, child, "[0]")] {
        assert_eq!(
            rows["variables"][0]["presentationHint"]["attributes"],
            json!(["readOnly"])
        );
        client.reject(
            "setVariable",
            json!({"variablesReference":reference,"name":name,"value":"0"}),
        );
    }
    assert!(actor.edits.lock().unwrap().is_empty());
    client.reject(
        "variables",
        json!({"variablesReference":child,"invokeGetters":true}),
    );
    client.reject("evaluate", json!({"frameId":saved,"expression":"x + 1"}));
    client.reject("evaluate", json!({"threadId":task_id,"expression":"x + 1"}));
    assert_eq!(
        client.ok(
            "evaluate",
            json!({"frameId":active_frame,"expression":"x + 1"})
        )["result"],
        "4"
    );
    assert_eq!(
        client.ok("variables", json!({"variablesReference":live_scope}))["variables"][0]["value"],
        "3"
    );
    client.ok("continue", json!({"threadId":sync}));
    assert_eq!(client.event("continued")["threadId"], sync);

    actor.stop_with(StopReason::Step, vec![(task, ThreadState::Active)]);
    assert_eq!(
        client.event("thread"),
        json!({"reason":"exited","threadId":sync})
    );
    let resumed = client.event("stopped");
    assert_eq!(resumed["threadId"], task_id);
    assert_eq!(resumed["reason"], "step");
    client.reject("stackTrace", json!({"threadId":sync}));
    client.reject("continue", json!({"threadId":sync}));
    client.reject("variables", json!({"variablesReference":child}));
    client.reject("scopes", json!({"frameId":saved}));
    client.ok("continue", json!({"threadId":task_id}));
    client.event("continued");
    actor.stop_with(
        StopReason::Pause,
        vec![(ThreadKind::Sync(2), ThreadState::Active)],
    );
    assert_eq!(
        client.event("thread"),
        json!({"reason":"exited","threadId":task_id})
    );
    let last = client.event("stopped");
    assert_ne!(last["threadId"], sync);
    client.reject("stackTrace", json!({"threadId":task_id}));
    assert_eq!(
        *actor.motions.lock().unwrap(),
        [Motion::Over, Motion::Continue, Motion::Continue]
    );
    client.disconnect();
}

#[test]
fn thread_pages_include_stackless_tasks_and_overflow_preserves_control() {
    let actor = Arc::<Fake>::default();
    let mut client = Client::attach(&actor);
    let mut rows = vec![(ACTIVE, ThreadState::Active)];
    rows.extend((1..=MAX_PAGE).map(|id| (ThreadKind::Task(id as u64), ThreadState::Cold)));
    rows.push((ThreadKind::Task(u64::MAX - 1), ThreadState::Endpoint));
    rows.push((ThreadKind::Task(u64::MAX), ThreadState::Pair));
    actor.stop_with(StopReason::Pause, rows.clone());
    let active = client.event("stopped")["threadId"].clone();
    let threads = client.ok("threads", json!({}));
    let threads = threads["threads"].as_array().unwrap();
    assert_eq!(threads.len(), rows.len());
    for index in [1, MAX_PAGE + 1, MAX_PAGE + 2] {
        let thread = &threads[index];
        assert!(
            thread["name"]
                .as_str()
                .unwrap()
                .contains(&format!("{:?}", rows[index].1))
        );
        let stack = client.ok("stackTrace", json!({"threadId":thread["id"]}));
        assert_eq!(stack, json!({"stackFrames":[],"totalFrames":0}));
    }
    client.ok("continue", json!({"threadId":active}));
    client.event("continued");
    rows.extend(
        (MAX_PAGE + 1..=MAX_HANDLES).map(|id| (ThreadKind::Task(id as u64), ThreadState::Cold)),
    );
    actor.stop_with(StopReason::Pause, rows);
    assert_eq!(client.event("stopped")["threadId"], active);
    client.reject("threads", json!({}));
    client.reject("stackTrace", json!({"threadId":threads[1]["id"]}));
    client.ok("stackTrace", json!({"threadId":active}));
    client.ok("continue", json!({"threadId":active}));
    client.event("continued");
    client.disconnect();
}

struct Blocked(Receiver<()>);

impl Write for Blocked {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.0.recv_timeout(WAIT).map_err(io::Error::other)?;
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn blocked_writer_never_owns_detach_even_at_capacity() {
    for disconnect in [false, true] {
        let actor = Arc::<Fake>::default();
        let detached = actor.detached();
        let (ack, processed) = mpsc::channel();
        *actor.filter_ack.lock().unwrap() = Some(ack);
        let (tx, input) = mpsc::channel();
        let (unblock, writer) = mpsc::channel();
        let adapter = Adapter::attach(actor.target());
        let worker = thread::spawn(move || {
            transport::serve(Input(input, Cursor::default()), Blocked(writer), adapter)
        });
        tx.send(frame(1, "initialize", json!({}))).unwrap();
        tx.send(frame(2, "attach", json!({}))).unwrap();
        tx.send(frame(3, "pause", json!({"threadId":1}))).unwrap();
        // Handshake on commands, not writes: only the output queue can fill.
        for seq in 4..=32 {
            if disconnect && seq == 24 {
                tx.send(frame(seq, "disconnect", json!({}))).unwrap();
                break;
            }
            if tx
                .send(frame(seq, "setExceptionBreakpoints", json!({"filters":[]})))
                .is_err()
            {
                break;
            }
            if seq <= 30 {
                processed.recv_timeout(WAIT).unwrap();
            }
            if seq == 4 {
                assert!(actor.stopped.load(Ordering::SeqCst));
            }
        }
        detached.recv_timeout(WAIT).unwrap();
        assert!(!actor.stopped.load(Ordering::SeqCst));
        drop(unblock);
        drop(tx);
        assert!(worker.join().unwrap().is_err());
    }
}

#[test]
fn rule_and_wire_resources_fail_closed() {
    let actor = Arc::<Fake>::default();
    let mut client = Client::attach(&actor);
    let items = vec![json!({"instructionReference":"1:0:0"}); 1025];
    client.reject("setInstructionBreakpoints", json!({"breakpoints":items}));
    client.reject("setExceptionBreakpoints", json!({"filters":["unknown"]}));
    client.reject("launch", json!({"program":"../../Cargo.toml"}));
    client.reject("unknown", json!({}));
    client.disconnect();
    assert!(wire::write(&mut io::sink(), &vec![0; wire::MAX_PAYLOAD + 1]).is_err());
}

#[test]
fn bad_frames_and_eof_release_stops() {
    let mut invalid_utf8 = frame(1, "initialize", json!({"unused":"~"}));
    let index = invalid_utf8.iter().position(|&byte| byte == b'~').unwrap();
    invalid_utf8[index] = 0xff;
    let mut cases = vec![
        invalid_utf8,
        b"Content-Length: 1\r\nContent-Length: 1\r\n\r\n{".to_vec(),
        b"Content-Length: -1\r\n\r\n".to_vec(),
        b"Content-Length: 1\r\n\r\n\xff".to_vec(),
        b"Content-Length: 2\r\n\r\n{".to_vec(),
        b"Content-Length: 2\n\n{}".to_vec(),
        b"Content-Length: 2\r\n\r\n{}".to_vec(),
        vec![b'x'; wire::MAX_HEADER],
        frame(0, "threads", json!({})),
    ];
    cases.push(format!("Content-Length: {}\r\n\r\n", wire::MAX_PAYLOAD + 1).into_bytes());
    for bad in cases {
        assert!(wire::read(&mut bad.as_slice()).is_err());
    }
    for malformed in [true, false] {
        let actor = Arc::<Fake>::default();
        let mut client = Client::attach(&actor);
        client.ok("pause", json!({"threadId":1}));
        client.event("stopped");
        if malformed {
            client.tx.send(vec![b'x'; wire::MAX_HEADER]).unwrap();
        }
        drop(client.tx);
        assert_eq!(client.worker.join().unwrap().is_err(), malformed);
        assert!(!actor.stopped.load(Ordering::SeqCst));
    }
}

#[test]
fn cancel_in_flight_admission_never_runs_the_returned_task() {
    for command in ["cancel", "disconnect"] {
        let (tx, rx) = mpsc::channel();
        let (finish, wait) = mpsc::channel();
        let actor = Arc::<Fake>::default();
        let host = actor.clone();
        let mut client = Client::new(Adapter::launch(move |_, notices| {
            tx.send(notices).unwrap();
            wait.recv_timeout(WAIT).unwrap();
            Ok(Launch::new(host.target(), || panic!("cancelled task")))
        }));
        client.ok("initialize", json!({}));
        client.send("launch", json!({"program":"main"}));
        let notices = rx.recv_timeout(WAIT).unwrap();
        client.send(command, json!({"requestId":2}));
        let cancelled = client.read();
        assert_eq!(cancelled["request_seq"], 2);
        assert_eq!(cancelled["success"], false);
        assert_eq!(cancelled["message"], "cancelled");
        assert!(notices.is_cancelled());
        let ack = client.read();
        assert_eq!(ack["request_seq"], 3);
        assert_eq!(ack["success"], true);
        client.worker.join().unwrap().unwrap();
        finish.send(()).unwrap();
        assert!(!actor.attached.load(Ordering::SeqCst));
    }
}

fn stalled_inspection(actor: &Arc<Fake>, target: Target) -> (Client, Sender<()>) {
    let mut client = Client::new(Adapter::attach(target));
    client.ok("initialize", json!({}));
    client.ok("attach", json!({}));
    client.event("initialized");
    client.ok("pause", json!({"threadId":1}));
    client.event("stopped");
    let (entered, wait) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    *actor.inspecting.lock().unwrap() = Some((entered, gate));
    client.send("stackTrace", json!({"threadId":1}));
    wait.recv_timeout(WAIT).unwrap();
    (client, release)
}

#[test]
fn input_overflow_during_inspection_is_not_clean_eof() {
    let actor = Arc::<Fake>::default();
    let detached = actor.detached();
    let (client, release) = stalled_inspection(&actor, actor.target());
    let burst = (5..=70)
        .flat_map(|seq| frame(seq, "threads", json!({})))
        .collect();
    client.tx.send(burst).unwrap();
    detached.recv_timeout(WAIT).unwrap();
    release.send(()).unwrap();
    let error = client.worker.join().unwrap().unwrap_err();
    assert!(error.to_string().contains("request queue"), "{error}");
}

#[test]
fn reader_detaches_but_does_not_surrender_ownership_during_inspection() {
    for disconnect in [true, false] {
        let actor = Arc::<Fake>::default();
        let target = actor.target();
        let detached = actor.detached();
        let (mut client, release) = stalled_inspection(&actor, target.clone());
        if disconnect {
            client.send("disconnect", json!({}));
        }
        drop(client.tx);
        detached.recv_timeout(WAIT).unwrap();
        assert!(!actor.stopped.load(Ordering::SeqCst));
        let mut other = Client::new(Adapter::attach(target.clone()));
        other.ok("initialize", json!({}));
        other.reject("attach", json!({}));
        other.disconnect();
        release.send(()).unwrap();
        client.worker.join().unwrap().unwrap();
        let messages: Vec<_> = client
            .rx
            .try_iter()
            .map(|bytes| receive(&mut bytes.as_slice()))
            .collect();
        assert_eq!(messages.len(), 1 + usize::from(disconnect));
        assert_eq!(messages[0]["success"], false);
        if disconnect {
            assert_eq!(messages[1]["command"], "disconnect");
        }
        let mut next = Client::new(Adapter::attach(target));
        next.ok("initialize", json!({}));
        next.ok("attach", json!({}));
        next.event("initialized");
        next.ok("pause", json!({"threadId":1}));
        assert_eq!(next.event("stopped")["reason"], "pause");
        next.disconnect();
    }
}

#[test]
fn buffered_requests_drain_through_disconnect_or_eof() {
    for disconnect in [true, false] {
        let actor = Arc::<Fake>::default();
        let mut commands = vec!["initialize", "attach", "configurationDone", "threads"];
        if disconnect {
            commands.push("disconnect");
        }
        let input: Vec<u8> = commands
            .iter()
            .enumerate()
            .flat_map(|(i, cmd)| frame(i as i32 + 1, cmd, json!({})))
            .collect();
        let (tx, rx) = mpsc::channel();
        transport::serve(
            Cursor::new(input),
            Output(tx, Vec::new()),
            Adapter::attach(actor.target()),
        )
        .unwrap();
        let responses: Vec<_> = rx
            .try_iter()
            .map(|bytes| receive(&mut bytes.as_slice()))
            .filter(|m| m["type"] == "response")
            .collect();
        assert_eq!(responses.len(), commands.len());
        for (response, command) in responses.iter().zip(commands) {
            assert_eq!(response["command"], command);
            assert_eq!(response["success"], true, "{response}");
        }
        assert!(!actor.attached.load(Ordering::SeqCst));
    }
}

#[test]
fn saturated_host_queue_does_not_hide_termination() {
    let actor = Arc::<Fake>::default();
    let mut client = Client::new(Adapter::launch(move |_, notices| {
        for _ in 0..MAX_OUTPUT_EVENTS {
            assert!(notices.output("log"));
        }
        assert!(!notices.output("overflow"));
        notices.terminated();
        Ok(Launch::new(actor.target(), || {}))
    }));
    client.ok("initialize", json!({}));
    client.ok("launch", json!({"program":"main"}));
    client.event("initialized");
    let mut count = 0;
    loop {
        let message = client.read();
        if message["event"] == "terminated" {
            break;
        }
        assert_eq!(message["event"], "output");
        count += 1;
    }
    assert!((1..=MAX_OUTPUT_EVENTS).contains(&count));
    client.disconnect();
}

#[test]
fn loopback_reconnect_and_drop_interrupt_partial_read_while_stopped() {
    let actor = Arc::<Fake>::default();
    let bind = |ip| TcpServer::bind(SocketAddr::from((ip, 0)), actor.target());
    assert!(matches!(bind([0,0,0,0]),Err(e) if e.kind() == io::ErrorKind::PermissionDenied));
    let server = bind([127, 0, 0, 1]).unwrap();
    assert!(!actor.attached.load(Ordering::SeqCst));
    let addr = server.local_addr();
    let connect = || {
        let mut stream = TcpStream::connect_timeout(&addr, WAIT).unwrap();
        stream.set_read_timeout(Some(WAIT)).unwrap();
        stream
            .write_all(&frame(1, "initialize", json!({})))
            .unwrap();
        stream.write_all(&frame(2, "attach", json!({}))).unwrap();
        let mut input = BufReader::new(stream.try_clone().unwrap());
        assert_eq!(receive(&mut input)["success"], true);
        assert_eq!(receive(&mut input)["success"], true);
        assert_eq!(receive(&mut input)["event"], "initialized");
        stream
            .write_all(&frame(3, "pause", json!({"threadId":1})))
            .unwrap();
        assert_eq!(receive(&mut input)["success"], true);
        assert_eq!(receive(&mut input)["event"], "stopped");
        stream
    };
    let released = actor.detached();
    drop(connect());
    released.recv_timeout(WAIT).unwrap();
    let mut stream = connect();
    stream.write_all(b"Content-Len").unwrap();
    drop(server);
    assert!(!actor.stopped.load(Ordering::SeqCst));
    assert!(!actor.attached.load(Ordering::SeqCst));
}
