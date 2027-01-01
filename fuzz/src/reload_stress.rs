//! Stateful model-based hot-reload stress testing and consecutive-reload soak.
//!
//! Exercises the real source-to-patch-to-`publish` pipeline across VM, Cranelift JIT,
//! and GC-stress actors, validating call selection for ordinary calls, retained closures,
//! parked `async` futures, boxed trait interfaces, generics, persistent statics, and
//! clean rejection of unauthorized or incompatible patches.

use std::{collections::HashSet, time::Instant};

use kagari::{
    JitMode,
    engine::{
        core_engine,
        source::{ArtifactOptions, SourceSession, prepare},
        with_jit,
    },
};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_bytecode::verify::VerifiedCompactProgram;
use kagari_compiler::{
    bytecode::compact_emit::emit_patch,
    source::{
        admission::{Baseline, CheckedCompilation},
        lower::instances::MirLoweringOptions,
        program::lower_changes,
    },
};
use kagari_runtime::compact::{
    Completion, DriveStatus, FutureRoot, Runtime, RuntimeLimits, SharedProgram, Task,
};
use kagari_sema::program::CheckedProgram;
use kagari_source::source::SourceFile;

use crate::execution::every_collection;

const URI: &str = "memory:///reload_stress.kgr";

fn source_for_version(v: i32, bad_signature: bool) -> String {
    let current_decl = if bad_signature {
        format!("pub fn current() -> i64 {{ {}i64 }}", i64::from(v) * 11)
    } else {
        "pub fn current() -> i32 { rules::bonus() }".to_owned()
    };
    let bonus = v * 11;
    let body_mark = v * 1000;
    let resume_mark = v * 10;
    let gen_mark = v * 100;
    format!(
        r#"use core::future::Future;
use core::option::{{None, Option, Some}};

mod rules {{
    pub fn bonus() -> i32 {{
        {bonus}
    }}
}}

struct Pair {{
    var a: i32,
    var b: i32,
}}

trait Scorer {{
    fn score(self, x: i32) -> i32;
}}

struct Scaled {{
    val k: i32,
}}

impl Scorer for Scaled {{
    fn score(self, x: i32) -> i32 {{
        self.k * x + current()
    }}
}}

static var TOTAL: i32 = 0;
static var STATE: Option<Pair> = None;
static var C0: Option<fn() -> i32> = None;
static var C1: Option<fn() -> i32> = None;
static var C2: Option<fn() -> i32> = None;
static var SCORER: Option<Scorer> = None;

{current_decl}

pub fn bump(delta: i32) -> i32 {{
    TOTAL = TOTAL + delta;
    match STATE {{
        Some(p) => {{
            p.a = p.a + delta;
            p.b = p.b + 1;
        }},
        None => {{
            STATE = Some(Pair {{ a: delta, b: 1 }});
        }},
    }};
    TOTAL
}}

pub fn pair_sum() -> i32 {{
    match STATE {{
        Some(p) => p.a + p.b,
        None => 0,
    }}
}}

pub fn save_closure(slot: i32, seed: i32) {{
    val f: fn() -> i32 = || {body_mark} + seed + current();
    if slot == 0 {{
        C0 = Some(f);
    }} else if slot == 1 {{
        C1 = Some(f);
    }} else {{
        C2 = Some(f);
    }};
}}

pub fn call_closure(slot: i32) -> i32 {{
    val picked = if slot == 0 {{
        C0
    }} else if slot == 1 {{
        C1
    }} else {{
        C2
    }};
    match picked {{
        Some(f) => f(),
        None => -1,
    }}
}}

pub fn clear_closures() {{
    C0 = None;
    C1 = None;
    C2 = None;
}}

pub fn save_scorer(k: i32) {{
    SCORER = Some(Scaled {{ k: k }});
}}

pub fn call_scorer(x: i32) -> i32 {{
    match SCORER {{
        Some(s) => s.score(x),
        None => -1,
    }}
}}

fn generic_eval<T>(x: i32) -> i32 {{
    x + {gen_mark}
}}

pub fn eval_generic(x: i32) -> i32 {{
    generic_eval::<Pair>(x)
}}

pub async fn work(x: i32, gate: Future<i32>) -> i32 {{
    val before = {body_mark} + x + current();
    val reply = gate.await;
    before + reply + {resume_mark} + current()
}}

fn main() -> i32 {{
    TOTAL
}}
"#
    )
}

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_add(0x9E37_79B9_7F4A_7C15))
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn range_usize(&mut self, upper_exclusive: usize) -> usize {
        (self.next_u64() as usize) % upper_exclusive
    }

    fn range_i32(&mut self, low: i32, high_inclusive: i32) -> i32 {
        let span = (high_inclusive - low + 1) as u64;
        low + (self.next_u64() % span) as i32
    }
}

struct PatchProducer {
    session: SourceSession,
    previous: CheckedProgram,
    baseline: Baseline,
    owners: HashSet<ModuleIdentity>,
    options: MirLoweringOptions,
}

impl PatchProducer {
    fn new(initial_source: &str, cancel: &CancellationToken) -> (Self, VerifiedCompactProgram) {
        let session = SourceSession::core(Some("/reload-stress"), cancel)
            .expect("closed Core source session");
        let checked = session
            .compile_source(SourceFile::new(URI, initial_source))
            .expect("compile initial reload source");
        let mut artifact_options = ArtifactOptions::default().with_overflow_checks(true);
        artifact_options.lowering.cancel = cancel.clone();
        let product = prepare(&checked, &artifact_options.lowering).expect("prepare initial");
        let previous = checked.program().clone();
        let baseline = CheckedCompilation::from_program(&previous, cancel)
            .expect("admit initial compilation")
            .baseline(cancel)
            .expect("build initial baseline");
        let root = checked.module_identity().clone();
        let rules =
            ModuleIdentity::new(root.package().as_str(), ["rules"]).expect("rules module identity");
        let owners = HashSet::from([root, rules]);
        let producer = Self {
            session,
            previous,
            baseline,
            owners,
            options: artifact_options.lowering,
        };
        (producer, product)
    }

    fn publish_source(
        &mut self,
        program: &SharedProgram,
        text: &str,
        authorize: bool,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        let base = program.patch_base();
        let directory = base.directory().map_err(|e| format!("directory: {e}"))?;
        let input = self
            .session
            .analyze_source(SourceFile::new(URI, text), cancel)
            .map_err(|e| format!("analyze: {e}"))?;
        let (checked, changes) = input
            .snapshot()
            .check_update(input.root(), &self.previous, cancel)
            .map_err(|e| format!("check_update: {e:?}"))?;
        let compilation =
            CheckedCompilation::for_changes(&checked, &self.baseline, &changes, cancel)
                .map_err(|e| format!("for_changes: {e:?}"))?;
        let mir = lower_changes(&compilation, &self.options, directory, &changes)
            .map_err(|e| format!("lower_changes: {e:?}"))?;
        let patch = emit_patch(&mir, directory, self.options.optimization.level, cancel)
            .map_err(|e| format!("emit_patch: {e}"))?
            .patch;
        let bytes = patch
            .encode(directory.predecessor(), cancel)
            .map_err(|e| format!("encode: {e}"))?;
        let next_baseline = compilation
            .baseline(cancel)
            .map_err(|e| format!("next_baseline: {e:?}"))?;
        let empty = HashSet::new();
        let owners = if authorize { &self.owners } else { &empty };
        let update = base
            .prepare_bytes(&bytes, owners, cancel)
            .map_err(|e| format!("prepare_bytes: {e}"))?;
        program
            .publish(update)
            .map_err(|e| format!("publish: {e}"))?;
        self.previous = checked;
        self.baseline = next_baseline;
        Ok(())
    }
}

struct PendingWork {
    task: Task<i32>,
    gate: Completion<i32>,
    created_version: i32,
    pre_await: i32,
}

#[derive(Default)]
pub struct ReloadReport {
    pub seeds: u64,
    pub actions: u64,
    pub publishes: u64,
    pub rejected_patches: u64,
    pub futures_resumed: u64,
    pub jit_post_reload_checks: u64,
    pub gc_collections: u64,
}

fn build_shared_program(
    product: VerifiedCompactProgram,
    use_jit: bool,
    cancel: &CancellationToken,
) -> SharedProgram {
    let base = core_engine(cancel).expect("core engine");
    let engine = if use_jit {
        with_jit(base, JitMode::Eager).expect("cranelift jit")
    } else {
        base
    };
    engine
        .link(product, cancel)
        .expect("link reload program")
        .into_shared()
}

/// Run one deterministic stateful hot-reload stress scenario on both VM and Cranelift JIT.
pub fn run_seed(seed: u64, rounds: usize, gc_stress: bool) -> ReloadReport {
    let mut report = ReloadReport {
        seeds: 1,
        ..ReloadReport::default()
    };
    let cancel = CancellationToken::default();
    for use_jit in [false, true] {
        let mut rng = Rng::new(seed ^ if use_jit { 0xA5A5_5A5A } else { 0 });
        let v1 = source_for_version(1, false);
        let (mut producer, product) = PatchProducer::new(&v1, &cancel);
        let shared = build_shared_program(product, use_jit, &cancel);
        let limits = RuntimeLimits {
            max_stack_bytes: 512 * 1024,
            max_heap_bytes: 4 * 1024 * 1024,
        };
        let mut actor = shared.runtime(limits);
        if gc_stress {
            actor.set_gc_stress(every_collection());
        }

        let current_fn = shared.bind::<(), i32>("current").unwrap();
        let bump_fn = shared.bind::<(i32,), i32>("bump").unwrap();
        let pair_sum_fn = shared.bind::<(), i32>("pair_sum").unwrap();
        let save_closure_fn = shared.bind::<(i32, i32), ()>("save_closure").unwrap();
        let call_closure_fn = shared.bind::<(i32,), i32>("call_closure").unwrap();
        let save_scorer_fn = shared.bind::<(i32,), ()>("save_scorer").unwrap();
        let call_scorer_fn = shared.bind::<(i32,), i32>("call_scorer").unwrap();
        let eval_generic_fn = shared.bind::<(i32,), i32>("eval_generic").unwrap();
        let work_fn = shared
            .bind_async::<(i32, FutureRoot<i32>), i32>("work")
            .unwrap();

        let mut version: i32 = 1;
        let mut total: i32 = 0;
        let mut pair_b: i32 = 0;
        let mut closures: [Option<(i32, i32)>; 3] = [None, None, None];
        let mut scorer_k: Option<i32> = None;
        let mut parked: Vec<PendingWork> = Vec::new();

        for step in 0..rounds {
            report.actions += 1;
            let op = rng.range_usize(10);
            match op {
                0 | 1 => {
                    // Publish a brand-new compatible revision via real source patch pipeline.
                    let next = version + 1;
                    let src = source_for_version(next, false);
                    producer
                        .publish_source(&shared, &src, true, &cancel)
                        .unwrap_or_else(|err| {
                            panic!(
                                "RELOAD-STRESS seed={seed} jit={use_jit} step={step} publish v{next} failed: {err}"
                            )
                        });
                    version = next;
                    report.publishes += 1;
                    if use_jit {
                        actor.start_backend_observation();
                        assert_eq!(actor.call(current_fn, ()).unwrap(), version * 11);
                        assert_eq!(
                            actor.call(eval_generic_fn, (7,)).unwrap(),
                            7 + version * 100
                        );
                        let counts = actor
                            .take_backend_observation()
                            .expect("backend observation enabled");
                        assert!(
                            counts.jit > 0 && counts.interpreted == 0,
                            "RELOAD-STRESS seed={seed} step={step} v={version}: post-reload JIT fallback detected (jit={} interpreted={})",
                            counts.jit,
                            counts.interpreted
                        );
                        report.jit_post_reload_checks += 1;
                    }
                }
                2 => {
                    // Reject unauthorized patch owner without disturbing live state.
                    let src = source_for_version(version + 1, false);
                    let res = producer.publish_source(&shared, &src, false, &cancel);
                    assert!(
                        res.is_err(),
                        "RELOAD-STRESS seed={seed} jit={use_jit} step={step}: unauthorized patch must fail"
                    );
                    report.rejected_patches += 1;
                }
                3 => {
                    // Reject incompatible public signature change without disturbing live state.
                    let src = source_for_version(version + 1, true);
                    let res = producer.publish_source(&shared, &src, true, &cancel);
                    assert!(
                        res.is_err(),
                        "RELOAD-STRESS seed={seed} jit={use_jit} step={step}: incompatible signature patch must fail"
                    );
                    report.rejected_patches += 1;
                }
                4 => {
                    // Mutate persistent scalar + managed static state.
                    let delta = rng.range_i32(-15, 15);
                    total += delta;
                    pair_b += 1;
                    let got = actor.call(bump_fn, (delta,)).unwrap();
                    assert_eq!(
                        got, total,
                        "RELOAD-STRESS seed={seed} jit={use_jit} step={step}: static TOTAL mismatch"
                    );
                }
                5 => {
                    // Save closure in one of 3 slots at current version.
                    let slot = rng.range_usize(3);
                    let val_seed = rng.range_i32(-50, 50);
                    actor
                        .call(save_closure_fn, (slot as i32, val_seed))
                        .unwrap();
                    closures[slot] = Some((version, val_seed));
                }
                6 => {
                    // Invoke a saved closure and verify pinned body + current inner call.
                    let slot = rng.range_usize(3);
                    let got = actor.call(call_closure_fn, (slot as i32,)).unwrap();
                    let expected = match closures[slot] {
                        Some((v_created, s)) => v_created * 1000 + s + version * 11,
                        None => -1,
                    };
                    assert_eq!(
                        got, expected,
                        "RELOAD-STRESS seed={seed} jit={use_jit} step={step} slot={slot} v={version}: closure call-selection drift"
                    );
                }
                7 => {
                    // Start & park an async Future at `version`, surviving subsequent reloads!
                    if parked.len() < 4 {
                        let x = rng.range_i32(-30, 30);
                        let (future_root, gate) = actor.pending::<i32>().unwrap();
                        let task = actor
                            .submit_with_cancel(work_fn, (x, &future_root), &cancel)
                            .unwrap();
                        assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);
                        assert!(task.outcome().is_none());
                        let pre_await = version * 1000 + x + version * 11;
                        parked.push(PendingWork {
                            task,
                            gate,
                            created_version: version,
                            pre_await,
                        });
                    }
                }
                8 => {
                    // Resume an older parked async Future at current `version`!
                    if !parked.is_empty() {
                        let idx = rng.range_usize(parked.len());
                        let item = parked.swap_remove(idx);
                        let reply = rng.range_i32(-40, 40);
                        assert!(item.gate.complete(reply).unwrap());
                        let expected_status = if parked.is_empty() {
                            DriveStatus::Idle
                        } else {
                            DriveStatus::Waiting
                        };
                        assert_eq!(actor.drive_ready().unwrap(), expected_status);
                        let got = item.task.outcome().unwrap().result().unwrap();
                        let expected =
                            item.pre_await + reply + item.created_version * 10 + version * 11;
                        assert_eq!(
                            got, expected,
                            "RELOAD-STRESS seed={seed} jit={use_jit} step={step} created={} resumed={version}: async reload drift",
                            item.created_version
                        );
                        report.futures_resumed += 1;
                    }
                }
                _ => {
                    // Exercise boxed trait interface & generic call across reloads.
                    if rng.range_usize(2) == 0 {
                        let k = rng.range_i32(-9, 9);
                        actor.call(save_scorer_fn, (k,)).unwrap();
                        scorer_k = Some(k);
                    }
                    let x = rng.range_i32(-20, 20);
                    let got_scorer = actor.call(call_scorer_fn, (x,)).unwrap();
                    let expected_scorer = match scorer_k {
                        Some(k) => k * x + version * 11,
                        None => -1,
                    };
                    assert_eq!(
                        got_scorer, expected_scorer,
                        "RELOAD-STRESS seed={seed} jit={use_jit} step={step}: trait scorer drift"
                    );
                    let got_gen = actor.call(eval_generic_fn, (x,)).unwrap();
                    assert_eq!(
                        got_gen,
                        x + version * 100,
                        "RELOAD-STRESS seed={seed} jit={use_jit} step={step}: generic reload drift"
                    );
                }
            }

            // Always verify persistent statics & current ordinary call after every action.
            assert_eq!(
                actor.call(current_fn, ()).unwrap(),
                version * 11,
                "RELOAD-STRESS seed={seed} jit={use_jit} step={step}: current() call-selection drift"
            );
            assert_eq!(
                actor.call(pair_sum_fn, ()).unwrap(),
                total + pair_b,
                "RELOAD-STRESS seed={seed} jit={use_jit} step={step}: managed static Pair state drift"
            );
        }

        // Drain all remaining parked futures at the final version.
        while let Some(item) = parked.pop() {
            let reply = rng.range_i32(-10, 10);
            assert!(item.gate.complete(reply).unwrap());
            let expected_status = if parked.is_empty() {
                DriveStatus::Idle
            } else {
                DriveStatus::Waiting
            };
            assert_eq!(actor.drive_ready().unwrap(), expected_status);
            let got = item.task.outcome().unwrap().result().unwrap();
            let expected = item.pre_await + reply + item.created_version * 10 + version * 11;
            assert_eq!(got, expected);
            report.futures_resumed += 1;
        }

        if let Some(stats) = actor.gc_stress_statistics() {
            report.gc_collections += stats.completed;
        }
    }
    report
}

pub struct SoakReport {
    pub revisions: u64,
    pub calls: u64,
    pub futures_completed: u64,
    pub jit_post_reload_checks: u64,
    pub gc_collections: u64,
    pub elapsed_ms: u64,
}

/// Consecutive hot-reload soak under a tight 2 MiB heap budget + `Every(1)` GC stress.
///
/// Creates and retires closures, trait objects, static heap state, and parked futures
/// across `revisions` consecutive Cranelift JIT hot reloads to catch heap/root leaks.
pub fn run_reload_soak(revisions: u64) -> SoakReport {
    let started = Instant::now();
    let cancel = CancellationToken::default();
    let v1 = source_for_version(1, false);
    let (mut producer, product) = PatchProducer::new(&v1, &cancel);
    let shared = build_shared_program(product, true, &cancel);
    let limits = RuntimeLimits {
        max_stack_bytes: 512 * 1024,
        max_heap_bytes: 2 * 1024 * 1024,
    };
    let mut actor: Runtime = shared.runtime(limits);
    actor.set_gc_stress(every_collection());

    let current_fn = shared.bind::<(), i32>("current").unwrap();
    let bump_fn = shared.bind::<(i32,), i32>("bump").unwrap();
    let save_closure_fn = shared.bind::<(i32, i32), ()>("save_closure").unwrap();
    let call_closure_fn = shared.bind::<(i32,), i32>("call_closure").unwrap();
    let clear_closures_fn = shared.bind::<(), ()>("clear_closures").unwrap();
    let save_scorer_fn = shared.bind::<(i32,), ()>("save_scorer").unwrap();
    let call_scorer_fn = shared.bind::<(i32,), i32>("call_scorer").unwrap();
    let eval_generic_fn = shared.bind::<(i32,), i32>("eval_generic").unwrap();
    let work_fn = shared
        .bind_async::<(i32, FutureRoot<i32>), i32>("work")
        .unwrap();

    let mut calls = 0u64;
    let mut futures_completed = 0u64;
    let mut jit_post_reload_checks = 0u64;
    let mut expected_total = 0i32;

    for rev in 1..=revisions {
        let v = rev as i32;
        if rev > 1 {
            let src = source_for_version(v, false);
            producer
                .publish_source(&shared, &src, true, &cancel)
                .unwrap_or_else(|err| panic!("RELOAD-SOAK rev={rev} publish failed: {err}"));
        }
        actor.start_backend_observation();
        assert_eq!(actor.call(current_fn, ()).unwrap(), v * 11);
        assert_eq!(actor.call(eval_generic_fn, (7,)).unwrap(), 7 + v * 100);
        let counts = actor
            .take_backend_observation()
            .expect("backend observation enabled");
        assert!(
            counts.jit > 0 && counts.interpreted == 0,
            "RELOAD-SOAK rev={rev}: post-reload JIT fallback detected (jit={} interpreted={})",
            counts.jit,
            counts.interpreted
        );
        jit_post_reload_checks += 1;
        expected_total += 1;
        assert_eq!(actor.call(bump_fn, (1,)).unwrap(), expected_total);
        actor.call(save_closure_fn, (0, v)).unwrap();
        assert_eq!(
            actor.call(call_closure_fn, (0,)).unwrap(),
            v * 1000 + v + v * 11
        );
        actor.call(save_scorer_fn, (3,)).unwrap();
        assert_eq!(actor.call(call_scorer_fn, (5,)).unwrap(), 15 + v * 11);
        calls += 7;

        let (gate_root, gate) = actor.pending::<i32>().unwrap();
        let task = actor
            .submit_with_cancel(work_fn, (2, &gate_root), &cancel)
            .unwrap();
        assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);
        assert!(gate.complete(9).unwrap());
        assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
        let got = task.outcome().unwrap().result().unwrap();
        assert_eq!(got, (v * 1000 + 2 + v * 11) + 9 + v * 10 + v * 11);
        futures_completed += 1;

        if rev % 8 == 0 {
            actor.call(clear_closures_fn, ()).unwrap();
            calls += 1;
        }
    }

    let gc_collections = actor
        .gc_stress_statistics()
        .map(|s| s.completed)
        .unwrap_or(0);
    SoakReport {
        revisions,
        calls,
        futures_completed,
        jit_post_reload_checks,
        gc_collections,
        elapsed_ms: started.elapsed().as_millis() as u64,
    }
}
