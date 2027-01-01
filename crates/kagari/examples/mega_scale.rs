//! Mega-scale package benchmark runner for `scripts/mega_scale.py`.
//! Measures compile, cold/warm execution, KAPP emit/verify/link, and live hot-reload patches.

use kagari::{
    Engine, Error, Program, Runtime, RuntimeLimits, TypedFunc,
    engine::source::{SourceSession, export},
    error::EmbeddingError,
};
#[cfg(feature = "jit")]
use kagari::{JitMode, engine::with_jit};
use kagari_base::{cancellation::CancellationToken, observe};
use kagari_bytecode::artifact::{AdmissionMode, admit};
use kagari_package::{
    filesystem::FilesystemSources,
    project::{ProjectInputs, ProjectOptions},
};
use kagari_stdlib::{portable, selection::Selection};
use serde::Deserialize;
use serde_json::{Value, from_str, json};
use std::{
    env,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    process,
    time::Instant,
};

#[derive(Deserialize)]
struct PatchSpec {
    seed: i64,
    patches: Vec<PatchItem>,
}

#[derive(Deserialize)]
struct PatchItem {
    kind: String,
    file: String,
    content: String,
    expect_ok: bool,
    expect_checksum_change: bool,
}

fn mix64(a: i64, b: i64) -> i64 {
    let x = (a & 0x7fff_ffff) ^ ((b & 0x0fff_ffff) << 3);
    (x ^ (x >> 11)) & 0x7fff_ffff
}

fn format_error(err: &Error) -> String {
    let Some(report) = err.diagnostics() else {
        return format!("{err}");
    };
    let mut out = String::new();
    for rec in report.records() {
        let mut loc = String::new();
        if let Some(span) = rec.span
            && let Some(src) = report.source(span)
        {
            let text = src.text();
            let offset = span.range.start.min(text.len());
            let prefix = &text[..offset];
            let line = prefix.bytes().filter(|&b| b == b'\n').count() + 1;
            let col = offset - prefix.rfind('\n').map_or(0, |p| p + 1) + 1;
            let _ = write!(loc, " at {}:{line}:{col}", src.name());
        }
        let _ = writeln!(out, "error[{}]{loc}: {}", rec.code, rec.message);
    }
    if out.is_empty() {
        format!("{err}")
    } else {
        out
    }
}

fn emit_kapp(manifest: &Path, kapp_out: &Path) -> (f64, usize) {
    let root_dir = manifest.parent().expect("manifest parent dir");
    let cancel = CancellationToken::default();

    let t_emit = Instant::now();
    let sources = FilesystemSources::new(root_dir).expect("approved source directory");
    let project = ProjectInputs::load(&sources, "", &ProjectOptions::default(), &cancel)
        .expect("project inputs");
    let session = SourceSession::standard(None, &cancel).expect("standard source session");
    let program_input = project.programs().values().next().expect("package program");
    let checked = session
        .compile_package(program_input, &cancel)
        .expect("checked package");
    let artifact = export(&checked, Default::default()).expect("export artifact");
    let bytes = artifact
        .to_application_bytes(&cancel)
        .expect("serialize KAPP bytes");
    fs::write(kapp_out, &bytes).expect("write KAPP");
    (ms(t_emit), bytes.len())
}

#[derive(Default)]
struct Options {
    seed: i64,
    expected: Option<i64>,
    reload: Option<PathBuf>,
    files: bool,
    jit: bool,
    entries: bool,
    broad: bool,
    deps: Vec<PathBuf>,
}

fn ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.0
}

type Entry = TypedFunc<(i64,), i64>;

struct Reading {
    value: i64,
    ms: f64,
    jit_entries: u64,
    transfers: Option<Value>,
}

fn call(actor: &mut Runtime, entry: Entry, opts: &Options, name: &'static str) -> Reading {
    let _stage = observe::span(name);
    if opts.entries {
        actor.start_backend_observation();
    }
    let before = actor.jit_entries();
    let start = Instant::now();
    let value = actor
        .call(entry, (opts.seed,))
        .expect("call benchmark entry");
    let elapsed = ms(start);
    let transfers = actor.take_backend_observation().map(
        |counts| json!({"interpreted": counts.interpreted, "jit": counts.jit, "aot": counts.aot}),
    );
    Reading {
        value,
        ms: elapsed,
        jit_entries: actor.jit_entries() - before,
        transfers,
    }
}

struct Entries {
    checksum: Entry,
    broad: Option<Entry>,
}

impl Entries {
    fn measure(&self, actor: &mut Runtime, opts: &Options) -> (Reading, Option<Reading>) {
        let first = call(actor, self.checksum, opts, "sdk.next_call");
        let broad = self
            .broad
            .map(|entry| call(actor, entry, opts, "host.broad"));
        (first, broad)
    }
}

// The SDK file route consumes supplied edits only. The original package
// control rereads a mutable project, including its dependency closure.
fn apply(program: &Program, root: &Path, patch: &PatchItem, files: bool) -> (f64, Option<String>) {
    let target = root.join(&patch.file);
    let backup = if files {
        None
    } else {
        let original = (!patch.expect_ok).then(|| fs::read(&target).expect("backup"));
        fs::write(&target, &patch.content).expect("write patch");
        original
    };
    let before = program.patch_predecessor().expect("patch support");
    let stage = observe::span(match patch.kind.as_str() {
        "fanout_l0" => "sdk.fanout",
        "additive_decl" => "sdk.addition",
        "invalid_rollback" => "sdk.rejection",
        "restore_fanout" => "sdk.recovery",
        _ => "sdk.leaf",
    });
    let start = Instant::now();
    let result = if files {
        program.reload_files([(&patch.file, &patch.content)])
    } else {
        program.reload_package()
    };
    let elapsed = ms(start);
    drop(stage);
    if let Some(backup) = backup {
        fs::write(target, backup).expect("restore rejected patch");
    }
    if !patch.expect_ok {
        let error = result.expect_err("expected incompatible declaration");
        assert!(
            matches!(&error, Error::Preparation(e)
                if matches!(&**e, EmbeddingError::Source {message}
                    if message.starts_with("changed installed source declaration")
                       && message.contains("leaf_salt"))),
            "{error:?}"
        );
        assert_eq!(program.patch_predecessor(), Some(before));
        (elapsed, Some(format_error(&error)))
    } else {
        result.unwrap_or_else(|e| panic!("{}: {}", patch.kind, format_error(&e)));
        assert_ne!(
            program.patch_predecessor().expect("published patch"),
            before
        );
        (elapsed, None)
    }
}

fn reloads(
    program: &Program,
    actor: &mut Runtime,
    entries: &Entries,
    manifest: &Path,
    opts: &Options,
    initial: (i64, Option<i64>),
) -> (Vec<Value>, Option<Value>) {
    let Some(path) = &opts.reload else {
        return (Vec::new(), None);
    };
    let raw = fs::read_to_string(path).expect("read reload_patches.json");
    let spec: PatchSpec = from_str(&raw).expect("parse reload_patches.json");
    assert_eq!(opts.seed, spec.seed);
    let root = manifest.parent().expect("manifest directory");
    let hot_leaf = program.bind::<(i64,), i64>("hot_leaf").unwrap();
    let save = program.bind::<(i64,), i64>("save_closure").unwrap();
    let saved = program.bind::<(), i64>("call_saved_closure").unwrap();
    let captured = actor.call(save, (spec.seed,)).expect("save_closure");
    let check_saved = |actor: &mut Runtime| {
        let live = actor.call(hot_leaf, (spec.seed,)).expect("hot_leaf");
        let got = actor.call(saved, ()).expect("call_saved_closure");
        assert_eq!(got, mix64(captured, live), "retained closure");
        got
    };

    // The added declaration has no callers in either checksum. Bind it after
    // publication and keep using that handle across rejection and recovery.
    let mut added = None;
    let check_added = |actor: &mut Runtime, entry: Option<Entry>| {
        if let Some(entry) = entry {
            let got = actor.call(entry, (spec.seed,)).expect("call added_helper");
            assert_eq!(got, mix64(spec.seed, 777));
        }
    };
    let mut previous = initial;
    let mut restore = None;
    let mut reports = Vec::new();
    for patch in &spec.patches {
        if patch.kind == "fanout_l0" {
            // Reverting only this body after rejection recreates the last
            // leaf result. The intervening declaration has no callers.
            let reverse = PatchItem {
                kind: "restore_fanout".into(),
                file: patch.file.clone(),
                content: fs::read_to_string(root.join(&patch.file)).expect("original fanout"),
                expect_ok: true,
                expect_checksum_change: true,
            };
            restore = Some((reverse, previous));
        }
        let (elapsed, diagnostic) = apply(program, root, patch, opts.files);
        let (next, broad) = entries.measure(actor, opts);
        let values = (next.value, broad.as_ref().map(|r| r.value));
        assert_eq!(
            values.0 != previous.0,
            patch.expect_checksum_change,
            "{}",
            patch.kind
        );
        if !patch.expect_checksum_change {
            assert_eq!(values, previous, "{}", patch.kind);
        }
        if patch.kind == "additive_decl" {
            let module = patch
                .file
                .strip_prefix("src/")
                .and_then(|path| path.strip_suffix(".kgr"))
                .expect("generated module path")
                .replace('/', "::");
            added = Some(
                program
                    .bind::<(i64,), i64>(&format!("{module}::added_helper"))
                    .expect("new public function"),
            );
        }
        check_added(actor, added);
        previous = values;
        let retained = check_saved(actor);
        reports.push(json!({
            "kind": patch.kind, "ok": diagnostic.is_none(), "diagnostic": diagnostic,
            "ms": elapsed, "call_ms": next.ms, "checksum": next.value, "retained": retained,
            "jit_entries": next.jit_entries, "transfers": next.transfers,
            "broad": values.1, "broad_ms": broad.as_ref().map(|r| r.ms),
            "broad_jit_entries": broad.as_ref().map(|r| r.jit_entries),
            "broad_transfers": broad.and_then(|r| r.transfers),
        }));
    }

    let recovery = restore.map(|(reverse, expected)| {
        let (elapsed, _) = apply(program, root, &reverse, opts.files);
        let (next, broad) = entries.measure(actor, opts);
        let values = (next.value, broad.as_ref().map(|r| r.value));
        assert_eq!(values, expected, "operation after rejection");
        check_added(actor, added);
        let retained = check_saved(actor);
        json!({
            "kind": reverse.kind, "ms": elapsed, "call_ms": next.ms,
            "checksum": values.0, "broad": values.1, "retained": retained,
            "broad_ms": broad.as_ref().map(|r| r.ms),
            "transfers": next.transfers, "broad_transfers": broad.and_then(|r| r.transfers),
        })
    });
    (reports, recovery)
}

fn run_package(manifest: &Path, opts: &Options) -> Value {
    let setup = observe::span("host.providers");
    let start = Instant::now();
    let builder = Engine::builder()
        .with_stdlib()
        .with_runtime_limits(RuntimeLimits {
            max_heap_bytes: 512 * 1024 * 1024,
            ..Default::default()
        });
    #[cfg(feature = "jit")]
    let builder = if opts.jit {
        builder.with_jit(JitMode::Eager)
    } else {
        builder
    };
    let engine = builder
        .build()
        .unwrap_or_else(|e| panic!("engine build failed:\n{}", format_error(&e)));
    let providers_ms = ms(start);
    drop(setup);
    let compile = observe::span("sdk.compile");
    let program = engine
        .compile_package(manifest)
        .unwrap_or_else(|e| panic!("compile_package failed:\n{}", format_error(&e)));
    let compile_ms = ms(start);
    drop(compile);

    let mut actor = program.actor();
    let entries = Entries {
        checksum: program.bind("main_checksum").expect("bind main_checksum"),
        broad: opts
            .broad
            .then(|| program.bind("broad_trace").expect("bind broad_trace")),
    };
    let cold = call(&mut actor, entries.checksum, opts, "host.call");
    if let Some(expected) = opts.expected {
        assert_eq!(cold.value, expected, "source checksum");
    }
    let warm_iters = 10;
    let warm = Instant::now();
    for _ in 0..warm_iters {
        let v = actor
            .call(entries.checksum, (opts.seed,))
            .expect("warm main_checksum");
        assert_eq!(v, cold.value);
    }
    let warm_ms = ms(warm) / f64::from(warm_iters);
    let jit_entries = actor.jit_entries();
    let broad = entries
        .broad
        .map(|entry| call(&mut actor, entry, opts, "host.broad"));
    let initial = (cold.value, broad.as_ref().map(|r| r.value));
    let (reloads, recovery) = reloads(&program, &mut actor, &entries, manifest, opts, initial);

    json!({
        "jit": opts.jit, "compile_ms": compile_ms, "providers_ms": providers_ms,
        "cold_ms": cold.ms, "warm_ms": warm_ms, "checksum": cold.value,
        "jit_entries": jit_entries, "cold_jit_entries": cold.jit_entries,
        "transfers": cold.transfers, "broad": initial.1, "broad_ms": broad.as_ref().map(|r| r.ms),
        "broad_jit_entries": broad.as_ref().map(|r| r.jit_entries),
        "broad_transfers": broad.and_then(|r| r.transfers),
        "files": opts.files, "reloads": reloads, "recovery": recovery,
    })
}

// This route takes only an executable graph. The combined control calls it
// after export, with all compiler and project handles already dropped.
fn run_artifact(path: &Path, opts: &Options) -> Value {
    let cancel = CancellationToken::default();
    let read = observe::span("host.read");
    let start = Instant::now();
    let disk = fs::read(path).expect("read executable");
    let deps: Vec<_> = opts
        .deps
        .iter()
        .map(|p| fs::read(p).expect("read companion"))
        .collect();
    let inputs: Vec<_> = deps.iter().map(Vec::as_slice).collect();
    let bytes = disk.len() + inputs.iter().map(|b| b.len()).sum::<usize>();
    let read_ms = ms(start);
    drop(read);
    let stage = observe::span("host.verify");
    let verify = Instant::now();
    let verified =
        admit(&disk, &inputs, AdmissionMode::Execution, &cancel).expect("verify executable");
    let verify_ms = ms(verify);
    drop(stage);
    drop(deps);
    drop(disk);
    let graph = verified.program();
    let modules = graph.modules.len();
    let functions = graph.functions.len();
    let words = graph.functions.iter().map(|f| f.words.len()).sum::<usize>();
    let generic_bodies = graph
        .functions
        .iter()
        .filter(|f| !f.identity.arguments.is_empty())
        .count();

    let stage = observe::span("host.providers");
    let providers = Instant::now();
    let engine = portable::install(Selection::standard(), Default::default(), &cancel)
        .expect("standard providers")
        .into_engine();
    #[cfg(feature = "jit")]
    let engine = if opts.jit {
        with_jit(engine, JitMode::Eager).expect("initialize JIT")
    } else {
        engine
    };
    let providers_ms = ms(providers);
    drop(stage);
    let stage = observe::span("host.link");
    let link = Instant::now();
    let program = engine.link(verified, &cancel).expect("link executable");
    let link_ms = ms(link);
    drop(stage);
    let stage = observe::span("host.bind");
    let bind = Instant::now();
    let mut actor = program.runtime(Default::default());
    let main = program
        .bind::<(i64,), i64>("main_checksum")
        .expect("bind main_checksum");
    let bind_ms = ms(bind);
    drop(stage);
    let cold = call(&mut actor, main, opts, "host.call");
    let first_ms = ms(start);
    if let Some(expected) = opts.expected {
        assert_eq!(cold.value, expected, "artifact checksum");
    }
    let broad = opts.broad.then(|| {
        let entry = program
            .bind::<(i64,), i64>("broad_trace")
            .expect("bind broad_trace");
        call(&mut actor, entry, opts, "host.broad")
    });
    json!({
        "bytes": bytes, "modules": modules, "functions": functions,
        "generic_bodies": generic_bodies, "words": words,
        "read_ms": read_ms, "verify_ms": verify_ms, "providers_ms": providers_ms,
        "link_ms": link_ms, "bind_ms": bind_ms, "run_ms": cold.ms, "first_ms": first_ms,
        "checksum": cold.value, "jit": opts.jit, "jit_entries": cold.jit_entries,
        "transfers": cold.transfers, "broad": broad.as_ref().map(|r| r.value),
        "broad_ms": broad.as_ref().map(|r| r.ms),
        "broad_jit_entries": broad.as_ref().map(|r| r.jit_entries),
        "broad_transfers": broad.and_then(|r| r.transfers),
    })
}

fn main() {
    let _observation = observe::start();
    let _total = observe::span("host.total");
    let mut args = env::args().skip(1);
    let sub = args.next().unwrap_or_default();
    let Some(path) = args.next() else {
        eprintln!(
            "Usage: mega_scale (run MANIFEST [--reload-spec FILE [--files]] | kapp MANIFEST OUT | artifact PATH [--dep KBC]...) [--jit] [--entries] [--broad] [--seed N] [--expected N]"
        );
        process::exit(2);
    };
    let out = (sub == "kapp").then(|| args.next().expect("missing output"));
    let mut opts = Options {
        seed: 1_234_567,
        ..Options::default()
    };
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--jit" => opts.jit = true,
            "--entries" => opts.entries = true,
            "--broad" => opts.broad = true,
            "--files" => opts.files = true,
            "--seed" => {
                opts.seed = args
                    .next()
                    .expect("missing seed")
                    .parse()
                    .expect("invalid seed")
            }
            "--expected" => {
                opts.expected = Some(
                    args.next()
                        .expect("missing checksum")
                        .parse()
                        .expect("invalid checksum"),
                )
            }
            "--reload-spec" => opts.reload = Some(args.next().expect("missing spec").into()),
            "--dep" => opts
                .deps
                .push(args.next().expect("missing companion").into()),
            other => panic!("unknown arg: {other}"),
        }
    }
    assert!(
        !opts.jit || cfg!(feature = "jit"),
        "build with the jit feature"
    );
    assert!(opts.deps.is_empty() || sub == "artifact");
    assert!(opts.reload.is_none() || sub == "run");
    assert!(!opts.files || opts.reload.is_some());
    let path = Path::new(&path);
    let report = match sub.as_str() {
        "run" => run_package(path, &opts),
        "artifact" => run_artifact(path, &opts),
        "kapp" => {
            let out = Path::new(out.as_ref().unwrap());
            let (emit_ms, len) = emit_kapp(path, out);
            let mut row = run_artifact(out, &opts);
            row["emit_ms"] = json!(emit_ms);
            row["kapp_bytes"] = json!(len);
            row["kapp_mib"] = json!(len as f64 / (1024.0 * 1024.0));
            row
        }
        other => panic!("unknown subcommand: {other}"),
    };
    println!("{report}");
}
