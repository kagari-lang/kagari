//! Stateful randomized stress suites for:
//! 1. Async task scheduling (`join`, `try_join`, `TaskScope`, out-of-order completion,
//!    mid-flight task cancellation, and cooperative `CancellationToken` loops) under GC stress.
//! 2. Synchronous Host reentry (multi-depth script -> host -> script recursion,
//!    `HostBorrowConflict` enforcement, host trap unwinding and loan cleanup) under GC stress.

use std::{
    slice,
    sync::{Arc, Mutex},
};

use kagari::{
    JitMode,
    engine::{
        core_engine,
        source::{ArtifactOptions, SourceSession, export, prepare},
        with_jit,
    },
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::{artifact::CompactArtifact, verify::VerifiedCompactProgram};
use kagari_exec::declarations::{
    FnDecl, NativeDeclaration, TypeDeclaration, TypeDef, TypeDefKind,
    callable::CallableImplementation,
    executable::ExecutableModule,
    host::{
        HostCallPolicy, HostFunctionEffects, HostPassingStyle, HostReflectionPolicy,
        HostTypeOwnership, HostTypePolicy,
    },
};
use kagari_runtime::{
    compact::{
        CompactProviders, Completion, Declared, DriveStatus, Engine, FutureRoot, HostCtx,
        HostDeclaration, HostFn, HostPackage, HostRoot, HostSchema, NativeFault, NativeRef,
        RuntimeLimits, SharedHost, Task, TypedFunc, UniqueHost,
    },
    error::RuntimeErrorKind,
};
use kagari_source::{
    package::{PackageEnvironment, PackageScope},
    source::SourceFile,
    source_database::{CapturedSource, SourceDatabase},
};
use kagari_types::{
    declaration::{FnSignatureCore, Param},
    scalar::BuiltinType,
    ty::Ty,
};

use crate::execution::every_collection;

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

    fn bool(&mut self) -> bool {
        (self.next_u64() & 1) == 1
    }
}

const ASYNC_SOURCE: &str = r#"use core::future::Future;
use core::result::{Err, Ok, Result};
use core::task::{join, try_join};

struct Cell {
    var v: i32,
}

pub async fn join_pair(left: Future<i32>, right: Future<i32>, tag: i32) -> i32 {
    val before = Cell { v: tag };
    val (a, b) = join(left, right).await;
    val after = Cell { v: before.v + 1 };
    a * 100 + b + after.v
}

async fn maybe_fail(input: Future<i32>, should_fail: bool, err_code: i32) -> Result<i32, i32> {
    val v = input.await;
    if should_fail {
        Err(err_code + v)
    } else {
        Ok(v)
    }
}

pub async fn try_join_pair(
    left: Future<i32>,
    right: Future<i32>,
    fail_left: bool,
    fail_right: bool,
    err_base: i32,
) -> i32 {
    val box_before = Cell { v: err_base };
    match try_join(
        maybe_fail(left, fail_left, box_before.v + 100),
        maybe_fail(right, fail_right, box_before.v + 200),
    ).await {
        Ok((a, b)) => a * 10 + b + box_before.v,
        Err(code) => -code,
    }
}

pub async fn scoped_leaf(input: Future<i32>, add: i32) -> i32 {
    val c = Cell { v: add };
    val v = input.await;
    v + c.v
}

pub async fn cancel_loop(gate: Future<i32>, bound: i32) -> i32 {
    val start = gate.await;
    var i = 0;
    var acc = start;
    while i < bound {
        val c = Cell { v: i };
        acc = acc.wrapping_add(c.v);
        i = i + 1;
    };
    acc
}

fn main() -> i32 { 0 }
"#;

#[derive(Default)]
pub struct AsyncReport {
    pub seeds: u64,
    pub tasks_completed: u64,
    pub tasks_cancelled: u64,
    pub try_join_retirements: u64,
    pub reentry_calls: u64,
    pub borrow_conflicts: u64,
    pub trap_recoveries: u64,
    pub gc_collections: u64,
}

enum PendingKind {
    Join {
        task: Task<i32>,
        left: Option<Completion<i32>>,
        right: Option<Completion<i32>>,
        left_val: Option<i32>,
        right_val: Option<i32>,
        tag: i32,
    },
    TryJoin {
        task: Task<i32>,
        left: Option<Completion<i32>>,
        right: Option<Completion<i32>>,
        left_val: Option<i32>,
        right_val: Option<i32>,
        fail_left: bool,
        fail_right: bool,
        err_base: i32,
        first_failed_code: Option<i32>,
    },
    Scoped {
        task: Task<i32>,
        gate: Option<Completion<i32>>,
        gate_val: Option<i32>,
        add: i32,
    },
}

fn compile_async_program(cancel: &CancellationToken) -> VerifiedCompactProgram {
    let session =
        SourceSession::core(Some("/async-stress"), cancel).expect("closed Core source session");
    let checked = session
        .compile_source(SourceFile::new("memory:///async_stress.kgr", ASYNC_SOURCE))
        .expect("compile async stress source");
    let mut options = ArtifactOptions::default().with_overflow_checks(true);
    options.lowering.cancel = cancel.clone();
    prepare(&checked, &options.lowering).expect("prepare async stress compact program")
}

fn run_async_part(seed: u64, gc_stress: bool, report: &mut AsyncReport) {
    let cancel = CancellationToken::default();
    let product = compile_async_program(&cancel);

    for use_jit in [false, true] {
        let mut rng = Rng::new(seed ^ if use_jit { 0x1111_2222 } else { 0 });
        let base = core_engine(&cancel).expect("core engine");
        let engine = if use_jit {
            with_jit(base, JitMode::Eager).expect("cranelift jit")
        } else {
            base
        };
        let resealed = VerifiedCompactProgram::new(product.program().clone(), &cancel).unwrap();
        let program = engine.link(resealed, &cancel).unwrap();
        let mut actor = program.runtime(RuntimeLimits {
            max_stack_bytes: 512 * 1024,
            max_heap_bytes: 4 * 1024 * 1024,
        });
        if gc_stress {
            actor.set_gc_stress(every_collection());
        }

        let join_pair = program
            .bind_async::<(FutureRoot<i32>, FutureRoot<i32>, i32), i32>("join_pair")
            .unwrap();
        let try_join_pair = program
            .bind_async::<(FutureRoot<i32>, FutureRoot<i32>, bool, bool, i32), i32>("try_join_pair")
            .unwrap();
        let scoped_leaf = program
            .bind_async::<(FutureRoot<i32>, i32), i32>("scoped_leaf")
            .unwrap();
        let cancel_loop = program
            .bind_async::<(FutureRoot<i32>, i32), i32>("cancel_loop")
            .unwrap();

        let scope = actor.task_scope();
        let mut active: Vec<PendingKind> = Vec::new();
        let count = 6 + rng.range_usize(4);
        for _ in 0..count {
            match rng.range_usize(3) {
                0 => {
                    let (lf, lc) = actor.pending::<i32>().unwrap();
                    let (rf, rc) = actor.pending::<i32>().unwrap();
                    let tag = rng.range_i32(-20, 20);
                    let task = actor
                        .submit_with_cancel(join_pair, (&lf, &rf, tag), &cancel)
                        .unwrap();
                    active.push(PendingKind::Join {
                        task,
                        left: Some(lc),
                        right: Some(rc),
                        left_val: None,
                        right_val: None,
                        tag,
                    });
                }
                1 => {
                    let (lf, lc) = actor.pending::<i32>().unwrap();
                    let (rf, rc) = actor.pending::<i32>().unwrap();
                    let fail_left = rng.bool();
                    let fail_right = rng.bool();
                    let err_base = rng.range_i32(1, 50);
                    let task = actor
                        .submit_with_cancel(
                            try_join_pair,
                            (&lf, &rf, fail_left, fail_right, err_base),
                            &cancel,
                        )
                        .unwrap();
                    active.push(PendingKind::TryJoin {
                        task,
                        left: Some(lc),
                        right: Some(rc),
                        left_val: None,
                        right_val: None,
                        fail_left,
                        fail_right,
                        err_base,
                        first_failed_code: None,
                    });
                }
                _ => {
                    let (gf, gc) = actor.pending::<i32>().unwrap();
                    let add = rng.range_i32(-30, 30);
                    let future = actor
                        .create_future(scoped_leaf, (&gf, add), &cancel)
                        .unwrap();
                    let task = scope.spawn(&mut actor, &future).unwrap();
                    active.push(PendingKind::Scoped {
                        task,
                        gate: Some(gc),
                        gate_val: None,
                        add,
                    });
                }
            }
        }

        // Initial drive parks all submitted tasks on their pending gates.
        assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);

        while !active.is_empty() {
            let idx = rng.range_usize(active.len());
            // Occasionally cancel a task mid-flight and verify its pending gates retire cleanly.
            if rng.range_usize(7) == 0 {
                let removed = active.swap_remove(idx);
                match removed {
                    PendingKind::Join {
                        task, left, right, ..
                    }
                    | PendingKind::TryJoin {
                        task, left, right, ..
                    } => {
                        task.cancel();
                        let _ = actor.drive_ready().unwrap();
                        if let Some(c) = left {
                            assert!(
                                !c.complete(1).unwrap(),
                                "ASYNC-STRESS seed={seed} jit={use_jit}: cancelled task left gate still live"
                            );
                        }
                        if let Some(c) = right {
                            assert!(
                                !c.complete(2).unwrap(),
                                "ASYNC-STRESS seed={seed} jit={use_jit}: cancelled task right gate still live"
                            );
                        }
                        let outcome = task.outcome().unwrap();
                        let err = outcome.result().unwrap_err();
                        assert_eq!(err.kind(), RuntimeErrorKind::Cancelled, "{err}");
                        report.tasks_cancelled += 1;
                    }
                    PendingKind::Scoped { task, gate, .. } => {
                        task.cancel();
                        let _ = actor.drive_ready().unwrap();
                        if let Some(c) = gate {
                            assert!(
                                !c.complete(1).unwrap(),
                                "ASYNC-STRESS seed={seed} jit={use_jit}: cancelled scoped task gate still live"
                            );
                        }
                        let outcome = task.outcome().unwrap();
                        let err = outcome.result().unwrap_err();
                        assert_eq!(err.kind(), RuntimeErrorKind::Cancelled, "{err}");
                        report.tasks_cancelled += 1;
                    }
                }
                continue;
            }

            let mut done = false;
            match &mut active[idx] {
                PendingKind::Join {
                    task,
                    left,
                    right,
                    left_val,
                    right_val,
                    tag,
                } => {
                    let pick_left = match (left.is_some(), right.is_some()) {
                        (true, true) => rng.bool(),
                        (true, false) => true,
                        (false, true) => false,
                        (false, false) => unreachable!(),
                    };
                    let val = rng.range_i32(-25, 25);
                    if pick_left {
                        assert!(left.take().unwrap().complete(val).unwrap());
                        *left_val = Some(val);
                    } else {
                        assert!(right.take().unwrap().complete(val).unwrap());
                        *right_val = Some(val);
                    }
                    let _ = actor.drive_ready().unwrap();
                    if let (Some(a), Some(b)) = (*left_val, *right_val) {
                        let got = task.outcome().unwrap().result().unwrap();
                        assert_eq!(
                            got,
                            a * 100 + b + *tag + 1,
                            "ASYNC-STRESS seed={seed} jit={use_jit}: join_pair mismatch"
                        );
                        report.tasks_completed += 1;
                        done = true;
                    } else {
                        assert!(task.outcome().is_none());
                    }
                }
                PendingKind::TryJoin {
                    task,
                    left,
                    right,
                    left_val,
                    right_val,
                    fail_left,
                    fail_right,
                    err_base,
                    first_failed_code,
                } => {
                    let pick_left = match (left.is_some(), right.is_some()) {
                        (true, true) => rng.bool(),
                        (true, false) => true,
                        (false, true) => false,
                        (false, false) => unreachable!(),
                    };
                    let val = rng.range_i32(1, 25);
                    if pick_left {
                        assert!(left.take().unwrap().complete(val).unwrap());
                        *left_val = Some(val);
                        if *fail_left && first_failed_code.is_none() {
                            *first_failed_code = Some(*err_base + 100 + val);
                        }
                    } else {
                        assert!(right.take().unwrap().complete(val).unwrap());
                        *right_val = Some(val);
                        if *fail_right && first_failed_code.is_none() {
                            *first_failed_code = Some(*err_base + 200 + val);
                        }
                    }
                    let _ = actor.drive_ready().unwrap();
                    if let Some(code) = *first_failed_code {
                        let got = task.outcome().unwrap().result().unwrap();
                        assert_eq!(
                            got, -code,
                            "ASYNC-STRESS seed={seed} jit={use_jit}: try_join error code mismatch"
                        );
                        // Parked sibling must have been retired immediately on failure.
                        if let Some(sib) = left.take() {
                            assert!(
                                !sib.complete(99).unwrap(),
                                "ASYNC-STRESS seed={seed} jit={use_jit}: try_join failed to retire left sibling"
                            );
                            report.try_join_retirements += 1;
                        }
                        if let Some(sib) = right.take() {
                            assert!(
                                !sib.complete(99).unwrap(),
                                "ASYNC-STRESS seed={seed} jit={use_jit}: try_join failed to retire right sibling"
                            );
                            report.try_join_retirements += 1;
                        }
                        report.tasks_completed += 1;
                        done = true;
                    } else if let (Some(a), Some(b)) = (*left_val, *right_val) {
                        let got = task.outcome().unwrap().result().unwrap();
                        assert_eq!(
                            got,
                            a * 10 + b + *err_base,
                            "ASYNC-STRESS seed={seed} jit={use_jit}: try_join ok mismatch"
                        );
                        report.tasks_completed += 1;
                        done = true;
                    } else {
                        assert!(task.outcome().is_none());
                    }
                }
                PendingKind::Scoped {
                    task,
                    gate,
                    gate_val,
                    add,
                } => {
                    let val = rng.range_i32(-25, 25);
                    assert!(gate.take().unwrap().complete(val).unwrap());
                    *gate_val = Some(val);
                    let _ = actor.drive_ready().unwrap();
                    let got = task.outcome().unwrap().result().unwrap();
                    assert_eq!(
                        got,
                        val + *add,
                        "ASYNC-STRESS seed={seed} jit={use_jit}: scoped_leaf mismatch"
                    );
                    report.tasks_completed += 1;
                    done = true;
                }
            }
            if done {
                active.swap_remove(idx);
            }
        }

        assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
        scope.close(&mut actor).unwrap();

        // Admission cancellation via `CancellationToken` rejects submit cleanly.
        let pre_cancel = CancellationToken::default();
        pre_cancel.cancel();
        let (pre_gf, _pre_gc) = actor.pending::<i32>().unwrap();
        let admit_err = actor
            .submit_with_cancel(cancel_loop, (&pre_gf, 10), &pre_cancel)
            .err()
            .expect("cancelled token must reject async submission");
        assert_eq!(admit_err.kind(), RuntimeErrorKind::Cancelled, "{admit_err}");
        report.tasks_cancelled += 1;

        // Cooperative watchdog interruption during `drive_ready()` on an async loop.
        let (gf, gc) = actor.pending::<i32>().unwrap();
        let task = actor
            .submit_with_cancel(cancel_loop, (&gf, 50_000), &cancel)
            .unwrap();
        assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);
        assert!(gc.complete(7).unwrap());
        let wd = actor.arm_watchdog();
        wd.expire();
        let drive_err = actor
            .drive_ready()
            .expect_err("expired watchdog must stop cooperative drive");
        assert_eq!(drive_err.kind(), RuntimeErrorKind::Cancelled, "{drive_err}");
        task.cancel();
        assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
        let outcome = task.outcome().unwrap();
        let err = outcome.result().unwrap_err();
        assert_eq!(err.kind(), RuntimeErrorKind::Cancelled, "{err}");
        report.tasks_cancelled += 1;

        // Actor must remain completely healthy after cancellation.
        let (gf2, gc2) = actor.pending::<i32>().unwrap();
        let recovery = actor
            .submit_with_cancel(cancel_loop, (&gf2, 5), &cancel)
            .unwrap();
        assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);
        assert!(gc2.complete(3).unwrap());
        assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
        assert_eq!(recovery.outcome().unwrap().result().unwrap(), 13);
        report.tasks_completed += 1;

        if let Some(stats) = actor.gc_stress_statistics() {
            report.gc_collections += stats.completed;
        }
    }
}

// --- Part B: Synchronous Host Reentry + Borrow-Conflict + Trap-Unwind + GC-Stress ---

struct HostBox;

impl HostDeclaration for HostBox {
    fn declaration() -> DefinitionId {
        host_mod_id()
            .child(DefinitionKind::HostType, "HostBox", 0)
            .unwrap()
    }
}

fn host_mod_id() -> DefinitionId {
    DefinitionId::root(ModuleIdentity::root("hostbox")).unwrap()
}

type RetainedBox = Arc<Mutex<Option<Arc<HostRoot<HostBox, Declared>>>>>;

struct HostBoxState {
    reenter_fn: TypedFunc<(HostRoot<HostBox, Declared>, i32, i32), i32>,
    mutate_fn: TypedFunc<(HostRoot<HostBox, Declared>,), i32>,
    retained: RetainedBox,
    writes: i32,
}

struct ReentrantStep;

impl HostFn for ReentrantStep {
    const REENTRANT: bool = true;

    type Args = (SharedHost<HostBox, HostBoxState>, i32, i32);
    type Output = i32;

    fn call<'call>(
        ctx: &mut HostCtx<'_, 'call, '_>,
        (receiver, depth, mode): (
            NativeRef<'call, SharedHost<HostBox, HostBoxState>>,
            i32,
            i32,
        ),
    ) -> Result<i32, NativeFault> {
        if mode == 2 && depth <= 0 {
            return Err(NativeFault::Failed("reentry stress trap"));
        }
        if mode == 1 && depth <= 0 {
            let (mutate_fn, root) = ctx.read(&receiver, |s| {
                (
                    s.mutate_fn,
                    s.retained.lock().unwrap().as_ref().unwrap().clone(),
                )
            })?;
            let Err(NativeFault::Execution(err)) = ctx.reenter(mutate_fn, (root.as_ref(),)) else {
                panic!("REENTRY-STRESS: unique borrow unexpectedly succeeded under shared loan");
            };
            assert_eq!(err.kind(), RuntimeErrorKind::HostBorrowConflict, "{err}");
            return Ok(77);
        }
        if depth <= 0 {
            let w = ctx.read(&receiver, |s| s.writes)?;
            return Ok(w + 10);
        }
        let (reenter_fn, root) = ctx.read(&receiver, |s| {
            (
                s.reenter_fn,
                s.retained.lock().unwrap().as_ref().unwrap().clone(),
            )
        })?;
        let inner = ctx.reenter(reenter_fn, (root.as_ref(), depth - 1, mode))?;
        Ok(inner + depth)
    }
}

struct MutateBox;

impl HostFn for MutateBox {
    type Args = (UniqueHost<HostBox, HostBoxState>,);
    type Output = i32;

    fn call<'call>(
        ctx: &mut HostCtx<'_, 'call, '_>,
        (receiver,): (NativeRef<'call, UniqueHost<HostBox, HostBoxState>>,),
    ) -> Result<i32, NativeFault> {
        ctx.write(&receiver, |s| {
            s.writes += 1;
            s.writes
        })
    }
}

const HOST_PROVIDER_SRC: &str = r#"pub host struct HostBox {}

pub native fn step(h: HostBox, depth: i32, mode: i32) -> i32;

pub native fn touch(h: HostBox) -> i32;
"#;

const REENTRY_CLIENT_SRC: &str = r#"use hostbox::{HostBox, step, touch};

struct Cell {
    var a: i32,
    var b: i32,
}

pub fn step_entry(h: HostBox, depth: i32, mode: i32) -> i32 {
    val c = Cell { a: depth + 1, b: 3 };
    val got = step(h, depth, mode);
    got + c.a + c.b
}

pub fn reenter_work(h: HostBox, depth: i32, mode: i32) -> i32 {
    val c = Cell { a: depth, b: 2 };
    val got = step(h, depth, mode);
    got + c.b
}

pub fn mutate_entry(h: HostBox) -> i32 {
    touch(h)
}

fn main() -> i32 { 0 }
"#;

fn reentry_evidence() -> ExecutableModule {
    let root = host_mod_id();
    let box_id = HostBox::declaration();
    let box_ty = Ty::host(box_id.clone());
    let i32_ty = Ty::builtin(BuiltinType::I32);
    let mk_param = |name: &str, ty: Ty| Param {
        name: name.into(),
        ty,
        mutable: false,
    };

    let step_id = root.child(DefinitionKind::Function, "step", 0).unwrap();
    let step_decl = NativeDeclaration {
        function: FnDecl {
            signature: FnSignatureCore {
                name: "step".into(),
                params: vec![
                    mk_param("h", box_ty.clone()),
                    mk_param("depth", i32_ty.clone()),
                    mk_param("mode", i32_ty.clone()),
                ],
                return_type: i32_ty.clone(),
                generic_params: vec![],
                bounds: vec![],
            },
            implementation: CallableImplementation::Native(step_id.clone()),
            method_policy: Default::default(),
            host_policy: Some(HostCallPolicy {
                passing: vec![
                    HostPassingStyle::SharedBorrow,
                    HostPassingStyle::Owned,
                    HostPassingStyle::Owned,
                ],
                effects: HostFunctionEffects {
                    may_allocate: true,
                    may_trap: true,
                    may_call_host_services: true,
                    may_mutate_host_state: true,
                    ..Default::default()
                },
            }),
        },
        declaration: step_id,
        concrete_result: None,
        callable_requirements: vec![],
    };

    let touch_id = root.child(DefinitionKind::Function, "touch", 0).unwrap();
    let touch_decl = NativeDeclaration {
        function: FnDecl {
            signature: FnSignatureCore {
                name: "touch".into(),
                params: vec![mk_param("h", box_ty)],
                return_type: i32_ty,
                generic_params: vec![],
                bounds: vec![],
            },
            implementation: CallableImplementation::Native(touch_id.clone()),
            method_policy: Default::default(),
            host_policy: Some(HostCallPolicy {
                passing: vec![HostPassingStyle::UniqueBorrow],
                effects: HostFunctionEffects {
                    may_mutate_host_state: true,
                    ..Default::default()
                },
            }),
        },
        declaration: touch_id,
        concrete_result: None,
        callable_requirements: vec![],
    };

    ExecutableModule {
        identity: root.module().clone(),
        native_declarations: vec![step_decl, touch_decl],
        native_storage: vec![],
        host_schemas: vec![TypeDeclaration {
            definition: TypeDef {
                name: "HostBox".into(),
                kind: TypeDefKind::Host(HostTypePolicy {
                    ownership: HostTypeOwnership::HostRoot,
                    reflection: HostReflectionPolicy::Hidden,
                }),
                generic_params: vec![],
                bounds: vec![],
                fields: vec![],
                variants: vec![],
            },
            declaration: box_id,
        }],
        host_fields: vec![],
    }
}

fn compile_reentry_artifact(evidence: &ExecutableModule, cancel: &CancellationToken) -> Vec<u8> {
    let host_owner = &evidence.identity;
    let client_owner = ModuleIdentity::root("reentry-client");
    let packages = PackageEnvironment::new(
        [
            (host_owner.package().clone(), PackageScope::default()),
            (
                client_owner.package().clone(),
                PackageScope {
                    dependency_aliases: [("hostbox".into(), host_owner.package().clone())].into(),
                    ..PackageScope::default()
                },
            ),
        ]
        .into(),
    )
    .unwrap();
    let capture = |owner: &ModuleIdentity, text: &str| {
        SourceDatabase::default()
            .replace_captured(
                vec![CapturedSource {
                    key: format!("memory://{owner}.kgr"),
                    display_name: format!("{owner}.kgr"),
                    module: owner.clone(),
                    text: text.into(),
                }],
                packages.clone(),
                cancel,
            )
            .unwrap()
    };
    let providers = capture(host_owner, HOST_PROVIDER_SRC);
    let sources = capture(&client_owner, REENTRY_CLIENT_SRC);
    let entry = sources.module(&client_owner).unwrap().id();
    let session = SourceSession::core(None, cancel)
        .unwrap()
        .with_providers(providers, vec![evidence.clone()], cancel)
        .unwrap();
    let checked = session.compile_snapshot(sources, entry, cancel).unwrap();
    export(
        &checked,
        ArtifactOptions::default().with_overflow_checks(true),
    )
    .unwrap()
    .to_bytes(cancel)
    .unwrap()
}

fn expected_reentry_normal(depth: i32, writes: i32) -> i32 {
    // At depth d:
    // step(d): returns inner + d; reenter_work(d-1) adds +2; base (d=0) returns writes + 10.
    // Outer step_entry adds (depth + 1) + 3 = depth + 4.
    let mut val = writes + 10;
    for d in 1..=depth {
        val = val + 2 + d;
    }
    val + depth + 4
}

fn expected_reentry_conflict(depth: i32) -> i32 {
    let mut val = 77;
    for d in 1..=depth {
        val = val + 2 + d;
    }
    val + depth + 4
}

fn run_reentry_part(seed: u64, gc_stress: bool, report: &mut AsyncReport) {
    let cancel = CancellationToken::default();
    let evidence = reentry_evidence();
    let artifact_bytes = compile_reentry_artifact(&evidence, &cancel);
    for use_jit in [false, true] {
        let (base_engine, schema): (Engine, Arc<HostSchema>) = HostPackage::install_with_providers(
            CompactProviders::core(&cancel).unwrap(),
            slice::from_ref(&evidence),
            &cancel,
            |package| {
                let schema = package.bind_type::<HostBoxState>(&HostBox::declaration())?;
                package.bind_host_native::<ReentrantStep>(
                    &evidence.native_declarations[0].declaration,
                )?;
                package
                    .bind_host_native::<MutateBox>(&evidence.native_declarations[1].declaration)?;
                Ok(schema)
            },
        )
        .unwrap();
        let mut rng = Rng::new(seed ^ if use_jit { 0x5555_AAAA } else { 0x3333_CCCC });
        let engine = if use_jit {
            with_jit(base_engine, JitMode::Eager).unwrap()
        } else {
            base_engine
        };
        let (product, _) = CompactArtifact::from_bytes(&artifact_bytes, &cancel)
            .unwrap()
            .into_parts();
        let program = engine.link(product, &cancel).unwrap();
        let step_entry = program
            .bind::<(HostRoot<HostBox, Declared>, i32, i32), i32>("step_entry")
            .unwrap();
        let reenter_fn = program
            .bind::<(HostRoot<HostBox, Declared>, i32, i32), i32>("reenter_work")
            .unwrap();
        let mutate_fn = program
            .bind::<(HostRoot<HostBox, Declared>,), i32>("mutate_entry")
            .unwrap();

        let mut actor = program.runtime(RuntimeLimits {
            max_stack_bytes: 512 * 1024,
            max_heap_bytes: 256 * 1024,
        });
        if gc_stress {
            actor.set_gc_stress(every_collection());
        }

        let retained = RetainedBox::default();
        let reg = actor
            .register_host_as::<HostBox, _>(
                &schema,
                HostBoxState {
                    reenter_fn,
                    mutate_fn,
                    retained: retained.clone(),
                    writes: 0,
                },
            )
            .unwrap();
        let root = Arc::new(actor.root_host(&reg).unwrap());
        *retained.lock().unwrap() = Some(root.clone());

        let mut writes = 0i32;
        for step in 0..18 {
            let depth = rng.range_i32(0, 3);
            match rng.range_usize(4) {
                0 => {
                    // Normal nested reentry across VM/JIT + GC stress.
                    let got = actor
                        .call_with_cancel(step_entry, (root.as_ref(), depth, 0), &cancel)
                        .unwrap();
                    assert_eq!(
                        got,
                        expected_reentry_normal(depth, writes),
                        "REENTRY-STRESS seed={seed} jit={use_jit} step={step} depth={depth}"
                    );
                    report.reentry_calls += 1;
                }
                1 => {
                    // Borrow conflict inside nested reentry -> must be rejected cleanly.
                    let got = actor
                        .call_with_cancel(step_entry, (root.as_ref(), depth, 1), &cancel)
                        .unwrap();
                    assert_eq!(
                        got,
                        expected_reentry_conflict(depth),
                        "REENTRY-STRESS seed={seed} jit={use_jit} step={step} conflict depth={depth}"
                    );
                    report.borrow_conflicts += 1;
                }
                2 => {
                    // Host trap unwind across nested frames -> loans must be released!
                    let err = actor
                        .call_with_cancel(step_entry, (root.as_ref(), depth, 2), &cancel)
                        .unwrap_err();
                    assert_eq!(err.kind(), RuntimeErrorKind::HostCallFailure, "{err}");
                    writes += 1;
                    // Immediate UniqueHost call proves no leaked SharedHost loan survived unwind!
                    let after = actor
                        .call_with_cancel(mutate_fn, (root.as_ref(),), &cancel)
                        .unwrap();
                    assert_eq!(
                        after, writes,
                        "REENTRY-STRESS seed={seed} jit={use_jit} step={step}: loan leaked after trap unwind"
                    );
                    report.trap_recoveries += 1;
                }
                _ => {
                    // Direct UniqueHost mutation.
                    writes += 1;
                    let got = actor
                        .call_with_cancel(mutate_fn, (root.as_ref(),), &cancel)
                        .unwrap();
                    assert_eq!(got, writes);
                    report.reentry_calls += 1;
                }
            }
        }

        if let Some(stats) = actor.gc_stress_statistics() {
            report.gc_collections += stats.completed;
        }
    }
}

/// Run both async/cancellation and host-reentry stress parts for one deterministic seed.
pub fn run_seed(seed: u64, gc_stress: bool) -> AsyncReport {
    let mut report = AsyncReport {
        seeds: 1,
        ..AsyncReport::default()
    };
    run_async_part(seed, gc_stress, &mut report);
    run_reentry_part(seed, gc_stress, &mut report);
    report
}
