//! Deterministic controls and replay for the verification campaigns.

use std::{
    any::Any,
    collections::BTreeMap,
    env,
    fs::{self, File},
    io::{self, Error as IoError},
    num::NonZeroUsize,
    panic,
    path::Path,
    process::{Command, Stdio},
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread,
    time::Instant,
};

use kagari::{
    JitMode,
    engine::{core_engine, with_jit},
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    native::scalar::Rejection,
    verify::VerifiedCompactProgram,
    wire,
    word::{Opcode, Operands, encode},
};
use kagari_runtime::compact::{
    LinkError,
    jit::{EntryRejection, JitPreparationError},
};
use kagari_syntax_fuzz::{
    async_reentry_stress::{self, AsyncReport},
    check_input, compact_smith, differential,
    execution::{Outcome, Route, link, observation, replay_compact, reseal, run},
    formatter, frontend,
    jit_cliff::{self, CliffReport, scan},
    metamorphic,
    reload_stress::{self, ReloadReport},
    smith::{self, Expected},
};
use serde_json::{Value, from_slice, json, to_writer_pretty};

fn emit(event: Value) {
    println!("{event}");
}

fn write(root: Option<&Path>, name: &str, data: impl AsRef<[u8]>) -> io::Result<()> {
    if let Some(root) = root {
        let output = root.join(name);
        fs::create_dir_all(output.parent().expect("campaign directory"))?;
        fs::write(output, data)?;
    }
    Ok(())
}

fn fallback_control() {
    let cancel = CancellationToken::default();
    let source =
        include_str!("../../crates/kagari/tests/fixtures/embedding/jit/effectful-entry.kgr");
    // Keep the required-entry negative control independent of opcode coverage.
    let mut draft = differential::compile(source, &cancel).program().clone();
    let entry = draft.entry.unwrap();
    let body = &mut draft.functions[entry.index()];
    body.debug = Default::default();
    body.words.extend(
        encode(Opcode::Trap, Operands::None)
            .unwrap()
            .as_words()
            .repeat(131_072),
    );
    let product = VerifiedCompactProgram::new(draft, &cancel).unwrap();
    assert!(
        matches!(link(reseal(&product, &cancel), Route::Jit, &cancel), Err(LinkError::Jit(JitPreparationError::UnsupportedEntry(EntryRejection::Projection { function, reason: Rejection::Budget("operations") }))) if function == entry),
        "VERIFY controls differential-required-jit-fallback"
    );
    let program = with_jit(core_engine(&cancel).unwrap(), JitMode::Eager)
        .unwrap()
        .link(product, &cancel)
        .unwrap();
    let actual = run(&program, &cancel, None, false, false);
    assert_eq!(actual.outcome, Outcome::Return(json!({"i32": 1})));
    assert!(
        !actual.actual_native
            && actual.events["vm"].as_u64().unwrap() > 0
            && actual.events["jit"].as_u64().unwrap() > 0,
        "VERIFY controls differential-fallback-only"
    );
    emit(observation(
        "execute",
        "jit",
        "inconclusive",
        "fallback-control",
        actual.events,
    ));
}

fn controls(root: Option<&Path>) -> io::Result<()> {
    compact_smith::check_controls(root.map(|dir| dir.join("compact")).as_deref(), emit)?;
    let mut native = 0;
    let mut stress = 0;
    let mut seeded_stress = 0;
    let mut native_stress = 0;
    let mut mode_witness = false;
    for shape in 0..smith::VARIANTS {
        for flag in [0, 1] {
            let data = [shape, 5, 8, flag];
            write(root, &format!("differential/{shape}-{flag}"), data)?;
            let materialize = shape == 0 && flag == 0;
            if materialize {
                let Expected::I32(value) = smith::from_bytes(&data).unwrap().expected else {
                    panic!("VERIFY controls scalar recipe");
                };
                write(
                    root,
                    "materialized/scalar.json",
                    json!({"i32": value}).to_string(),
                )?;
            }
            let result = differential::replay_input(
                &data,
                emit,
                |source| {
                    if materialize {
                        write(root, "materialized/scalar.kgr", source)
                            .expect("write source control");
                    }
                },
                |artifact| {
                    if materialize {
                        write(root, "materialized/scalar.kapp", artifact)
                            .expect("write artifact control");
                    }
                },
            )
            .expect("valid recipe control");
            native += result.native;
            stress += result.vm_collections;
            seeded_stress += result.seeded_collections;
            native_stress += result.native_collections;
            mode_witness |=
                result.native == 2 && result.private_entries[1] > result.private_entries[0];
            if shape == 0 {
                assert_eq!(
                    result.native, 2,
                    "VERIFY controls differential-native-routes"
                );
            }
        }
    }
    assert!(native >= 2, "VERIFY controls differential-native");
    assert!(
        mode_witness,
        "VERIFY controls differential-optimization-mode"
    );
    assert!(
        stress > 0 && seeded_stress > 0 && native_stress > 0,
        "VERIFY controls gc-stress"
    );
    fallback_control();
    for family in 0..4 {
        let mut data = vec![family, 13, 3, 8, 254, 65];
        if family == 2 {
            data.resize(metamorphic::MAX_INPUT_BYTES, 252);
        }
        write(root, &format!("metamorphic_jit/{family}"), &data)?;
        metamorphic::check_input(&data, emit).expect("metamorphic control");
    }
    emit(observation(
        "controls",
        "verification",
        "pass",
        "coverage",
        json!({"native": native, "stress": stress, "seeded_stress": seeded_stress,
            "native_stress": native_stress, "optimization_mode_witness": mode_witness}),
    ));
    Ok(())
}

fn fill_smith_seed(seed: u64, bytes: &mut [u8; 64]) {
    let mut state = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
    bytes[0] = 9;
    for chunk in bytes[1..].chunks_mut(8) {
        state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        let raw = z.to_le_bytes();
        chunk.copy_from_slice(&raw[..chunk.len()]);
    }
}

fn panic_message(payload: &(dyn Any + Send)) -> String {
    if let Some(msg) = payload.downcast_ref::<&str>() {
        (*msg).to_owned()
    } else if let Some(msg) = payload.downcast_ref::<String>() {
        msg.clone()
    } else {
        "non-string panic payload".to_owned()
    }
}

#[derive(Default)]
struct SmithStats {
    passed: u64,
    returns: u64,
    traps: u64,
    native_routes: u64,
    jit_fallbacks: u64,
    fallback_seeds: u64,
    vm_gc: u64,
    native_gc: u64,
    fallback_reasons: BTreeMap<String, u64>,
    fallback_features: BTreeMap<&'static str, u64>,
}

fn record_fallback_features(source: &str, counts: &mut BTreeMap<&'static str, u64>) {
    let main_body = source.split("fn main()").nth(1).unwrap_or(source);
    let checks: [(&'static str, bool); 9] = [
        ("string_interp", main_body.contains("\"{txt}:")),
        ("spill_kernel", main_body.contains("spill_kernel(")),
        ("early_exit", main_body.contains("early_exit_kernel(")),
        ("nested_closure", main_body.contains("val inner: fn(")),
        ("vec_ops", main_body.contains("vec.push(")),
        (
            "map_if_val",
            main_body.contains("if val Some(hit) = map.get("),
        ),
        ("cross_mod", main_body.contains("cross_fold::<Pair>(")),
        ("while_loop", main_body.contains("while FUEL > 0")),
        ("trait_rebind", main_body.contains("stepper = if")),
    ];
    for (label, present) in checks {
        if present {
            *counts.entry(label).or_insert(0) += 1;
        }
    }
}

fn smith_campaign(count: u64, start_seed: u64, requested_threads: Option<usize>) -> io::Result<()> {
    let default_threads = thread::available_parallelism()
        .map(NonZeroUsize::get)
        .unwrap_or(1);
    let threads = requested_threads
        .unwrap_or(default_threads)
        .max(1)
        .min(count.max(1) as usize);
    let started = Instant::now();
    let next_offset = AtomicU64::new(0);
    let failed = AtomicBool::new(false);
    let first_failure: Mutex<Option<(u64, String, String)>> = Mutex::new(None);
    let totals = Mutex::new(SmithStats::default());

    thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                let mut local = SmithStats::default();
                let mut bytes = [0u8; 64];
                loop {
                    if failed.load(Ordering::Relaxed) {
                        break;
                    }
                    let offset = next_offset.fetch_add(1, Ordering::Relaxed);
                    if offset >= count {
                        break;
                    }
                    let seed = start_seed.wrapping_add(offset);
                    fill_smith_seed(seed, &mut bytes);
                    let mut captured_source = String::new();
                    let outcome = panic::catch_unwind(panic::AssertUnwindSafe(|| {
                        differential::replay_input(
                            &bytes,
                            |_| {},
                            |src| captured_source.push_str(src),
                            |_| {},
                        )
                    }));
                    match outcome {
                        Ok(Some(cov)) => {
                            local.passed += 1;
                            if cov.trapped {
                                local.traps += 1;
                            } else {
                                local.returns += 1;
                            }
                            local.native_routes += cov.native as u64;
                            local.jit_fallbacks += cov.jit_fallbacks.len() as u64;
                            if !cov.jit_fallbacks.is_empty() {
                                for rejection in cov.jit_fallbacks {
                                    let key = match rejection {
                                        EntryRejection::Missing => "missing entry".into(),
                                        EntryRejection::Backend(_) => "backend omission".into(),
                                        EntryRejection::Projection {
                                            reason: Rejection::Instruction { opcode, .. },
                                            ..
                                        } => format!("opcode {opcode:?}"),
                                        EntryRejection::Projection { reason, .. } => {
                                            reason.to_string()
                                        }
                                    };
                                    *local.fallback_reasons.entry(key).or_default() += 1;
                                }
                                local.fallback_seeds += 1;
                                record_fallback_features(
                                    &captured_source,
                                    &mut local.fallback_features,
                                );
                            }
                            local.vm_gc += cov.vm_collections;
                            local.native_gc += cov.native_collections;
                        }
                        Ok(None) => {
                            failed.store(true, Ordering::Relaxed);
                            let mut slot = first_failure.lock().unwrap();
                            if slot.is_none() {
                                *slot = Some((
                                    seed,
                                    captured_source,
                                    format!("VERIFY smith seed {seed} unexpectedly skipped"),
                                ));
                            }
                            break;
                        }
                        Err(payload) => {
                            failed.store(true, Ordering::Relaxed);
                            let mut slot = first_failure.lock().unwrap();
                            if slot.is_none() {
                                *slot = Some((seed, captured_source, panic_message(&*payload)));
                            }
                            break;
                        }
                    }
                }
                let mut guard = totals.lock().unwrap();
                guard.passed += local.passed;
                guard.returns += local.returns;
                guard.traps += local.traps;
                guard.native_routes += local.native_routes;
                guard.jit_fallbacks += local.jit_fallbacks;
                guard.fallback_seeds += local.fallback_seeds;
                guard.vm_gc += local.vm_gc;
                guard.native_gc += local.native_gc;
                for (reason, hits) in local.fallback_reasons {
                    *guard.fallback_reasons.entry(reason).or_default() += hits;
                }
                for (feature, hits) in local.fallback_features {
                    *guard.fallback_features.entry(feature).or_insert(0) += hits;
                }
            });
        }
    });

    if let Some((seed, source, message)) = first_failure.into_inner().unwrap() {
        eprintln!("=== SMITH DIFFERENTIAL FAILURE at seed={seed} ===\n{source}");
        panic!("VERIFY smith seed {seed}: {message}");
    }

    let elapsed_ms = started.elapsed().as_millis() as u64;
    let stats = totals.into_inner().unwrap();
    let seeds_per_sec = if elapsed_ms > 0 {
        (stats.passed as f64) * 1000.0 / (elapsed_ms as f64)
    } else {
        stats.passed as f64
    };
    let fallback_rate_pct = if stats.passed > 0 {
        ((stats.fallback_seeds as f64) * 1000.0 / (stats.passed as f64)).round() / 10.0
    } else {
        0.0
    };
    emit(observation(
        "smith",
        "verification",
        "pass",
        "typed-smith-v2",
        json!({
            "count": count,
            "start_seed": start_seed,
            "threads": threads,
            "elapsed_ms": elapsed_ms,
            "seeds_per_sec": (seeds_per_sec * 10.0).round() / 10.0,
            "passed": stats.passed,
            "returns": stats.returns,
            "traps": stats.traps,
            "native_routes": stats.native_routes,
            "jit_fallbacks": stats.jit_fallbacks,
            "fallback_seeds": stats.fallback_seeds,
            "jit_fallback_rate_pct": fallback_rate_pct,
            "jit_fallback_reasons": stats.fallback_reasons,
            "jit_fallback_features": stats.fallback_features,
            "vm_gc_collections": stats.vm_gc,
            "native_gc_collections": stats.native_gc,
        }),
    ));
    Ok(())
}

fn reload_campaign(count: u64, rounds: usize, requested_threads: Option<usize>) -> io::Result<()> {
    let default_threads = thread::available_parallelism()
        .map(NonZeroUsize::get)
        .unwrap_or(1);
    let threads = requested_threads
        .unwrap_or(default_threads)
        .max(1)
        .min(count.max(1) as usize);
    let started = Instant::now();
    let next_seed = AtomicU64::new(0);
    let failed = AtomicBool::new(false);
    let first_failure: Mutex<Option<(u64, String)>> = Mutex::new(None);
    let totals = Mutex::new(ReloadReport::default());

    thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                let mut local = ReloadReport::default();
                loop {
                    if failed.load(Ordering::Relaxed) {
                        break;
                    }
                    let seed = next_seed.fetch_add(1, Ordering::Relaxed);
                    if seed >= count {
                        break;
                    }
                    let outcome = panic::catch_unwind(panic::AssertUnwindSafe(|| {
                        reload_stress::run_seed(seed, rounds, true)
                    }));
                    match outcome {
                        Ok(r) => {
                            local.seeds += r.seeds;
                            local.actions += r.actions;
                            local.publishes += r.publishes;
                            local.rejected_patches += r.rejected_patches;
                            local.futures_resumed += r.futures_resumed;
                            local.jit_post_reload_checks += r.jit_post_reload_checks;
                            local.gc_collections += r.gc_collections;
                        }
                        Err(payload) => {
                            failed.store(true, Ordering::Relaxed);
                            let mut slot = first_failure.lock().unwrap();
                            if slot.is_none() {
                                *slot = Some((seed, panic_message(&*payload)));
                            }
                            break;
                        }
                    }
                }
                let mut guard = totals.lock().unwrap();
                guard.seeds += local.seeds;
                guard.actions += local.actions;
                guard.publishes += local.publishes;
                guard.rejected_patches += local.rejected_patches;
                guard.futures_resumed += local.futures_resumed;
                guard.jit_post_reload_checks += local.jit_post_reload_checks;
                guard.gc_collections += local.gc_collections;
            });
        }
    });

    if let Some((seed, message)) = first_failure.into_inner().unwrap() {
        panic!("VERIFY reload seed {seed}: {message}");
    }

    let elapsed_ms = started.elapsed().as_millis() as u64;
    let stats = totals.into_inner().unwrap();
    emit(observation(
        "reload",
        "verification",
        "pass",
        "reload-stateful-stress",
        json!({
            "seeds": stats.seeds,
            "rounds_per_seed": rounds,
            "threads": threads,
            "elapsed_ms": elapsed_ms,
            "actions": stats.actions,
            "publishes": stats.publishes,
            "rejected_patches": stats.rejected_patches,
            "futures_resumed": stats.futures_resumed,
            "jit_post_reload_checks": stats.jit_post_reload_checks,
            "gc_collections": stats.gc_collections,
        }),
    ));
    Ok(())
}

fn reload_soak_campaign(revisions: u64) -> io::Result<()> {
    let report = reload_stress::run_reload_soak(revisions);
    emit(observation(
        "reload-soak",
        "verification",
        "pass",
        "reload-retention-soak",
        json!({
            "revisions": report.revisions,
            "calls": report.calls,
            "futures_completed": report.futures_completed,
            "jit_post_reload_checks": report.jit_post_reload_checks,
            "gc_collections": report.gc_collections,
            "elapsed_ms": report.elapsed_ms,
        }),
    ));
    Ok(())
}

fn async_campaign(count: u64, requested_threads: Option<usize>) -> io::Result<()> {
    let default_threads = thread::available_parallelism()
        .map(NonZeroUsize::get)
        .unwrap_or(1);
    let threads = requested_threads
        .unwrap_or(default_threads)
        .max(1)
        .min(count.max(1) as usize);
    let started = Instant::now();
    let next_seed = AtomicU64::new(0);
    let failed = AtomicBool::new(false);
    let first_failure: Mutex<Option<(u64, String)>> = Mutex::new(None);
    let totals = Mutex::new(AsyncReport::default());

    thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                let mut local = AsyncReport::default();
                loop {
                    if failed.load(Ordering::Relaxed) {
                        break;
                    }
                    let seed = next_seed.fetch_add(1, Ordering::Relaxed);
                    if seed >= count {
                        break;
                    }
                    let outcome = panic::catch_unwind(panic::AssertUnwindSafe(|| {
                        async_reentry_stress::run_seed(seed, true)
                    }));
                    match outcome {
                        Ok(r) => {
                            local.seeds += r.seeds;
                            local.tasks_completed += r.tasks_completed;
                            local.tasks_cancelled += r.tasks_cancelled;
                            local.try_join_retirements += r.try_join_retirements;
                            local.reentry_calls += r.reentry_calls;
                            local.borrow_conflicts += r.borrow_conflicts;
                            local.trap_recoveries += r.trap_recoveries;
                            local.gc_collections += r.gc_collections;
                        }
                        Err(payload) => {
                            failed.store(true, Ordering::Relaxed);
                            let mut slot = first_failure.lock().unwrap();
                            if slot.is_none() {
                                *slot = Some((seed, panic_message(&*payload)));
                            }
                            break;
                        }
                    }
                }
                let mut guard = totals.lock().unwrap();
                guard.seeds += local.seeds;
                guard.tasks_completed += local.tasks_completed;
                guard.tasks_cancelled += local.tasks_cancelled;
                guard.try_join_retirements += local.try_join_retirements;
                guard.reentry_calls += local.reentry_calls;
                guard.borrow_conflicts += local.borrow_conflicts;
                guard.trap_recoveries += local.trap_recoveries;
                guard.gc_collections += local.gc_collections;
            });
        }
    });

    if let Some((seed, message)) = first_failure.into_inner().unwrap() {
        panic!("VERIFY async seed {seed}: {message}");
    }

    let elapsed_ms = started.elapsed().as_millis() as u64;
    let stats = totals.into_inner().unwrap();
    emit(observation(
        "async",
        "verification",
        "pass",
        "async-and-reentry-stress",
        json!({
            "seeds": stats.seeds,
            "threads": threads,
            "elapsed_ms": elapsed_ms,
            "tasks_completed": stats.tasks_completed,
            "tasks_cancelled": stats.tasks_cancelled,
            "try_join_retirements": stats.try_join_retirements,
            "reentry_calls": stats.reentry_calls,
            "borrow_conflicts": stats.borrow_conflicts,
            "trap_recoveries": stats.trap_recoveries,
            "gc_collections": stats.gc_collections,
        }),
    ));
    Ok(())
}

fn cliff_campaign(count: u64, requested_threads: Option<usize>, start: u64) -> io::Result<()> {
    let default_threads = thread::available_parallelism()
        .map(NonZeroUsize::get)
        .unwrap_or(1);
    let threads = requested_threads
        .unwrap_or(default_threads)
        .max(1)
        .min(count.max(1) as usize);
    let started = Instant::now();
    let next_seed = AtomicU64::new(0);
    let failed = AtomicBool::new(false);
    let first_failure: Mutex<Option<(u64, String)>> = Mutex::new(None);
    if count == 0 || start.checked_add(count - 1).is_none() {
        return Err(IoError::other("invalid cliff seed range"));
    }
    let totals = Mutex::new(CliffReport::default());

    thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                let mut local = CliffReport::default();
                loop {
                    if failed.load(Ordering::Relaxed) {
                        break;
                    }
                    let seed = next_seed.fetch_add(1, Ordering::Relaxed);
                    if seed >= count {
                        break;
                    }
                    let seed = start + seed;
                    let outcome =
                        panic::catch_unwind(panic::AssertUnwindSafe(|| jit_cliff::run_seed(seed)));
                    match outcome {
                        Ok(r) => {
                            local.pairs_checked += r.pairs_checked;
                            local.jit_runs += r.jit_runs;
                            local.inline_witnesses += r.inline_witnesses;
                            local.taken_checks += r.taken_checks;
                        }
                        Err(payload) => {
                            failed.store(true, Ordering::Relaxed);
                            let mut slot = first_failure.lock().unwrap();
                            if slot.is_none() {
                                *slot = Some((seed, panic_message(&*payload)));
                            }
                            break;
                        }
                    }
                }
                let mut guard = totals.lock().unwrap();
                guard.pairs_checked += local.pairs_checked;
                guard.jit_runs += local.jit_runs;
                guard.inline_witnesses += local.inline_witnesses;
                guard.taken_checks += local.taken_checks;
            });
        }
    });

    if let Some((seed, message)) = first_failure.into_inner().unwrap() {
        panic!("VERIFY cliff seed {seed}: {message}");
    }

    let elapsed_ms = started.elapsed().as_millis() as u64;
    let stats = totals.into_inner().unwrap();
    emit(observation(
        "cliff",
        "verification",
        "pass",
        "jit-cliff-matrix",
        json!({
            "start_seed": start,
            "seeds": count,
            "threads": threads,
            "elapsed_ms": elapsed_ms,
            "pairs_checked": stats.pairs_checked,
            "jit_runs": stats.jit_runs,
            "inline_witnesses": stats.inline_witnesses,
            "taken_checks": stats.taken_checks,
        }),
    ));
    Ok(())
}

fn cliff_scan(mut options: impl Iterator<Item = String>) -> io::Result<()> {
    let mut save = None;
    let mut baseline = None;
    while let Some(flag) = options.next() {
        let slot = match flag.as_str() {
            "--save" => &mut save,
            "--baseline" => &mut baseline,
            _ => {
                return Err(IoError::other(format!("unknown cliff-scan option {flag}")));
            }
        };
        if slot.is_some() {
            return Err(IoError::other(format!("duplicate {flag}")));
        }
        *slot = Some(
            options
                .next()
                .ok_or_else(|| IoError::other("missing profile path"))?,
        );
    }
    let prior = baseline
        .map(|path| -> io::Result<Value> { Ok(from_slice(&fs::read(path)?)?) })
        .transpose()?;
    if env::var_os("KAGARI_JIT_NO_INLINE").is_some()
        || env::var_os("KAGARI_JIT_INLINE_BUDGET").is_some()
    {
        return Err(IoError::other(
            "cliff-scan controls its own expansion policy",
        ));
    }
    let control = Command::new(env::current_exe()?)
        .arg("cliff-call-control")
        .env("KAGARI_JIT_NO_INLINE", "1")
        .stderr(Stdio::inherit())
        .output()?;
    if !control.status.success() {
        return Err(IoError::other(format!(
            "cliff control exited with {}",
            control.status
        )));
    }
    let (profile, mut report) = scan::scan(from_slice(&control.stdout)?);
    if let Some(path) = save {
        let file = File::create_new(path)?;
        to_writer_pretty(file, &profile)?;
    }
    let mut status = "pass";
    if let Some(prior) = prior {
        let changes = scan::compare(&prior, &profile).map_err(IoError::other)?;
        if !changes.is_empty() {
            status = "regression";
        }
        report["increases"] = json!(changes);
    }
    emit(observation(
        "cliff-scan",
        "verification",
        status,
        "jit-cliff-scan",
        report,
    ));
    if status != "pass" {
        return Err(IoError::other("work increased relative to baseline"));
    }
    Ok(())
}

fn main() -> io::Result<()> {
    let mut args = env::args();
    let target = args.nth(1).expect(
        "verify controls [SEED_DIR] | smith [COUNT] [START_SEED] [THREADS] | reload [SEEDS] [ROUNDS] [THREADS] | reload-soak [REVISIONS] | async [SEEDS] [THREADS] | cliff [SEEDS] [THREADS] [START_SEED] | cliff-scan [--save FILE] [--baseline FILE] | TARGET INPUT [MATERIALIZED_DIR]",
    );
    let path = args.next();
    if target == "controls" {
        return controls(path.as_deref().map(Path::new));
    }
    if target == "smith" {
        let count = path
            .as_deref()
            .map(|s| s.parse::<u64>().expect("invalid smith count"))
            .unwrap_or(500);
        let start = args
            .next()
            .as_deref()
            .map(|s| s.parse::<u64>().expect("invalid start seed"))
            .unwrap_or(0);
        let threads = args
            .next()
            .as_deref()
            .map(|s| s.parse::<usize>().expect("invalid thread count"));
        return smith_campaign(count, start, threads);
    }
    if target == "reload" {
        let count = path
            .as_deref()
            .map(|s| s.parse::<u64>().expect("invalid reload seed count"))
            .unwrap_or(24);
        let rounds = args
            .next()
            .as_deref()
            .map(|s| s.parse::<usize>().expect("invalid reload rounds"))
            .unwrap_or(24);
        let threads = args
            .next()
            .as_deref()
            .map(|s| s.parse::<usize>().expect("invalid thread count"));
        return reload_campaign(count, rounds, threads);
    }
    if target == "reload-soak" {
        let revisions = path
            .as_deref()
            .map(|s| s.parse::<u64>().expect("invalid reload soak revisions"))
            .unwrap_or(120);
        return reload_soak_campaign(revisions);
    }
    if target == "async" {
        let count = path
            .as_deref()
            .map(|s| s.parse::<u64>().expect("invalid async seed count"))
            .unwrap_or(48);
        let threads = args
            .next()
            .as_deref()
            .map(|s| s.parse::<usize>().expect("invalid thread count"));
        return async_campaign(count, threads);
    }
    if target == "cliff-call-control" {
        let mut control = json!({});
        scan::cold_calls(&mut control);
        emit(control);
        return Ok(());
    }
    if target == "cliff-scan" {
        return cliff_scan(path.into_iter().chain(args));
    }
    if target == "cliff" {
        let count = path
            .as_deref()
            .map(|s| s.parse::<u64>().expect("invalid cliff seed count"))
            .unwrap_or(16);
        let threads = args
            .next()
            .as_deref()
            .map(|s| s.parse::<usize>().expect("invalid thread count"));
        let start = args
            .next()
            .map(|s| s.parse::<u64>().expect("invalid first seed"))
            .unwrap_or(0);
        return cliff_campaign(count, threads, start);
    }
    let data = fs::read(path.expect("input path"))?;
    let output = args.next();
    let output = output.as_deref().map(Path::new);
    match target.as_str() {
        "compact" => {
            replay_compact(&data, true, emit, |decoded| {
                if output.is_some() {
                    let bytes = wire::encode(decoded, &CancellationToken::default())
                        .expect("encode decoded input for replay");
                    write(output, "input.kbc", bytes).expect("write materialized Compact input");
                }
            });
        }
        "differential" => {
            differential::replay_input(
                &data,
                emit,
                |source| write(output, "input.kgr", source).expect("write materialized source"),
                |artifact| {
                    write(output, "input.kapp", artifact).expect("write materialized artifact")
                },
            );
        }
        "metamorphic_jit" => {
            metamorphic::replay_input(&data, emit, |size, base, changed| {
                write(output, &format!("{size}/baseline.kgr"), base)
                    .expect("write baseline source");
                write(output, &format!("{size}/transformed.kgr"), changed)
                    .expect("write transformed source");
            });
        }
        "syntax" => {
            check_input(&data);
            let parsed = data.len() <= 128 * 1024 && str::from_utf8(&data).is_ok();
            emit(observation(
                "syntax",
                "source",
                if parsed { "pass" } else { "skipped" },
                "parser",
                Value::Null,
            ));
        }
        "formatter" => {
            let result = formatter::check_input(&data);
            emit(observation(
                "formatter",
                "source",
                "completed",
                "formatter",
                json!(format!("{result:?}")),
            ));
        }
        "frontend" => {
            let result = frontend::check_input(&data);
            emit(observation(
                "frontend",
                "source",
                "completed",
                "frontend",
                json!(format!("{result:?}")),
            ));
        }
        _ => panic!("unknown verification target {target}"),
    }
    Ok(())
}
