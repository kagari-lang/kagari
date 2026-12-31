use super::{Breakpoint, CancellationToken, Documents, FrameOrigin, Sources, TcpServer};
use crate::{
    Engine, Error, Program, Result, Runtime,
    engine::source::{ArtifactOptions, export},
};
use kagari_dap::instruction_reference;
use kagari_source::{source::SourceFile, source_database::normalize_source_name};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs,
    io::{BufRead, BufReader, ErrorKind, Read, Write},
    net::{SocketAddr, TcpStream},
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

const SOURCE: &str = include_str!("../../../tests/fixtures/sdk/cache-watch.kgr");
const EDIT: &str = include_str!("../../../tests/fixtures/sdk/debug-edit.kgr");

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

    fn request(&mut self, command: &str, arguments: Value) -> Value {
        self.seq += 1;
        let data = json!({"type":"request","seq":self.seq,"command":command,"arguments":arguments})
            .to_string();
        write!(
            self.input.get_mut(),
            "Content-Length: {}\r\n\r\n{data}",
            data.len()
        )
        .unwrap();
        let mut reply = self.read();
        assert_eq!(reply["request_seq"], self.seq, "{reply}");
        assert_eq!(reply["success"], true, "{reply}");
        reply["body"].take()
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
    let catalog = documents.capture(&actor)?;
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
    assert!(old.capture(&actor)?.resolve(uri, 3, None).is_none());
    let mut current = Documents::default();
    current.add(uri, &updated);
    let catalog = current.capture(&actor)?;
    let site = catalog.resolve(uri, 3, None).unwrap();
    let loc = catalog.location(site, None).unwrap();
    assert_eq!(catalog.resolve(uri, 3, Some(loc.column)), Some(site));
    assert!(
        catalog
            .location(site, Some(&FrameOrigin::Synthetic))
            .is_none()
    );
    assert!(!catalog.executable(Breakpoint {
        pc: usize::MAX,
        ..site
    }));
    Ok(())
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
        actor.debug_sites(&cancel, |site, source| {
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
    assert!(matches!(
        program.debug_actor(),
        Err(Error::Configuration(_))
    ));
    let actor = program.actor();
    let cancelled = CancellationToken::default();
    cancelled.cancel();
    assert!(actor.debug_sites(&cancelled, |_, _| panic!()).is_err());
    let mut origin = false;
    actor.debug_sites(&CancellationToken::default(), |_, source| {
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
