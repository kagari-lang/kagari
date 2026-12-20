//! Mega-scale package benchmark runner for `scripts/mega_scale.py`.
//! Measures compile, cold/warm execution, KAPP emit/verify/link, and live hot-reload patches.

use kagari::{
    Engine, Error, Executable, RuntimeLimits, SharedProgram, TypedFunc,
    engine::source::{SourceSession, export},
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::artifact::verify_executable;
use kagari_package::{
    filesystem::FilesystemSources,
    project::{ProjectInputs, ProjectOptions},
};
use kagari_stdlib::portable;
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

fn run_package(
    manifest: &Path,
    use_jit: bool,
    seed: i64,
    expected: Option<i64>,
    reload_spec: Option<&Path>,
) {
    let t0 = Instant::now();
    let mut builder = Engine::builder()
        .with_stdlib()
        .with_runtime_limits(RuntimeLimits {
            max_heap_bytes: 512 * 1024 * 1024,
            ..Default::default()
        });
    if use_jit {
        builder = builder.with_jit();
    }
    let engine = builder
        .build()
        .unwrap_or_else(|e| panic!("engine build failed:\n{}", format_error(&e)));
    let shared: SharedProgram = engine
        .compile_package(manifest)
        .unwrap_or_else(|e| panic!("compile_package failed:\n{}", format_error(&e)))
        .into_shared();
    let compile_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let mut actor = shared.actor();
    let main_fn: TypedFunc<(i64,), i64> = shared
        .bind("main_checksum")
        .unwrap_or_else(|e| panic!("bind main_checksum failed: {}", format_error(&e)));
    let hot_leaf_fn: TypedFunc<(i64,), i64> = shared
        .bind("hot_leaf")
        .unwrap_or_else(|e| panic!("bind hot_leaf failed: {}", format_error(&e)));
    let save_fn: TypedFunc<(i64,), i64> = shared
        .bind("save_closure")
        .unwrap_or_else(|e| panic!("bind save_closure failed: {}", format_error(&e)));
    let call_saved_fn: TypedFunc<(), i64> = shared
        .bind("call_saved_closure")
        .unwrap_or_else(|e| panic!("bind call_saved_closure failed: {}", format_error(&e)));

    let t_cold = Instant::now();
    let cold_val = actor
        .call(main_fn, (seed,))
        .unwrap_or_else(|e| panic!("cold main_checksum failed: {e}"));
    let cold_ms = t_cold.elapsed().as_secs_f64() * 1000.0;
    if let Some(exp) = expected {
        assert_eq!(
            cold_val, exp,
            "oracle checksum mismatch: got {cold_val}, expected {exp}"
        );
    }

    let warm_iters = 10usize;
    let t_warm = Instant::now();
    for _ in 0..warm_iters {
        let v = actor
            .call(main_fn, (seed,))
            .unwrap_or_else(|e| panic!("warm main_checksum failed: {e}"));
        assert_eq!(v, cold_val);
    }
    let warm_ms = (t_warm.elapsed().as_secs_f64() * 1000.0) / warm_iters as f64;
    let jit_entries = actor.jit_entries();

    let mut reload_reports: Vec<Value> = Vec::new();
    if let Some(spec_path) = reload_spec {
        let raw = fs::read_to_string(spec_path).expect("read reload_patches.json");
        let spec: PatchSpec = from_str(&raw).expect("parse reload_patches.json");
        let root_dir = manifest.parent().expect("manifest parent dir");

        // Pin a closure before any hot reload to verify retained body + live inner call selection.
        let captured_initial = actor
            .call(save_fn, (spec.seed,))
            .unwrap_or_else(|e| panic!("save_closure failed: {e}"));
        let mut prev_checksum = cold_val;

        for patch in &spec.patches {
            let target_file = root_dir.join(&patch.file);
            let backup = fs::read_to_string(&target_file).expect("backup target before patch");
            fs::write(&target_file, &patch.content).expect("write patch content");

            let tr = Instant::now();
            let res = shared.reload_package();
            let reload_ms = tr.elapsed().as_secs_f64() * 1000.0;

            let is_ok = res.is_ok();
            assert_eq!(
                is_ok, patch.expect_ok,
                "reload `{}` expected ok={}, got {:?}",
                patch.kind, patch.expect_ok, res
            );
            if !is_ok {
                // Restore file after verifying rejected patch rolled back cleanly.
                fs::write(&target_file, &backup).expect("restore after rejected patch");
            }

            let got_check = actor
                .call(main_fn, (spec.seed,))
                .unwrap_or_else(|e| panic!("post-reload checksum failed: {e}"));
            if patch.expect_checksum_change {
                assert_ne!(
                    got_check, prev_checksum,
                    "post-reload `{}` expected checksum to change from {prev_checksum}",
                    patch.kind
                );
            } else {
                assert_eq!(
                    got_check, prev_checksum,
                    "post-reload `{}` expected checksum unchanged ({prev_checksum}), got {got_check}",
                    patch.kind
                );
            }
            prev_checksum = got_check;

            let live_leaf = actor
                .call(hot_leaf_fn, (spec.seed,))
                .unwrap_or_else(|e| panic!("post-reload hot_leaf failed: {e}"));
            let expected_closure = mix64(captured_initial, live_leaf);
            let got_closure = actor
                .call(call_saved_fn, ())
                .unwrap_or_else(|e| panic!("post-reload closure failed: {e}"));
            assert_eq!(
                got_closure, expected_closure,
                "post-reload `{}` retained closure mismatch: got {got_closure}, expected {expected_closure}",
                patch.kind
            );

            reload_reports.push(json!({
                "kind": patch.kind,
                "ok": is_ok,
                "ms": (reload_ms * 100.0).round() / 100.0,
            }));
        }
    }

    let report = json!({
        "jit": use_jit,
        "compile_ms": (compile_ms * 100.0).round() / 100.0,
        "cold_ms": (cold_ms * 1000.0).round() / 1000.0,
        "warm_ms": (warm_ms * 1000.0).round() / 1000.0,
        "checksum": cold_val,
        "jit_entries": jit_entries,
        "reloads": reload_reports,
    });
    println!("{report}");
}

fn run_kapp(manifest: &Path, kapp_out: &Path, seed: i64, expected: Option<i64>) {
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
    let emit_ms = t_emit.elapsed().as_secs_f64() * 1000.0;
    let kapp_len = bytes.len();
    drop(bytes);
    drop(artifact);
    drop(checked);
    drop(session);

    let disk_bytes = fs::read(kapp_out).expect("read KAPP");
    let t_ver = Instant::now();
    let verified = verify_executable(&disk_bytes, &[], &cancel).expect("verify KAPP");
    let verify_ms = t_ver.elapsed().as_secs_f64() * 1000.0;

    let t_link = Instant::now();
    let engine = portable::installation(Default::default(), &cancel)
        .expect("standard providers")
        .into_engine();
    let program = engine.link(verified, &cancel).expect("link KAPP");
    let link_ms = t_link.elapsed().as_secs_f64() * 1000.0;

    let t_run = Instant::now();
    let mut actor = program.runtime(Default::default());
    let main_fn = program
        .bind::<(i64,), i64>("main_checksum")
        .expect("bind main_checksum");
    let val = actor
        .call_with_cancel(main_fn, (seed,), &cancel)
        .expect("run KAPP main_checksum");
    let run_ms = t_run.elapsed().as_secs_f64() * 1000.0;

    if let Some(exp) = expected {
        assert_eq!(
            val, exp,
            "KAPP checksum mismatch: got {val}, expected {exp}"
        );
    }

    let report = json!({
        "emit_ms": (emit_ms * 100.0).round() / 100.0,
        "kapp_bytes": kapp_len,
        "kapp_mib": ((kapp_len as f64 / (1024.0 * 1024.0)) * 100.0).round() / 100.0,
        "verify_ms": (verify_ms * 100.0).round() / 100.0,
        "link_ms": (link_ms * 100.0).round() / 100.0,
        "run_ms": (run_ms * 1000.0).round() / 1000.0,
        "checksum": val,
    });
    println!("{report}");
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 3 {
        eprintln!(
            "Usage:\n  mega_scale run <manifest> [--jit] [--seed N] [--expected N] [--reload-spec <json>]\n  mega_scale kapp <manifest> <kapp_out> [--seed N] [--expected N]"
        );
        process::exit(2);
    }

    let sub = args[1].as_str();
    let mut seed = 1_234_567i64;
    let mut expected: Option<i64> = None;
    let mut use_jit = false;
    let mut reload_spec: Option<PathBuf> = None;

    let mut i = if sub == "kapp" { 4 } else { 3 };
    while i < args.len() {
        match args[i].as_str() {
            "--jit" => use_jit = true,
            "--seed" => {
                i += 1;
                seed = args[i].parse().expect("invalid --seed");
            }
            "--expected" => {
                i += 1;
                expected = Some(args[i].parse().expect("invalid --expected"));
            }
            "--reload-spec" => {
                i += 1;
                reload_spec = Some(PathBuf::from(&args[i]));
            }
            other => panic!("unknown arg: {other}"),
        }
        i += 1;
    }

    match sub {
        "run" => run_package(
            Path::new(&args[2]),
            use_jit,
            seed,
            expected,
            reload_spec.as_deref(),
        ),
        "kapp" => run_kapp(Path::new(&args[2]), Path::new(&args[3]), seed, expected),
        other => panic!("unknown subcommand: {other}"),
    }
}
