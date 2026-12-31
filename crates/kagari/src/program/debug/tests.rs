use super::{
    Breakpoint, CancellationToken, Catalog, Documents, FrameOrigin, History, SourceState, Sources,
    TcpServer,
};
use crate::{
    Engine, Error, Program, Result, Runtime,
    engine::source::{ArtifactOptions, export},
};
use kagari_base::cancellation::Cancelled;
use kagari_dap::instruction_reference;
use kagari_exec::source::text_fingerprint;
use kagari_runtime::debugger::{DebugSites, DebugSources, SourceBreakpoint};
use kagari_source::{source::SourceFile, source_database::normalize_source_name};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs,
    io::{BufRead, BufReader, ErrorKind, Read, Write},
    net::{SocketAddr, TcpStream},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, TryLockError, mpsc},
    thread,
    time::Duration,
};

const SOURCE: &str = include_str!("../../../tests/fixtures/sdk/cache-watch.kgr");
const EDIT: &str = include_str!("../../../tests/fixtures/sdk/debug-edit.kgr");

fn capture(documents: Documents, actor: &Runtime) -> Result<Catalog> {
    let mut catalog = Catalog::new(Arc::new(Mutex::new(History::new(documents))));
    catalog.adopt(catalog.collect(actor)?);
    Ok(catalog)
}

struct Project(PathBuf);

impl Project {
    fn new() -> Self {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap()
            .join("target")
            .join(format!("sdk-debug-{}", fastrand::u64(..)));
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(
            root.join("Kagari.toml"),
            include_str!("../../../tests/fixtures/sdk/tests/Kagari.toml"),
        )
        .unwrap();
        Self(root)
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn loopback() -> SocketAddr {
    ([127, 0, 0, 1], 0).into()
}

struct Client {
    input: BufReader<TcpStream>,
    seq: u32,
}

impl Client {
    fn attach(server: &TcpServer) -> Self {
        let stream = TcpStream::connect(server.local_addr()).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut client = Self {
            input: BufReader::new(stream),
            seq: 0,
        };
        client.request("initialize", json!({}));
        client.request("attach", json!({}));
        assert_eq!(client.read()["event"], "initialized");
        client
    }

    fn read(&mut self) -> Value {
        let mut header = String::new();
        self.input.read_line(&mut header).unwrap();
        let len = header
            .trim()
            .strip_prefix("Content-Length: ")
            .unwrap()
            .parse::<usize>()
            .unwrap();
        header.clear();
        self.input.read_line(&mut header).unwrap();
        assert_eq!(header, "\r\n");
        let mut payload = vec![0; len];
        self.input.read_exact(&mut payload).unwrap();

        serde_json::from_slice(&payload).unwrap()
    }

    fn exchange(&mut self, command: &str, arguments: Value) -> Value {
        self.seq += 1;
        let data = json!({"type":"request","seq":self.seq,"command":command,"arguments":arguments})
            .to_string();
        write!(
            self.input.get_mut(),
            "Content-Length: {}\r\n\r\n{data}",
            data.len()
        )
        .unwrap();
        let reply = self.read();
        assert_eq!(reply["request_seq"], self.seq, "{reply}");
        reply
    }

    fn request(&mut self, command: &str, arguments: Value) -> Value {
        let mut reply = self.exchange(command, arguments);
        assert_eq!(reply["success"], true, "{reply}");
        reply["body"].take()
    }

    fn stopped_stack(&mut self) -> (Value, Value) {
        let mut event = self.read();
        while event["event"] == "thread" {
            assert_eq!(event["body"]["reason"], "exited");
            event = self.read();
        }
        assert_eq!(event["event"], "stopped", "{event}");
        assert_eq!(event["body"]["reason"], "breakpoint");
        let thread = json!({"threadId":event["body"]["threadId"]});
        let stack = self.request("stackTrace", thread.clone())["stackFrames"].take();
        (thread, stack)
    }

    fn resume(&mut self, thread: Value) {
        self.request("continue", thread);
        assert_eq!(self.read()["event"], "continued");
    }

    fn breakpoint(&mut self, path: &Path, verified: bool) -> Value {
        let mut reply = self.request(
            "setBreakpoints",
            json!({
                "source":{"path":path}, "breakpoints":[{"line":3},{"line":3,"column":999}]
            }),
        );
        assert_eq!(reply["breakpoints"][0]["verified"], verified, "{reply}");
        assert_eq!(reply["breakpoints"][1]["verified"], false);
        reply["breakpoints"][0]["instructionReference"].take()
    }
}

fn run(mut actor: Runtime) -> i32 {
    actor
        .run_entry(&CancellationToken::default())
        .unwrap()
        .scalar::<i32>()
        .unwrap()
}

#[test]
fn loopback_uses_captured_source_and_releases_only_the_selected_actor() -> Result<()> {
    let project = Project::new();
    let path = project.0.join("src/lib.kgr");
    fs::write(&path, EDIT)?;
    let cache = project.0.join("cache");
    let release = Engine::builder()
        .with_compile_cache_dir(&cache)
        .with_overflow_checks(false)
        .build()?;
    assert_eq!(run(release.compile_package(&project.0)?.actor()), 42);
    let engine = Engine::builder()
        .with_compile_cache_dir(&cache)
        .with_debug_server(loopback())
        .with_overflow_checks(false)
        .build()?;
    let loose = engine.compile_file(&path)?;
    let package = engine.compile_package(&project.0)?;
    let warm = engine.compile_package(&project.0)?;
    fs::write(&path, "different bytes")?;
    for program in [loose, package, warm] {
        assert!(!program.overflow_checks());
        let (actor, server) = program.debug_actor()?;

        let mut client = Client::attach(&server);
        client.breakpoint(&project.0.join("other/lib.kgr"), false);
        let reference = client.breakpoint(&path, true);

        client.request("configurationDone", json!({}));
        let worker = thread::spawn(move || run(actor));
        let stop = client.read();
        assert_eq!(stop["body"]["reason"], "breakpoint", "{stop}");
        assert_eq!(run(program.actor()), 42);
        let stack = client.request("stackTrace", json!({"threadId":1}));
        let frame = &stack["stackFrames"][0];
        assert_eq!(frame["instructionPointerReference"], reference);
        assert_eq!(frame["line"], 3);
        let captured = client.request(
            "source",
            json!({"sourceReference":frame["source"]["sourceReference"]}),
        );
        assert_eq!(captured["content"], EDIT);
        let scopes = client.request("scopes", json!({"frameId":frame["id"]}));
        let locals = &scopes["scopes"][0]["variablesReference"];
        let vars = client.request("variables", json!({"variablesReference":locals}));
        assert_eq!(vars["variables"][0]["name"], "score", "{vars}");
        assert_eq!(vars["variables"][0]["value"], "40");
        client.request(
            "setVariable",
            json!({"variablesReference":locals,"name":"score","value":"41"}),
        );
        assert_eq!(
            client.request("evaluate", json!({"expression":"score"}))["result"],
            "41"
        );
        drop(server);
        assert_eq!(worker.join().unwrap(), 43);
    }
    Ok(())
}

fn watch(program: &Program, expected: Option<i32>, result: i32) -> Result<()> {
    let mut actor = program.actor();
    let cancel = CancellationToken::default();
    let task = actor.start_entry(&cancel)?;
    let mut seen = None;
    actor.drive_observed(&mut |point| {
        if let Some(score) = point.watch(0, "score").unwrap().scalar::<i32>() {
            seen = Some(score);
        }
    })?;
    assert_eq!(seen, expected);
    assert_eq!(
        task.outcome().unwrap().result().unwrap().scalar::<i32>(),
        Some(result)
    );
    Ok(())
}

#[test]
fn sites_match_dispatch_including_closure_entries_and_utf16_columns() -> Result<()> {
    // Straight-line execution visits every instruction, including the closure,
    // but never its capture prefix or the interior words of multiword calls.
    let text = EDIT.replace("    read()", "    /* 🐈 */ read()");
    let engine = Engine::builder().with_debug_server(loopback()).build()?;
    let mut actor = engine.compile(&text)?.actor();
    let cancel = CancellationToken::default();
    let mut documents = Documents::default();
    let uri = "memory:///main.kgr";
    documents.add(uri, &text);
    let catalog = capture(documents, &actor)?;
    let column = 1 + "    /* 🐈 */ ".encode_utf16().count() as u32;
    let call = catalog.resolve(uri, 4, Some(column)).unwrap();
    assert_eq!(catalog.location(call, None).unwrap().column, column);
    let task = actor.start_entry(&cancel)?;
    let mut visited = BTreeSet::new();
    actor.drive_observed(&mut |point| {
        let site = point.site(0).unwrap();
        visited.insert(Breakpoint {
            image_id: site.image_id,
            body_index: site.body_index(),
            pc: site.pc,
        });
    })?;
    assert_eq!(
        task.outcome().unwrap().result().unwrap().scalar::<i32>(),
        Some(42)
    );
    assert_eq!(visited, catalog.sites.into_keys().collect());
    Ok(())
}

struct ClosedCatalog;

impl DebugSources for ClosedCatalog {
    fn adopt(&mut self, _: DebugSites<'_>) {
        panic!("adoption after close");
    }

    fn register(
        &mut self,
        _: Breakpoint,
        _: DebugSites<'_>,
        _: &CancellationToken,
    ) -> std::result::Result<(), Cancelled> {
        panic!("registration after close");
    }

    fn resolve(&self, _: u64, _: u32, _: &SourceBreakpoint) -> Option<usize> {
        panic!("resolution after close");
    }
}

#[test]
fn closed_endpoint_does_not_observe_the_next_adoption() -> Result<()> {
    let program = Engine::builder().build()?.compile(SOURCE)?;
    let mut actor = program.actor();
    let endpoint = actor.listen_debugger_with_sources(Default::default(), ClosedCatalog);
    endpoint.close();
    program.reload_source(&SOURCE.replace("40", "41"))?;
    assert_eq!(
        actor
            .run_entry(&CancellationToken::default())?
            .scalar::<i32>(),
        Some(43)
    );
    Ok(())
}

#[test]
fn patch_preserves_debug_policy_and_rejects_stale_sources() -> Result<()> {
    let program = Engine::builder()
        .with_debug_server(loopback())
        .with_overflow_checks(false)
        .build()?
        .compile(SOURCE)?;
    let updated = SOURCE.replace("40", "41");
    program.reload_source(&updated)?;
    assert!(!program.overflow_checks());
    watch(&program, Some(41), 43)?;
    let actor = program.actor();
    let uri = "memory:///main.kgr";
    let mut old = Documents::default();
    old.add(uri, SOURCE);
    assert!(capture(old, &actor)?.resolve(uri, 3, None).is_none());
    let mut current = Documents::default();
    current.add(uri, &updated);
    let catalog = capture(current, &actor)?;
    let site = catalog.resolve(uri, 3, None).unwrap();
    let loc = catalog.location(site, None).unwrap();
    assert_eq!(catalog.resolve(uri, 3, Some(loc.column)), Some(site));
    assert!(
        catalog
            .location(site, Some(&FrameOrigin::Synthetic))
            .is_none()
    );
    let anchor = catalog.sites[&site].as_ref().unwrap();
    let mismatched = FrameOrigin::Source {
        file: anchor.file,
        uri: uri.into(),
        fingerprint: text_fingerprint(&updated),
        span: 0..0,
    };
    assert_ne!(anchor.span, 0..0);
    assert!(catalog.location(site, Some(&mismatched)).is_none());
    assert!(!catalog.executable(Breakpoint {
        pc: usize::MAX,
        ..site
    }));
    Ok(())
}

const URI: &str = "memory:///main.kgr";

#[test]
fn publication_during_a_stop_preserves_the_frame_and_breakpoint() -> Result<()> {
    let project = Project::new();
    let path = project.0.join("src/lib.kgr");
    fs::write(&path, SOURCE)?;
    let program = Engine::builder()
        .with_debug_server(loopback())
        .build()?
        .compile_file(&path)?;
    let (mut actor, server) = program.debug_actor()?;
    let mut client = Client::attach(&server);
    let reference = client.breakpoint(&path, true);
    client.request("configurationDone", json!({}));
    let worker = thread::spawn(move || {
        let value = actor.run_entry(&CancellationToken::default()).unwrap();
        (actor, value.scalar::<i32>())
    });
    assert_eq!(client.read()["body"]["reason"], "breakpoint");
    program.reload_source(
        &SOURCE
            .replace("40", "41")
            .replace("    score +", "\n    score +"),
    )?;
    assert_eq!(run(program.actor()), 43);
    assert_eq!(client.breakpoint(&path, true), reference);
    let stack = client.request("stackTrace", json!({"threadId":1}));
    let frame = &stack["stackFrames"][0];
    assert_eq!(frame["instructionPointerReference"], reference);
    assert_eq!(frame["line"], 3);
    let id = frame["source"]["sourceReference"].as_i64().unwrap();
    assert!(id > 0);
    client.request("disconnect", json!({}));
    drop(client);
    let (_actor, value) = worker.join().unwrap();
    assert_eq!(value, Some(42));
    let mut reattached = Client::attach(&server);
    let stale = reattached.exchange("source", json!({"sourceReference":id}));
    assert_eq!(stale["success"], false);
    Ok(())
}

#[test]
fn reload_stops_in_retained_and_adopted_bodies_with_exact_sources() -> Result<()> {
    let old = include_str!("../../../tests/fixtures/sdk/debug-reload.kgr");
    let new = old.replace("40", "41").replace(
        "    2",
        "    val gain = 3;\n    val extra = 0;\n    gain + extra",
    );
    let program = Engine::builder()
        .with_debug_server(loopback())
        .build()?
        .compile(old)?;
    let (mut actor, server) = program.debug_actor()?;
    let mut client = Client::attach(&server);
    // Select the call, not the addition which runs after the call returns.
    let rules = json!({"source":{"path":URI},"breakpoints":[{"line":3,"column":13},{"line":9}]});
    let installed = client.request("setBreakpoints", rules.clone());
    let exact = &installed["breakpoints"][0]["instructionReference"];
    assert!(exact.is_string());
    assert_eq!(installed["breakpoints"][1]["verified"], false);
    client.request("configurationDone", json!({}));
    let worker = thread::spawn(move || {
        let cancel = CancellationToken::default();
        let queued = actor.start_entry(&cancel).unwrap();
        let first = actor.run_entry(&cancel).unwrap().scalar::<i32>();
        actor.drive_ready().unwrap();
        let retained = queued.outcome().unwrap().result().unwrap().scalar::<i32>();
        (first, retained, run(actor))
    });

    let (thread, first) = client.stopped_stack();
    assert_eq!(first[0]["instructionPointerReference"], *exact);
    let original = &first[0]["source"];
    let reference = original["sourceReference"].as_i64().unwrap();
    assert!(reference > 0);
    program.reload_source(&new)?;
    let history = program
        .debug
        .as_ref()
        .unwrap()
        .subscribers
        .lock()
        .unwrap()
        .upgrade()
        .unwrap();
    {
        let mut history = history.lock().unwrap();
        let hash = text_fingerprint(old);
        assert!(history.source(URI, &hash).is_some());
        history.churn_retired();
        assert!(history.source(URI, &hash).is_none());
    }
    let stopped = client.request("source", json!({"sourceReference":reference}));
    assert_eq!(stopped["content"], old);
    assert_eq!(client.request("setBreakpoints", rules), installed);
    let log = client.request(
        "setInstructionBreakpoints",
        json!({"breakpoints":[
            {"instructionReference":exact,"logMessage":"old word"}
        ]}),
    );
    assert_eq!(log["breakpoints"][0]["verified"], true);
    let rejected = client.exchange(
        "setBreakpoints",
        json!({
            "source":{"path":URI}, "breakpoints":[{"line":9,"condition":"bad()"}]
        }),
    );
    assert_eq!(rejected["success"], false);
    client.resume(thread);

    // The next drive adopts, but its previously admitted root keeps the old word.
    let output = client.read();
    assert_eq!(output["body"]["output"], "old word", "{output}");
    assert_eq!(output["body"]["source"], *original);
    let (thread, queued) = client.stopped_stack();
    assert_eq!(queued[0]["instructionPointerReference"], *exact);
    assert_eq!(queued[0]["source"], *original);
    client.resume(thread);

    // The old frame's ordinary call hits a previously pending line without a
    // client refresh. Both revisions are readable at the same stop.
    let (thread, mixed) = client.stopped_stack();
    assert_eq!(mixed[0]["line"], 9, "{mixed}");
    assert_eq!(mixed[1]["source"], *original);
    let current = &mixed[0]["source"];
    assert_eq!(current["path"], URI);
    assert_ne!(current["sourceReference"], reference);
    for (source, text) in [(original, old), (current, new.as_str())] {
        let reply = client.request(
            "source",
            json!({"source":source,"sourceReference":source["sourceReference"]}),
        );
        assert_eq!(reply["content"], text);
    }
    let mut resolve = |source: &Value| {
        let reply = client.request(
            "setBreakpoints",
            json!({"source":source,"breakpoints":[{"line":3,"column":13}]}),
        );
        assert_eq!(reply["breakpoints"][0]["verified"], true);
        let site = reply["breakpoints"][0]["instructionReference"].clone();
        // Leave only the original path rule to stop the next invocation.
        client.request("setBreakpoints", json!({"source":source,"breakpoints":[]}));
        site
    };
    assert_eq!(resolve(original), *exact);
    let new_target = resolve(current);
    assert_ne!(new_target, *exact);
    for invalid in [
        json!({"sourceReference":0}),
        json!({"sourceReference":99999}),
        json!({"sourceReference":reference,"source":current}),
        json!({"sourceReference":reference,"source":{"path":"other.kgr"}}),
    ] {
        assert_eq!(client.exchange("source", invalid)["success"], false);
    }
    client.resume(thread);

    // Only the logical rule follows the new main. No second old-word log.
    let (_, fresh) = client.stopped_stack();
    assert_eq!(fresh[0]["line"], 3);
    assert_eq!(fresh[0]["source"], *current);
    assert_eq!(fresh[0]["instructionPointerReference"], new_target);
    assert_eq!(
        client.request("source", json!({"sourceReference":reference}))["content"],
        old
    );
    drop(server);
    assert_eq!(worker.join().unwrap(), (Some(42), Some(43), 44));
    Ok(())
}

#[test]
fn targets_share_text_not_replay_or_adoption() -> Result<()> {
    let program = Engine::builder()
        .with_debug_server(loopback())
        .build()?
        .compile(SOURCE)?;
    let server = program.debug.as_ref().unwrap();
    let retired = match program.current().as_ref().unwrap() {
        SourceState::Checked(replay) => Arc::downgrade(replay),
        SourceState::Captured(_) => panic!("debug compilation requires checked source"),
    };
    assert!(server.subscribers.lock().unwrap().upgrade().is_none());
    let (_listening, target) = program.debug_target()?;
    let subscription = server.subscribers.lock().unwrap().clone();
    let (mut actor, mut catalog) = program.debug_catalog(server)?;
    assert!(Arc::ptr_eq(
        &subscription.upgrade().unwrap(),
        &catalog.history
    ));
    let old = catalog.resolve(URI, 3, None).unwrap();
    let updated = SOURCE
        .replace("40", "41")
        .replace("    score +", "\n    score +");
    program.clone().reload_source(&updated)?;
    assert!(retired.upgrade().is_none());
    for text in [SOURCE, &updated] {
        let hash = text_fingerprint(text);
        assert_eq!(catalog.source(URI, &hash).as_deref(), Some(text));
        assert!(catalog.source("main.kgr", &hash).is_none());
    }
    assert!(catalog.source(URI, &text_fingerprint(EDIT)).is_none());
    assert_eq!(catalog.resolve(URI, 3, None), Some(old));
    assert_eq!(catalog.resolve(URI, 4, None), None);
    let (_, sibling) = program.debug_catalog(server)?;
    let new = sibling.resolve(URI, 4, None).unwrap();
    assert_ne!(old.image_id, new.image_id);
    assert!(!catalog.executable(new));
    assert_eq!(
        actor
            .run_entry(&CancellationToken::default())?
            .scalar::<i32>(),
        Some(43)
    );
    catalog.adopt(catalog.collect(&actor)?);
    assert_eq!(catalog.resolve(URI, 4, None), Some(new));
    assert_eq!(catalog.location(old, None).unwrap().line, 3);
    assert_eq!(catalog.location(new, None).unwrap().line, 4);
    drop(_listening);
    catalog.adopt(catalog.collect(&actor)?);
    assert!(!catalog.executable(old));
    assert_eq!(
        catalog.source(URI, &text_fingerprint(SOURCE)).as_deref(),
        Some(SOURCE)
    );
    catalog.history.lock().unwrap().churn_retired();
    assert!(catalog.source(URI, &text_fingerprint(SOURCE)).is_none());
    drop((catalog, sibling));
    assert!(subscription.upgrade().is_some());
    drop(target);
    assert!(subscription.upgrade().is_none());
    Ok(())
}

#[test]
fn only_successful_file_edits_enter_history() -> Result<()> {
    let project = Project::new();
    let path = project.0.join("src/lib.kgr");
    fs::write(&path, SOURCE)?;
    let engine = Engine::builder().with_debug_server(loopback()).build()?;
    let program = engine.compile_package(&project.0)?;
    let (_, catalog) = program.debug_catalog(program.debug.as_ref().unwrap())?;
    // A package captures the canonical path, not necessarily the client's
    // spelling (notably the Windows extended drive prefix).
    let site = catalog.resolve(path.to_str().unwrap(), 3, None).unwrap();
    let uri = catalog.location(site, None).unwrap().path;
    assert_eq!(
        catalog.source(&uri, &text_fingerprint(SOURCE)).as_deref(),
        Some(SOURCE)
    );
    let committed = SOURCE.replace("40", "41");
    let stale = SOURCE.replace("40", "42");
    // The iterator runs after the outer edit captured its predecessor.
    let edits = std::iter::once_with(|| {
        program.reload_files([("src/lib.kgr", &committed)]).unwrap();
        ("src/lib.kgr", &stale)
    });
    assert!(matches!(
        program.reload_files(edits),
        Err(Error::UpdateConflict)
    ));
    let cancelled = CancellationToken::default();
    cancelled.cancel();
    assert!(matches!(
        program.reload_files_with_cancel([("src/lib.kgr", EDIT)], &cancelled),
        Err(Error::Cancelled)
    ));
    assert!(program.reload_files([("src/lib.kgr", "fn")]).is_err());
    assert_eq!(run(program.actor()), 43);
    let disk = SOURCE.replace("40", "44");
    fs::write(&path, &disk)?;
    program.reload_package()?;
    assert_eq!(run(program.actor()), 46);
    for text in [SOURCE, &committed, &disk] {
        assert_eq!(
            catalog.source(&uri, &text_fingerprint(text)).as_deref(),
            Some(text)
        );
    }
    for text in [&stale[..], EDIT, "fn"] {
        assert!(catalog.source(&uri, &text_fingerprint(text)).is_none());
    }
    Ok(())
}

#[test]
fn first_lookup_after_runtime_commit_waits_for_the_new_text() -> Result<()> {
    let program = Engine::builder()
        .with_debug_server(loopback())
        .build()?
        .compile(SOURCE)?;
    let server = program.debug.as_ref().unwrap();
    let (mut actor, mut catalog) = program.debug_catalog(server)?;
    let cancel = CancellationToken::default();
    let current = program.current();
    let Some(SourceState::Checked(base)) = &*current else {
        panic!("expected checked source")
    };
    let updated = SOURCE.replace("40", "41");
    let edit = base.replace(&updated, &cancel)?;
    let (update, next) = base.prepare_change(
        edit,
        program.inner.patch_base(),
        program.inner.overflow_policy(),
        &cancel,
    )?;
    let next = SourceState::checked(next);
    thread::scope(|scope| {
        server.publish(current.as_ref(), Some(&next), &cancel, || {
            program.inner.publish(update)?;
            // Force an adopter into the gap between Runtime's epoch store and
            // the SDK commit returning, without polling or sleeping.
            let (entered, ready) = mpsc::sync_channel(0);
            scope.spawn(move || {
                let task = actor.start_entry(&CancellationToken::default()).unwrap();
                assert!(matches!(
                    catalog.history.try_lock(),
                    Err(TryLockError::WouldBlock)
                ));
                entered.send(()).unwrap();
                catalog.adopt(catalog.collect(&actor).unwrap());
                let mut first = None;
                actor
                    .drive_observed(&mut |point| {
                        let site = point.site(0).unwrap();
                        first.get_or_insert(Breakpoint {
                            image_id: site.image_id,
                            body_index: site.body_index(),
                            pc: site.pc,
                        });
                    })
                    .unwrap();
                let anchor = catalog.sites[&first.unwrap()].as_ref().unwrap();
                assert_eq!(anchor.document.fingerprint, text_fingerprint(&updated));
                assert_eq!(
                    task.outcome().unwrap().result().unwrap().scalar::<i32>(),
                    Some(43)
                );
            });
            ready.recv().unwrap();
            Ok(())
        })
    })
}

#[test]
fn artifact_attachments_are_optional_and_never_replaced_from_disk() -> Result<()> {
    let project = Project::new();
    let path = project.0.join("main.kgr");
    let uri = normalize_source_name(path.to_str().unwrap()).unwrap();
    let binary = project.0.join("main.kbc");
    let cancel = CancellationToken::default();
    let engine = Engine::builder().with_debug_server(loopback()).build()?;
    let source = engine.source_session(Some("/"))?;
    let checked = source.compile_source(SourceFile::new(&uri, SOURCE))?;
    let options = ArtifactOptions {
        retain_source: true,
        ..Default::default()
    };
    let debug = export(&checked, options.debuggable())?;
    let mut attached = debug.to_bytes(&cancel)?;
    fs::write(&binary, &attached)?;
    fs::write(&path, "different bytes")?;
    let program = engine.load_file(&binary)?;
    watch(&program, Some(40), 42)?;
    let (_actor, server) = program.debug_actor()?;
    Client::attach(&server).breakpoint(&path, true);
    assert!(matches!(
        program.reload_source(SOURCE),
        Err(Error::MissingCompilationContext)
    ));
    let release = export(
        &checked,
        ArtifactOptions {
            retain_source: true,
            ..Default::default()
        },
    )?;
    watch(&engine.load_bytes(&release.to_bytes(&cancel)?)?, None, 42)?;
    // Even an exact local file is not an authorized substitute for a bad tail.
    fs::write(&path, SOURCE)?;
    *attached.last_mut().unwrap() ^= 1;
    for bytes in [attached, debug.without_source_package().to_bytes(&cancel)?] {
        let program = engine.load_bytes(&bytes)?;
        let (actor, server) = program.debug_actor()?;
        let mut client = Client::attach(&server);
        client.breakpoint(&path, false);
        let mut entry = None;
        actor.debug_sites(&cancel, |site, source, _| {
            if source.is_some_and(|s| s.uri == uri) {
                entry.get_or_insert(site);
            }
        })?;
        let site = instruction_reference(entry.unwrap());
        let reply = client.request(
            "setInstructionBreakpoints",
            json!({"breakpoints":[{"instructionReference":site}]}),
        );
        assert_eq!(reply["breakpoints"][0]["verified"], true);
        let worker = thread::spawn(move || run(actor));
        assert_eq!(client.read()["event"], "stopped");
        let stack = client.request("stackTrace", json!({"threadId":1}));
        let frame = &stack["stackFrames"][0];
        assert_eq!(frame["instructionPointerReference"], site);
        assert!(frame.get("source").is_none());
        drop(server);
        assert_eq!(worker.join().unwrap(), 42);
    }
    Ok(())
}

#[test]
fn unconfigured_and_non_loopback_servers_fail_without_affecting_siblings() -> Result<()> {
    let ordinary = Engine::builder().build()?;
    let bytes = Engine::builder()
        .with_debug_server(loopback())
        .build()?
        .export_bytes(SOURCE)?;
    let program = ordinary.load_bytes(&bytes)?;
    assert!(program.debug.is_none());
    assert!(matches!(
        program.debug_actor(),
        Err(Error::Configuration(_))
    ));
    let actor = program.actor();
    let cancelled = CancellationToken::default();
    cancelled.cancel();
    assert!(actor.debug_sites(&cancelled, |_, _, _| panic!()).is_err());
    let mut origin = false;
    actor.debug_sites(&CancellationToken::default(), |_, source, _| {
        origin |= source.is_some()
    })?;
    assert!(origin);
    watch(&program, None, 42)?;
    let denied = Engine::builder()
        .with_debug_server(([0, 0, 0, 0], 0).into())
        .build()?
        .load_bytes(&bytes)?;
    assert!(
        matches!(denied.debug_actor(), Err(Error::Io(e)) if e.kind() == ErrorKind::PermissionDenied)
    );
    assert_eq!(run(denied.actor()), 42);
    Ok(())
}
