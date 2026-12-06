mod defaults;

use crate::authored_fixture;
use kagari_bytecode::artifact::KbcArtifact;
use kagari_hir::imports::ModuleOrderError;
use kagari_runtime::{
    Runtime, module::VerifiedProgram, native::binding::NativeResult, program::Program,
    task::value::TaskScope,
};
use kagari_sema::{analysis::AnalysisDatabase, program::ProgramCheckError};
use kagari_source::{diagnostic::DiagnosticKind, source_database::SourceDatabase};
use std::{
    future::Future,
    pin::pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll, Wake, Waker},
};

#[test]
fn core_without_stdlib_executes_verified_and_source_free_kbc() {
    let cancel = Default::default();
    let bytecode = authored_fixture::compile(
        "core-foundation.kgr",
        include_str!("fixtures/core-foundation.kgr"),
        &[],
    );
    let verified = VerifiedProgram::from_bytecode(bytecode.clone());
    let program = Program::from_verified(verified, &cancel).unwrap();
    assert_core_behavior(&program);

    let bytes = KbcArtifact::from_verified(bytecode, Default::default(), &cancel)
        .unwrap()
        .to_bytes()
        .unwrap();
    let decoded = KbcArtifact::from_bytes(&bytes).unwrap();
    let program = Program::from_artifact(decoded, &Default::default(), &cancel).unwrap();
    assert!(program.bytecode().source_package().is_none());
    assert_core_behavior(&program);
}

fn assert_core_behavior(program: &Program) {
    let mut runtime = Runtime::default();
    let module = runtime.load_program(program, Default::default()).unwrap();
    let root = module.root();

    let numeric = runtime
        .bind_function::<(i32,), (i32, bool)>(&root, "numeric")
        .unwrap();
    assert_eq!(runtime.call(&numeric, (-42,)).unwrap(), (-42, false));
    assert_eq!(runtime.call(&numeric, (128,)).unwrap(), (0, true));

    let integer_policies = runtime
        .bind_function::<(i8,), (Option<i8>, i8, i8, (i8, bool))>(&root, "integer_policies")
        .unwrap();
    assert_eq!(
        runtime.call(&integer_policies, (127,)).unwrap(),
        (None, -128, 127, (-128, true)),
    );
    assert_eq!(
        runtime.call(&integer_policies, (41,)).unwrap(),
        (Some(42), 42, 42, (42, false)),
    );

    let character = runtime
        .bind_function::<(u32,), (char, bool)>(&root, "character")
        .unwrap();
    assert_eq!(runtime.call(&character, (0x1f642,)).unwrap(), ('🙂', false));
    assert_eq!(runtime.call(&character, (0xd800,)).unwrap(), ('\0', true));

    let array = runtime
        .bind_function::<(u64,), (u64, i32)>(&root, "array")
        .unwrap();
    assert_eq!(runtime.call(&array, (1,)).unwrap(), (3, 22));

    let text = runtime
        .bind_function::<(String,), (String, String)>(&root, "text")
        .unwrap();
    let (default, trimmed) = runtime.call(&text, ("  café  ".to_owned(),)).unwrap();
    assert_eq!(default, "");
    assert_eq!(trimmed, "café");

    let scoped = runtime
        .bind_async_function::<(TaskScope, i32), i32>(&root, "scoped")
        .unwrap();
    let scope = runtime.create_task_scope(&module).unwrap();
    let call = runtime.call_async(&scoped, (scope.handle(), 41)).unwrap();
    assert_eq!(drive_script_task(call), 43);
}

#[derive(Default)]
struct TaskWake(AtomicBool);

impl Wake for TaskWake {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.0.store(true, Ordering::Relaxed);
    }
}

fn drive_script_task(call: impl Future<Output = NativeResult<i32>>) -> i32 {
    let signal = Arc::new(TaskWake::default());
    let wake = Waker::from(signal.clone());
    let mut cx = Context::from_waker(&wake);
    let mut call = pin!(call);
    // The fixture has no external producers, so a pending turn must wake locally.
    for _ in 0..32 {
        match call.as_mut().poll(&mut cx) {
            Poll::Ready(value) => return value.unwrap(),
            Poll::Pending => assert!(
                signal.0.swap(false, Ordering::Relaxed),
                "script-only task returned Pending without requesting another turn",
            ),
        }
    }
    panic!("script-only task did not complete in 32 turns");
}

#[test]
fn core_without_stdlib_rejects_optional_library_imports() {
    let cancel = Default::default();
    let (input, root) = authored_fixture::input(
        &mut SourceDatabase::default(),
        "stdlib-unavailable.kgr",
        include_str!("fixtures/stdlib-unavailable.kgr"),
        &[],
    );
    let snapshot = AnalysisDatabase::default()
        .snapshot(input, &cancel)
        .unwrap();
    let file = snapshot.file(root).unwrap();
    let identity = file.source().module_identity();
    let error = snapshot
        .check_program(root, &cancel)
        .expect_err("core-only source must not resolve optional library imports");
    assert!(
        matches!(&error, ProgramCheckError::Graph(ModuleOrderError::InvalidImports(module)) if module == identity),
        "expected invalid imports in the core-only client, got {error:?}",
    );

    let diagnostics = &snapshot
        .module_graph()
        .node(identity)
        .unwrap()
        .imports
        .diagnostics;
    for expected in [
        "std::math::FloatMath",
        "std::collections::List",
        "std::io::println",
    ] {
        assert!(
            diagnostics.iter().any(|diagnostic| {
                matches!(&diagnostic.kind, DiagnosticKind::UnknownName { name } if name == expected)
            }),
            "missing unresolved import diagnostic for {expected}: {diagnostics:?}",
        );
    }
}

#[test]
fn core_without_stdlib_rejects_sin_with_core_num_in_scope() {
    let cancel = Default::default();
    let (input, root) = authored_fixture::input(
        &mut SourceDatabase::default(),
        "core-num-no-sin.kgr",
        include_str!("fixtures/core-num-no-sin.kgr"),
        &[],
    );
    let error = AnalysisDatabase::default()
        .snapshot(input, &cancel)
        .unwrap()
        .check_program(root, &cancel)
        .expect_err("core::num must not make sin available");
    let ProgramCheckError::Diagnostics(diagnostics) = error else {
        panic!("expected a method lookup error, got {error:?}");
    };
    assert!(
        diagnostics.iter().any(|entry| {
            entry.file == root
                && matches!(&entry.diagnostic.kind, DiagnosticKind::UnknownName { name } if name == "sin")
        }),
        "missing unresolved method diagnostic for sin: {diagnostics:?}",
    );
}
