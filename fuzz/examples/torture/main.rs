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

use kagari::{Engine, Error, Executable, Program};
use kagari_runtime::compact::RuntimeLimits;
use serde_json::{Value, from_str, json};
use std::{
    env,
    fmt::Debug,
    fs,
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

fn short_err(err: &impl Debug) -> String {
    let raw = format!("{err:?}");
    let one_line = raw.replace('\n', " ");
    if one_line.len() > 700 {
        format!("{}...", &one_line[..697])
    } else {
        one_line
    }
}

fn run_actor_main(
    program: &Program,
    limits: RuntimeLimits,
    watchdog_ms: Option<u64>,
) -> Result<i64, Error> {
    let mut actor = program.actor_with_limits(limits);
    let _timer = watchdog_ms.map(|ms| {
        let wd = actor.arm_watchdog();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(ms));
            wd.expire();
        })
    });
    let f = program.bind::<(), i64>("main")?;
    Ok(actor.call(f, ())?)
}

fn run_source_case(
    spec: &CaseSpec,
    build: fn() -> String,
    max_heap_bytes: usize,
    watchdog_ms: Option<u64>,
) -> ExitCode {
    let source = build();
    let limits = RuntimeLimits {
        max_stack_bytes: 8 * 1024 * 1024,
        max_heap_bytes,
    };

    let t_compile = Instant::now();
    let vm_engine = match Engine::builder().with_runtime_limits(limits).build() {
        Ok(e) => e,
        Err(err) => {
            println!(
                "{}",
                json!({
                    "case": spec.name,
                    "stage": "engine_init",
                    "compile": format!("err: {}", short_err(&err)),
                })
            );
            return ExitCode::SUCCESS;
        }
    };
    let compiled = vm_engine.compile(&source);
    let compile_ms = t_compile.elapsed().as_millis() as u64;

    let (compile_str, vm_str, vm_ms, vm_val) = match compiled {
        Err(err) => (
            format!("reject: {}", short_err(&err)),
            "skipped".to_owned(),
            0u64,
            None,
        ),
        Ok(program) => {
            let t_vm = Instant::now();
            let res = run_actor_main(&program, limits, watchdog_ms);
            let elapsed = t_vm.elapsed().as_millis() as u64;
            match res {
                Ok(v) => ("ok".to_owned(), format!("ok({v})"), elapsed, Some(v)),
                Err(err) => (
                    "ok".to_owned(),
                    format!("reject: {}", short_err(&err)),
                    elapsed,
                    None,
                ),
            }
        }
    };

    let (jit_str, jit_ms, mismatch) = if compile_str == "ok" {
        let t_jit = Instant::now();
        let jit_engine = Engine::builder()
            .with_jit()
            .with_runtime_limits(limits)
            .build();
        match jit_engine.and_then(|e| e.compile(&source)) {
            Err(err) => (
                format!("reject: {}", short_err(&err)),
                t_jit.elapsed().as_millis() as u64,
                vm_val.is_some(),
            ),
            Ok(program) => {
                let res = run_actor_main(&program, limits, watchdog_ms);
                let elapsed = t_jit.elapsed().as_millis() as u64;
                match res {
                    Ok(v) => {
                        let diff = vm_val != Some(v);
                        (format!("ok({v})"), elapsed, diff)
                    }
                    Err(err) => {
                        let diff = vm_val.is_some();
                        (format!("reject: {}", short_err(&err)), elapsed, diff)
                    }
                }
            }
        }
    } else {
        ("skipped".to_owned(), 0u64, false)
    };

    println!(
        "{}",
        json!({
            "case": spec.name,
            "category": spec.category,
            "src_bytes": source.len(),
            "compile": compile_str,
            "compile_ms": compile_ms,
            "vm": vm_str,
            "vm_ms": vm_ms,
            "jit": jit_str,
            "jit_ms": jit_ms,
            "mismatch": mismatch,
        })
    );
    if mismatch {
        ExitCode::from(3)
    } else {
        ExitCode::SUCCESS
    }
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

fn run_kbc_bombardment(spec: &CaseSpec, build_seed: fn() -> String, mode: &KbcMode) -> ExitCode {
    let source = build_seed();
    let limits = RuntimeLimits {
        max_stack_bytes: 8 * 1024 * 1024,
        max_heap_bytes: TIGHT_HEAP,
    };
    let vm_engine = match Engine::builder().with_runtime_limits(limits).build() {
        Ok(e) => e,
        Err(err) => {
            println!(
                "{}",
                json!({"case": spec.name, "compile": format!("err: {}", short_err(&err))})
            );
            return ExitCode::SUCCESS;
        }
    };
    let jit_engine = match Engine::builder()
        .with_jit()
        .with_runtime_limits(limits)
        .build()
    {
        Ok(e) => e,
        Err(err) => {
            println!(
                "{}",
                json!({"case": spec.name, "compile": format!("err: {}", short_err(&err))})
            );
            return ExitCode::SUCCESS;
        }
    };

    let t0 = Instant::now();
    let seed_bytes = match vm_engine.export_app_bytes(&source) {
        Ok(b) => b,
        Err(err) => {
            println!(
                "{}",
                json!({"case": spec.name, "compile": format!("seed_reject: {}", short_err(&err))})
            );
            return ExitCode::SUCCESS;
        }
    };
    let payloads = build_kbc_payloads(&seed_bytes, mode);
    let mut vm_rejected = 0usize;
    let mut vm_admitted = 0usize;
    let mut jit_rejected = 0usize;
    let mut jit_admitted = 0usize;
    let mut parity_mismatches = 0usize;
    let mut first_mismatch = String::new();

    for (idx, payload) in payloads.iter().enumerate() {
        let vm_loaded = vm_engine.load_bytes(payload);
        let jit_loaded = jit_engine.load_bytes(payload);
        match (&vm_loaded, &jit_loaded) {
            (Err(_), Err(_)) => {
                vm_rejected += 1;
                jit_rejected += 1;
            }
            (Ok(vp), Ok(jp)) => {
                vm_admitted += 1;
                jit_admitted += 1;
                let vr = run_actor_main(vp, limits, Some(100));
                let jr = run_actor_main(jp, limits, Some(100));
                let diff = match (&vr, &jr) {
                    (Ok(a), Ok(b)) => a != b,
                    (Err(_), Err(_)) => false,
                    _ => true,
                };
                if diff {
                    parity_mismatches += 1;
                    if first_mismatch.is_empty() {
                        first_mismatch = format!("blob#{idx}: vm={vr:?} vs jit={jr:?}");
                    }
                }
            }
            (Ok(_), Err(je)) => {
                vm_admitted += 1;
                jit_rejected += 1;
                parity_mismatches += 1;
                if first_mismatch.is_empty() {
                    first_mismatch =
                        format!("blob#{idx}: vm admitted, jit rejected ({})", short_err(je));
                }
            }
            (Err(ve), Ok(_)) => {
                vm_rejected += 1;
                jit_admitted += 1;
                parity_mismatches += 1;
                if first_mismatch.is_empty() {
                    first_mismatch =
                        format!("blob#{idx}: vm rejected ({}), jit admitted", short_err(ve));
                }
            }
        }
    }

    let elapsed = t0.elapsed().as_millis() as u64;
    println!(
        "{}",
        json!({
            "case": spec.name,
            "category": spec.category,
            "src_bytes": seed_bytes.len(),
            "compile": format!("bombed({} blobs)", payloads.len()),
            "compile_ms": elapsed,
            "vm": format!("rej={vm_rejected}/adm={vm_admitted}"),
            "vm_ms": 0,
            "jit": format!("rej={jit_rejected}/adm={jit_admitted}"),
            "jit_ms": 0,
            "mismatch": parity_mismatches > 0,
            "mismatch_detail": first_mismatch,
        })
    );
    if parity_mismatches > 0 {
        ExitCode::from(3)
    } else {
        ExitCode::SUCCESS
    }
}

fn run_actor_trap_recovery(spec: &CaseSpec, source: &str) -> ExitCode {
    let limits = RuntimeLimits {
        max_stack_bytes: 8 * 1024 * 1024,
        max_heap_bytes: TINY_HEAP,
    };
    let run_backend = |engine: Engine| -> Result<i64, String> {
        let prog = engine.compile(source).map_err(|e| short_err(&e))?;
        let mut actor = prog.actor_with_limits(limits);
        let trap_fn = prog
            .bind::<(i64,), i64>("trigger_trap")
            .map_err(|e| short_err(&e))?;
        let health_fn = prog
            .bind::<(i64,), i64>("health_check")
            .map_err(|e| short_err(&e))?;

        let mut total = 0i64;
        for kind in 0..6i64 {
            let _wd = if kind == 5 {
                let wd = actor.arm_watchdog();
                Some(thread::spawn(move || {
                    thread::sleep(Duration::from_millis(60));
                    wd.expire();
                }))
            } else {
                None
            };
            let trap_res = actor.call(trap_fn, (kind,));
            if trap_res.is_ok() {
                return Err(format!("trap kind {kind} unexpectedly succeeded"));
            }
            // Immediately reuse the SAME actor for GC-allocating healthy work!
            let ok = actor
                .call(health_fn, (kind + 1,))
                .map_err(|e| format!("post-trap-{kind} health_check failed: {}", short_err(&e)))?;
            total += ok;
        }
        Ok(total)
    };

    let vm_res = Engine::builder()
        .with_runtime_limits(limits)
        .build()
        .map_err(|e| short_err(&e))
        .and_then(&run_backend);
    let jit_res = Engine::builder()
        .with_jit()
        .with_runtime_limits(limits)
        .build()
        .map_err(|e| short_err(&e))
        .and_then(&run_backend);
    let tiered_res = Engine::builder()
        .with_tiered_jit()
        .with_runtime_limits(limits)
        .build()
        .map_err(|e| short_err(&e))
        .and_then(&run_backend);

    let mismatch = vm_res != jit_res || vm_res != tiered_res;
    let fmt_r = |r: &Result<i64, String>| match r {
        Ok(v) => format!("ok({v})"),
        Err(e) => format!("reject: {e}"),
    };
    println!(
        "{}",
        json!({
            "case": spec.name,
            "category": spec.category,
            "compile": "ok(6 traps+recovery)",
            "vm": fmt_r(&vm_res),
            "jit": format!("eager={} tiered={}", fmt_r(&jit_res), fmt_r(&tiered_res)),
            "mismatch": mismatch,
        })
    );
    if mismatch {
        ExitCode::from(3)
    } else {
        ExitCode::SUCCESS
    }
}

fn run_tiered_jit_storm(spec: &CaseSpec, source: &str) -> ExitCode {
    let limits = RuntimeLimits {
        max_stack_bytes: 8 * 1024 * 1024,
        max_heap_bytes: TINY_HEAP,
    };
    let vm_prog = match Engine::builder()
        .with_runtime_limits(limits)
        .build()
        .and_then(|e| e.compile(source))
    {
        Ok(p) => p,
        Err(e) => {
            println!(
                "{}",
                json!({"case": spec.name, "compile": format!("reject: {}", short_err(&e)), "vm": "skipped", "jit": "skipped"})
            );
            return ExitCode::SUCCESS;
        }
    };
    let tiered_prog = match Engine::builder()
        .with_tiered_jit()
        .with_runtime_limits(limits)
        .build()
        .and_then(|e| e.compile(source))
    {
        Ok(p) => p,
        Err(e) => {
            println!(
                "{}",
                json!({"case": spec.name, "compile": format!("reject: {}", short_err(&e)), "vm": "skipped", "jit": "skipped"})
            );
            return ExitCode::SUCCESS;
        }
    };

    let mut vm_actor = vm_prog.actor_with_limits(limits);
    let mut tiered_actor = tiered_prog.actor_with_limits(limits);
    let vm_f = vm_prog.bind::<(i64,), i64>("work").expect("bind vm work");
    let tiered_f = tiered_prog
        .bind::<(i64,), i64>("work")
        .expect("bind tiered work");

    let mut sum_vm = 0i64;
    let mut sum_tiered = 0i64;
    let mut mismatch = false;
    for round in 1..=400i64 {
        if round == 100 || round == 200 {
            thread::sleep(Duration::from_millis(25));
        }
        let rv = vm_actor.call(vm_f, (round,));
        let rt = tiered_actor.call(tiered_f, (round,));
        match (rv, rt) {
            (Ok(a), Ok(b)) => {
                sum_vm += a;
                sum_tiered += b;
                if a != b {
                    mismatch = true;
                    break;
                }
            }
            _ => {
                mismatch = true;
                break;
            }
        }
    }
    let jit_entries = tiered_actor.jit_entries();
    println!(
        "{}",
        json!({
            "case": spec.name,
            "category": spec.category,
            "compile": "ok(400 rounds)",
            "vm": format!("ok({sum_vm})"),
            "jit": format!("ok({sum_tiered}, entries={jit_entries})"),
            "mismatch": mismatch,
        })
    );
    if mismatch {
        ExitCode::from(3)
    } else {
        ExitCode::SUCCESS
    }
}

fn run_wrapping_mode_div_rem(spec: &CaseSpec, source: &str) -> ExitCode {
    let limits = RuntimeLimits {
        max_stack_bytes: 8 * 1024 * 1024,
        max_heap_bytes: DEFAULT_HEAP,
    };
    let run_one = |jit: bool| -> Result<(i64, bool, bool), String> {
        let mut b = Engine::builder()
            .with_overflow_checks(false)
            .with_runtime_limits(limits);
        if jit {
            b = b.with_jit();
        }
        let prog = b
            .build()
            .and_then(|e| e.compile(source))
            .map_err(|e| short_err(&e))?;
        let mut actor = prog.actor_with_limits(limits);
        let wrap_f = prog
            .bind::<(), i64>("wrap_ops")
            .map_err(|e| short_err(&e))?;
        let div_f = prog.bind::<(), i64>("min_div").map_err(|e| short_err(&e))?;
        let rem_f = prog.bind::<(), i64>("min_rem").map_err(|e| short_err(&e))?;
        let wrap_v = actor.call(wrap_f, ()).map_err(|e| short_err(&e))?;
        let div_trapped = actor.call(div_f, ()).is_err();
        let rem_trapped = actor.call(rem_f, ()).is_err();
        Ok((wrap_v, div_trapped, rem_trapped))
    };
    let vm_r = run_one(false);
    let jit_r = run_one(true);
    let mismatch = vm_r != jit_r;
    let fmt_r = |r: &Result<(i64, bool, bool), String>| match r {
        Ok((w, d, m)) => format!("ok(w={w},div_t={d},rem_t={m})"),
        Err(e) => format!("reject: {e}"),
    };
    println!(
        "{}",
        json!({
            "case": spec.name,
            "category": spec.category,
            "compile": "ok(overflow=off)",
            "vm": fmt_r(&vm_r),
            "jit": fmt_r(&jit_r),
            "mismatch": mismatch,
        })
    );
    if mismatch {
        ExitCode::from(3)
    } else {
        ExitCode::SUCCESS
    }
}

fn run_single_case(name: &str) -> ExitCode {
    let cases = all_cases();
    let Some(spec) = cases.into_iter().find(|c| c.name == name) else {
        eprintln!("unknown torture case: {name}");
        return ExitCode::from(2);
    };
    match &spec.kind {
        CaseKind::Source {
            build,
            max_heap_bytes,
            watchdog_ms,
        } => run_source_case(spec, *build, *max_heap_bytes, *watchdog_ms),
        CaseKind::KbcBombardment { build_seed, mode } => {
            run_kbc_bombardment(spec, *build_seed, mode)
        }
        CaseKind::Custom { build, scenario } => {
            let source = build();
            match scenario {
                CustomScenario::ActorTrapRecovery => run_actor_trap_recovery(spec, &source),
                CustomScenario::TieredJitStorm => run_tiered_jit_storm(spec, &source),
                CustomScenario::WrappingModeDivRem => run_wrapping_mode_div_rem(spec, &source),
            }
        }
    }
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
    let cases = all_cases();
    let mut crashes = 0usize;
    let mut timeouts = 0usize;
    let mut mismatches = 0usize;
    let mut passed = 0usize;

    println!(
        "Running Kagari Adversarial Torture Suite ({} cases, timeout={}s/case, subprocess isolated)\n",
        cases.len(),
        timeout_secs
    );
    println!(
        "{:<34} | {:<8} | {:>7} | {:<28} | {:<24} | {:<24}",
        "CASE", "STATUS", "WALL", "COMPILE", "VM", "JIT"
    );
    println!("{}", "-".repeat(140));

    for spec in cases {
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

        if timed_out {
            timeouts += 1;
            save_repro(spec);
            println!(
                "{:<34} | {:<8} | {:>5}ms | KILLED after {}s (hang / O(2^n) / missing cancel poll) -> target/torture-failures/{}.kgr",
                spec.name, "TIMEOUT", wall_ms, timeout_secs, spec.name
            );
            continue;
        }

        if !output.status.success() {
            let code = output.status.code();
            if code == Some(3) {
                mismatches += 1;
                save_repro(spec);
                println!(
                    "{:<34} | {:<8} | {:>5}ms | VM != JIT MISMATCH: {}",
                    spec.name,
                    "MISMATCH",
                    wall_ms,
                    stdout.trim()
                );
            } else {
                crashes += 1;
                save_repro(spec);
                let first_err = stderr
                    .lines()
                    .find(|l| {
                        l.contains("panicked") || l.contains("overflow") || !l.trim().is_empty()
                    })
                    .unwrap_or("process crashed / aborted")
                    .trim();
                let clipped = if first_err.len() > 80 {
                    &first_err[..80]
                } else {
                    first_err
                };
                println!(
                    "{:<34} | {:<8} | {:>5}ms | exit={code:?} | {clipped}",
                    spec.name, "CRASH!", wall_ms
                );
            }
            continue;
        }

        passed += 1;
        let last_line = stdout.lines().last().unwrap_or("");
        if let Ok(v) = from_str::<Value>(last_line) {
            let c = v["compile"].as_str().unwrap_or("-");
            let vm = v["vm"].as_str().unwrap_or("-");
            let jit = v["jit"].as_str().unwrap_or("-");
            let clip = |s: &str, max: usize| -> String {
                if s.len() > max {
                    format!("{}..", &s[..max - 2])
                } else {
                    s.to_owned()
                }
            };
            println!(
                "{:<34} | {:<8} | {:>5}ms | {:<28} | {:<24} | {:<24}",
                spec.name,
                "SAFE",
                wall_ms,
                clip(c, 28),
                clip(vm, 24),
                clip(jit, 24),
            );
            if verbose
                && (c.starts_with("reject:")
                    || vm.starts_with("reject:")
                    || jit.starts_with("reject:"))
            {
                println!("    detail: compile={c}");
                if vm.starts_with("reject:") {
                    println!("    detail: vm={vm}");
                }
                if jit.starts_with("reject:") {
                    println!("    detail: jit={jit}");
                }
            }
        } else {
            println!(
                "{:<34} | {:<8} | {:>5}ms | {}",
                spec.name, "SAFE", wall_ms, last_line
            );
        }
    }

    println!(
        "\nSummary: safe={passed}, crashes={crashes}, timeouts={timeouts}, mismatches={mismatches}"
    );
    if crashes > 0 || timeouts > 0 || mismatches > 0 {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

fn main() -> ExitCode {
    let mut single_case: Option<String> = None;
    let mut filter: Option<String> = None;
    let mut timeout_secs = 15u64;
    let mut verbose = false;
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--case" => single_case = args.next(),
            "--filter" => filter = args.next(),
            "--verbose" => verbose = true,
            "--timeout" => {
                timeout_secs = args.next().and_then(|v| v.parse().ok()).unwrap_or(15);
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
