//! Adversarial boundary & crash-hunting torture suite.
//!
//! Each case runs in an isolated child subprocess with a hard wall-clock timeout
//! so panics, stack overflows, aborts, or exponential hangs cannot bring down
//! the campaign runner.
//!
//! Run full campaign:
//!   cargo run --release -p kagari-syntax-fuzz --features verification --example torture
//!
//! Run a filtered subset with verbose details:
//!   cargo run --release -p kagari-syntax-fuzz --features verification --example torture -- --filter arith --verbose

mod cases;
mod venom;

use kagari::{Engine, ExecutionError, JitMode, Runtime, RuntimeErrorKind as Kind};
use kagari_base::observe;
use kagari_runtime::compact::RuntimeLimits;
use serde_json::{Value, from_str, json};
use std::{
    env, fs,
    path::PathBuf,
    process::{Command, ExitCode, Stdio},
    thread,
    time::{Duration, Instant},
};

pub(crate) const DEFAULT_HEAP: usize = 128 * 1024 * 1024;
pub(crate) const TIGHT_HEAP: usize = 16 * 1024 * 1024;
pub(crate) const TINY_HEAP: usize = 8 * 1024 * 1024;
pub(crate) const MICRO_HEAP: usize = 2 * 1024 * 1024;

pub(crate) enum KbcMode {
    Mutations1000,
    GarbageAndVarintBombs,
}

pub(crate) enum CustomScenario {
    ActorTrapRecovery,
    TieredJitStorm,
    WrappingModeDivRem,
}

pub(crate) enum CaseKind {
    Source {
        expected: Expected,
        build: fn() -> String,
        max_heap_bytes: usize,
        watchdog_ms: Option<u64>,
    },
    KbcBombardment {
        build_seed: fn() -> String,
        mode: KbcMode,
    },
    Custom {
        build: fn() -> String,
        scenario: CustomScenario,
    },
}

pub(crate) struct CaseSpec {
    pub(crate) name: &'static str,
    pub(crate) category: &'static str,
    pub(crate) kind: CaseKind,
}

fn all_cases() -> Vec<&'static CaseSpec> {
    cases::CASES.iter().chain(venom::CASES.iter()).collect()
}

#[derive(Debug)]
pub(crate) enum Expected {
    Value(i64),
    /// Single-entry programs requiring native execution and a KBC round trip.
    Capacity(i64),
    Fault(Kind, &'static str),
    Reject(&'static str, &'static str),
    Probe,
}

const OVERFLOW: Expected = Expected::Fault(Kind::ScriptTrap, "integer overflow");
const DIV_ZERO: Expected = Expected::Fault(Kind::ScriptTrap, "integer division by zero");
const REM_ZERO: Expected = Expected::Fault(Kind::ScriptTrap, "integer remainder by zero");
const SHIFT: Expected = Expected::Fault(Kind::ScriptTrap, "integer shift out of range");
const STACK: Expected = Expected::Fault(Kind::StackOverflow, "");
const HEAP: Expected = Expected::Fault(
    Kind::ResourceLimitExceeded,
    "actor managed heap limit exceeded",
);
const ARRAY: Expected = Expected::Fault(
    Kind::ResourceLimitExceeded,
    "repeated array length exceeds the compact layout limit",
);
const CANCEL: Expected = Expected::Fault(Kind::Cancelled, "");

type Run = Result<String, String>;

fn check(expected: &Expected, actual: Result<i64, ExecutionError>) -> Run {
    match (expected, actual) {
        (Expected::Value(want) | Expected::Capacity(want), Ok(got)) if got == *want => {
            Ok(format!("ok({got})"))
        }
        (Expected::Fault(kind, reason), Err(err))
            if err.kind() == *kind && (reason.is_empty() || err.to_string() == *reason) =>
        {
            Ok(format!("trap({err})"))
        }
        (_, got) => Err(format!("expected {expected:?}, got {got:?}")),
    }
}

fn engine(limits: RuntimeLimits, jit: bool) -> Result<Engine, String> {
    let b = Engine::builder().with_runtime_limits(limits);
    if jit { b.with_jit(JitMode::Eager) } else { b }
        .build()
        .map_err(|err| format!("engine: {err}"))
}

fn watchdog(actor: &mut Runtime, ms: u64) {
    let wd = actor.arm_watchdog();
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(ms));
        wd.expire();
    });
}

fn run_source(
    source: &str,
    expected: &Expected,
    limits: RuntimeLimits,
    watchdog_ms: Option<u64>,
    jit: bool,
) -> Run {
    let e = engine(limits, jit)?;
    let start = Instant::now();
    let program = match e.compile(source) {
        Err(err) => {
            if let Expected::Reject(code, reason) = expected
                && let Some(diagnostic) = err
                    .diagnostics()
                    .and_then(|report| report.records().first())
                && diagnostic.code == *code
                && diagnostic.message.contains(reason)
            {
                return Ok(format!("reject({code} {})", diagnostic.message));
            }
            return Err(format!("compile: {err:?}"));
        }
        Ok(p) => p,
    };
    let compile_ms = start.elapsed().as_millis();
    if matches!(expected, Expected::Reject(..)) {
        return Err(format!("compiled, expected {expected:?}"));
    }
    let mut actor = program.actor_with_limits(limits);
    let f = program
        .bind::<(), i64>("main")
        .map_err(|err| format!("bind: {err}"))?;
    if let Some(ms) = watchdog_ms {
        watchdog(&mut actor, ms);
    }
    let now = Instant::now();
    let value = check(expected, actor.call(f, ()))?;
    let run_us = now.elapsed().as_micros();
    if let Expected::Capacity(want) = expected {
        if jit && actor.jit_entries() == 0 {
            return Err("expected native entry".into());
        }
        if !jit {
            let start = Instant::now();
            let bytes = e
                .export_app_bytes(source)
                .map_err(|err| format!("export: {err:?}"))?;
            let export_ms = start.elapsed().as_millis();
            let start = Instant::now();
            let result = load_and_run(&e, &bytes, limits);
            if result != Outcome::Value(*want) {
                return Err(format!("KBC expected {want}, got {result:?}"));
            }
            return Ok(format!(
                "{value} (build={compile_ms}ms run={run_us}us export={export_ms}ms KBC={}B load+run={}us)",
                bytes.len(),
                start.elapsed().as_micros()
            ));
        }
    }
    Ok(format!(
        "{value}{} (build={compile_ms}ms run={run_us}us entries={})",
        if jit && actor.jit_entries() == 0 {
            " [fallback]"
        } else {
            ""
        },
        actor.jit_entries()
    ))
}

fn next_rng(state: &mut u64) -> u64 {
    let mut x = *state;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    *state = x;
    x
}

fn build_kbc_payloads(seed: &[u8], mode: &KbcMode) -> Vec<Vec<u8>> {
    let mut payloads = Vec::new();
    match mode {
        KbcMode::Mutations1000 => {
            // Systematic truncations across header, directory, tables, and code.
            for &len in &[0usize, 1, 3, 4, 8, 12, 16, 24, 32, 48, 64, 96, 128] {
                if len < seed.len() {
                    payloads.push(seed[..len].to_vec());
                }
            }
            if seed.len() > 2 {
                payloads.push(seed[..seed.len() / 2].to_vec());
                payloads.push(seed[..seed.len() - 1].to_vec());
            }
            // Deterministic bit-flips, byte overwrites, and varint-bomb patches.
            let mut rng = 0x9E37_79B9_7F4A_7C15u64;
            for i in 0..985usize {
                let mut mutated = seed.to_vec();
                let kind = i % 5;
                match kind {
                    0 => {
                        let idx = (next_rng(&mut rng) as usize) % mutated.len();
                        mutated[idx] ^= 1u8 << ((next_rng(&mut rng) as usize) % 8);
                    }
                    1 => {
                        let idx = (next_rng(&mut rng) as usize) % mutated.len();
                        mutated[idx] = 0xFF;
                    }
                    2 => {
                        let idx = (next_rng(&mut rng) as usize) % mutated.len();
                        let end = (idx + 5).min(mutated.len());
                        for b in &mut mutated[idx..end] {
                            *b = 0xFF;
                        }
                    }
                    3 => {
                        let idx = (next_rng(&mut rng) as usize) % mutated.len();
                        let end = (idx + 8).min(mutated.len());
                        mutated[idx..end].fill(0x00);
                    }
                    _ => {
                        let flips = 2 + ((next_rng(&mut rng) as usize) % 6);
                        for _ in 0..flips {
                            let idx = (next_rng(&mut rng) as usize) % mutated.len();
                            mutated[idx] = (next_rng(&mut rng) & 0xFF) as u8;
                        }
                    }
                }
                payloads.push(mutated);
            }
        }
        KbcMode::GarbageAndVarintBombs => {
            payloads.push(Vec::new());
            payloads.push(vec![0x00; 64]);
            payloads.push(vec![0xFF; 256]);
            payloads.push(vec![0x80; 256]);
            let hdr_len = seed.len().min(16);
            let header = &seed[..hdr_len];
            for &fill in &[0x00u8, 0x7F, 0x80, 0xFF] {
                let mut buf = header.to_vec();
                buf.resize(512, fill);
                payloads.push(buf);
            }
            // Valid header + fake massive u32/u64 length prefixes
            let mut fake_len = header.to_vec();
            for _ in 0..64 {
                fake_len.extend_from_slice(&u32::MAX.to_le_bytes());
            }
            payloads.push(fake_len);
            // Trailing garbage appended to valid KBC
            let mut trailing = seed.to_vec();
            trailing.extend_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF, 0xFF, 0xFF]);
            payloads.push(trailing);
            // Duplicated valid KBC concatenated
            let mut doubled = seed.to_vec();
            doubled.extend_from_slice(seed);
            payloads.push(doubled);
        }
    }
    payloads
}

#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Rejected,
    Bind(String),
    Value(i64),
    Fault(Kind, String),
}

fn load_and_run(engine: &Engine, bytes: &[u8], limits: RuntimeLimits) -> Outcome {
    let Ok(program) = engine.load_bytes(bytes) else {
        return Outcome::Rejected;
    };
    let main = match program.bind::<(), i64>("main") {
        Ok(f) => f,
        Err(err) => return Outcome::Bind(err.to_string()),
    };
    let mut actor = program.actor_with_limits(limits);
    watchdog(&mut actor, 100);
    match actor.call(main, ()) {
        Ok(v) => Outcome::Value(v),
        Err(e) => Outcome::Fault(e.kind(), e.to_string()),
    }
}

fn bombard(source: &str, mode: &KbcMode, limits: RuntimeLimits) -> Run {
    let vm = engine(limits, false)?;
    let jit = engine(limits, true)?;
    let seed = vm
        .export_app_bytes(source)
        .map_err(|e| format!("seed: {e:?}"))?;
    for engine in [&vm, &jit] {
        let result = load_and_run(engine, &seed, limits);
        if result != Outcome::Value(62) {
            return Err(format!("seed expected 62, got {result:?}"));
        }
    }
    let blobs = build_kbc_payloads(&seed, mode);
    let mut rejected = 0;
    for (i, bytes) in blobs.iter().enumerate() {
        let a = load_and_run(&vm, bytes, limits);
        let b = load_and_run(&jit, bytes, limits);
        if a != b
            || ((matches!(mode, KbcMode::GarbageAndVarintBombs) || bytes.len() < seed.len())
                && a != Outcome::Rejected)
        {
            return Err(format!("blob {i}: VM {a:?}, JIT {b:?}"));
        }
        rejected += usize::from(a == Outcome::Rejected);
    }
    Ok(format!("{} blobs, {rejected} rejected", blobs.len()))
}

fn recovery(engine: Engine, source: &str, limits: RuntimeLimits) -> Run {
    let program = engine
        .compile(source)
        .map_err(|e| format!("compile: {e:?}"))?;
    let mut actor = program.actor_with_limits(limits);
    let trap = program
        .bind::<(i64,), i64>("trigger_trap")
        .map_err(|e| e.to_string())?;
    let health = program
        .bind::<(i64,), i64>("health_check")
        .map_err(|e| e.to_string())?;
    for (index, expected) in [OVERFLOW, DIV_ZERO, STACK, ARRAY, HEAP, CANCEL]
        .iter()
        .enumerate()
    {
        if matches!(expected, Expected::Fault(Kind::Cancelled, _)) {
            watchdog(&mut actor, 60);
        }
        let n = index as i64;
        check(expected, actor.call(trap, (n,)))?;
        check(
            &Expected::Value(80 * (n + 1) + 1560),
            actor.call(health, (n + 1,)),
        )?;
    }
    Ok(format!(
        "6 traps and recoveries, entries={}",
        actor.jit_entries()
    ))
}

fn tiered(source: &str, limits: RuntimeLimits) -> Run {
    let vm = engine(limits, false)?
        .compile(source)
        .map_err(|e| format!("VM compile: {e:?}"))?;
    let jit = Engine::builder()
        .with_jit(JitMode::Tiered)
        .with_runtime_limits(limits)
        .build()
        .and_then(|e| e.compile(source))
        .map_err(|e| format!("tiered compile: {e:?}"))?;
    let mut a = vm.actor_with_limits(limits);
    let mut b = jit.actor_with_limits(limits);
    let f = vm.bind::<(i64,), i64>("work").map_err(|e| e.to_string())?;
    let g = jit.bind::<(i64,), i64>("work").map_err(|e| e.to_string())?;
    let start = Instant::now();
    for seed in 1i64.. {
        let expected = Expected::Value(seed + 870 + 61 * (seed % 7));
        check(&expected, a.call(f, (seed,)))?;
        check(&expected, b.call(g, (seed,)))?;
        if seed >= 400 {
            if b.jit_entries() > 0 {
                return Ok(format!("{seed} rounds, entries={}", b.jit_entries()));
            }
            if start.elapsed() > Duration::from_secs(10) {
                return Err("no tier-up".into());
            }
            thread::yield_now();
        }
    }
    unreachable!()
}

fn wrapping(source: &str, jit: bool, limits: RuntimeLimits) -> Run {
    let b = Engine::builder()
        .with_runtime_limits(limits)
        .with_overflow_checks(false);
    let p = if jit { b.with_jit(JitMode::Eager) } else { b }
        .build()
        .and_then(|e| e.compile(source))
        .map_err(|e| format!("compile: {e:?}"))?;
    let mut actor = p.actor_with_limits(limits);
    for (name, expected) in [
        ("wrap_ops", Expected::Value(0)),
        ("min_div", OVERFLOW),
        ("min_rem", OVERFLOW),
    ] {
        let f = p.bind::<(), i64>(name).map_err(|e| e.to_string())?;
        check(&expected, actor.call(f, ()))?;
    }
    Ok(format!(
        "wrapping and div/rem, entries={}",
        actor.jit_entries()
    ))
}

fn run(spec: &CaseSpec) -> Run {
    let limits = |max_heap_bytes| RuntimeLimits {
        max_heap_bytes,
        ..RuntimeLimits::default()
    };
    match &spec.kind {
        CaseKind::Source {
            build,
            expected,
            max_heap_bytes,
            watchdog_ms,
        } => {
            let s = build();
            let limits = limits(*max_heap_bytes);
            if matches!(expected, Expected::Probe) {
                let e = engine(limits, false)?;
                return Ok(match e.compile(&s) {
                    Err(err) => format!("compile: {err:?}"),
                    Ok(_) => "compiled".into(),
                });
            }
            let vm = run_source(&s, expected, limits, *watchdog_ms, false)
                .map_err(|e| format!("VM: {e}"))?;
            let jit = run_source(&s, expected, limits, *watchdog_ms, true)
                .map_err(|e| format!("JIT: {e}"))?;
            Ok(format!("VM {vm}, JIT {jit}"))
        }
        CaseKind::KbcBombardment { build_seed, mode } => {
            bombard(&build_seed(), mode, limits(TIGHT_HEAP))
        }
        CaseKind::Custom { build, scenario } => {
            let s = build();
            let limits = limits(TINY_HEAP);
            match scenario {
                CustomScenario::ActorTrapRecovery => {
                    let vm = recovery(engine(limits, false)?, &s, limits)?;
                    let jit = recovery(engine(limits, true)?, &s, limits)?;
                    let tiered = recovery(
                        Engine::builder()
                            .with_jit(JitMode::Tiered)
                            .with_runtime_limits(limits)
                            .build()
                            .map_err(|e| e.to_string())?,
                        &s,
                        limits,
                    )?;
                    Ok(format!("VM {vm}, JIT {jit}, tiered {tiered}"))
                }
                CustomScenario::TieredJitStorm => tiered(&s, limits),
                CustomScenario::WrappingModeDivRem => Ok(format!(
                    "VM {}, JIT {}",
                    wrapping(&s, false, limits)?,
                    wrapping(&s, true, limits)?
                )),
            }
        }
    }
}

fn probe(spec: &CaseSpec) -> bool {
    matches!(
        spec.kind,
        CaseKind::Source {
            expected: Expected::Probe,
            ..
        }
    )
}

fn run_single_case(name: &str) -> ExitCode {
    let _recording = observe::start();
    let Some(spec) = all_cases().into_iter().find(|s| s.name == name) else {
        return ExitCode::from(2);
    };
    let (status, mut detail, exit) = match run(spec) {
        Ok(detail) => (
            if probe(spec) { "PROBE" } else { "PASS" },
            detail,
            ExitCode::SUCCESS,
        ),
        Err(detail) => ("FAIL", detail, ExitCode::from(3)),
    };
    detail.truncate(detail.floor_char_boundary(700));
    println!("{}", json!({"case":name,"status":status,"detail":detail}));
    exit
}

fn save_repro(spec: &CaseSpec) {
    let dir = PathBuf::from("target/torture-failures");
    let _ = fs::create_dir_all(&dir);
    let content = match &spec.kind {
        CaseKind::Source { build, .. } | CaseKind::Custom { build, .. } => build(),
        CaseKind::KbcBombardment { build_seed, .. } => build_seed(),
    };
    let _ = fs::write(dir.join(format!("{}.kgr", spec.name)), content);
}

fn run_orchestrator(timeout_secs: u64, filter: Option<&str>, verbose: bool) -> ExitCode {
    let exe = env::current_exe().expect("current_exe");
    let timeout = Duration::from_secs(timeout_secs);
    let mut failed = 0;
    let mut passed = 0;
    let mut probes = 0;
    for spec in all_cases() {
        if let Some(f) = filter
            && !spec.name.contains(f)
            && !spec.category.contains(f)
        {
            continue;
        }
        let started = Instant::now();
        let mut child = Command::new(&exe)
            .args(["--case", spec.name])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn torture worker");

        let timed_out = loop {
            if child.try_wait().expect("try_wait").is_some() {
                break false;
            }
            if started.elapsed() >= timeout {
                let _ = child.kill();
                break true;
            }
            thread::sleep(Duration::from_millis(25));
        };

        let output = child.wait_with_output().expect("wait_with_output");
        let wall_ms = started.elapsed().as_millis();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);

        let report = from_str::<Value>(&stdout).unwrap_or(Value::Null);
        let detail = report["detail"].as_str().unwrap_or_default();
        let expected = if probe(spec) { "PROBE" } else { "PASS" };
        let valid = report["case"] == spec.name && !detail.is_empty();
        let status = if timed_out {
            "TIMEOUT"
        } else if !output.status.success() {
            if output.status.code() == Some(3) && valid && report["status"] == "FAIL" {
                "FAIL"
            } else {
                "CRASH"
            }
        } else if !valid || report["status"] != expected {
            "INVALID"
        } else {
            expected
        };
        let ok = status == expected;
        if !ok {
            failed += 1;
            save_repro(spec);
        } else if probe(spec) {
            probes += 1;
        } else {
            passed += 1;
        }
        let message = if !detail.is_empty() {
            detail
        } else {
            stderr.trim()
        };
        let limit = if verbose || !ok { 700 } else { 112 };
        println!(
            "{:<38} {status:<8} {wall_ms:>6}ms {}",
            spec.name,
            &message[..message.floor_char_boundary(limit.min(message.len()))]
        );
    }
    println!("Summary: passed={passed}, probes={probes}, failed={failed}");
    if failed > 0 || passed + probes == 0 {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn main() -> ExitCode {
    let mut single_case: Option<String> = None;
    let mut filter: Option<String> = None;
    // Eager JIT installation of the 40k body alone can exceed 15 seconds.
    let mut timeout_secs = 60u64;
    let mut verbose = false;
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--case" => single_case = args.next(),
            "--filter" => filter = args.next(),
            "--verbose" => verbose = true,
            "--timeout" => {
                timeout_secs = args
                    .next()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(timeout_secs);
            }
            other => {
                eprintln!("unknown arg: {other}");
                return ExitCode::from(2);
            }
        }
    }
    if let Some(name) = single_case {
        run_single_case(&name)
    } else {
        run_orchestrator(timeout_secs, filter.as_deref(), verbose)
    }
}
