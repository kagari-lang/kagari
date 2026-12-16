mod defaults;

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{artifact::CompactArtifact, verify::VerifiedCompactProgram};
use kagari_compiler::{
    bytecode::compact_emit,
    source::{admission::CheckedCompilation, program::lower_program_with_demands},
};
use kagari_core_source::include_foundation;
use kagari_hir::imports::ModuleOrderError;
use kagari_runtime::{
    compact::{CompactProviders, DriveStatus, Program, StringRoot, TaskScopeRoot},
    error::RuntimeErrorKind,
};
use kagari_sema::{db::SemanticDb, program::ProgramCheckError};
use kagari_source::{
    diagnostic::DiagnosticKind,
    identity::FileId,
    source_database::{SourceDatabase, SourceLayer, SourceSnapshot},
};

const FOUNDATION: &str = include_str!("fixtures/core-foundation.kgr");

fn core_input(name: &str, text: &str, cancel: &CancellationToken) -> (SourceSnapshot, FileId) {
    let mut sources = SourceDatabase::default();
    let root = sources.set(name, text.into(), SourceLayer::Base).unwrap();
    (
        include_foundation(sources.snapshot(), cancel).unwrap(),
        root,
    )
}

#[test]
fn core_without_stdlib_executes_verified_and_source_free_kbc() {
    let cancel = CancellationToken::default();
    let (sources, root) = core_input("core-foundation.kgr", FOUNDATION, &cancel);
    let checked = SemanticDb::default()
        .snapshot(sources, &cancel)
        .unwrap()
        .check_program(root, &cancel)
        .unwrap();
    let input = CheckedCompilation::from_program(&checked, &cancel).unwrap();
    let mir = lower_program_with_demands(&input, &Default::default(), None).unwrap();
    let draft = compact_emit::emit(&mir, &cancel).unwrap();
    let code = VerifiedCompactProgram::new(draft, &cancel).unwrap();
    let artifact = CompactArtifact::from_verified(code, &cancel).unwrap();
    let bytes = artifact.to_bytes(&cancel).unwrap();
    drop(mir);
    drop(input);
    drop(checked);

    let engine = CompactProviders::core(&cancel).unwrap().into_engine();
    let program = engine.link(artifact.into_parts().0, &cancel).unwrap();
    assert_core_behavior(&program, &cancel);

    let decoded = CompactArtifact::from_bytes(&bytes, &cancel).unwrap();
    assert!(decoded.source_package().is_none());
    let program = engine.link(decoded.into_parts().0, &cancel).unwrap();
    assert_core_behavior(&program, &cancel);
}

fn assert_core_behavior(program: &Program, cancel: &CancellationToken) {
    let mut actor = program.runtime(Default::default());
    let numeric = program
        .bind::<(i32, i32, bool), bool>("check_numeric")
        .unwrap();
    for args in [(-42, -42, false), (128, 0, true)] {
        assert!(
            actor.call_with_cancel(numeric, args, cancel).unwrap(),
            "numeric {args:?}"
        );
    }

    for entry in [
        "check_overflowing_policies",
        "check_in_range_policies",
        "check_array_iteration",
        "check_range_iteration",
    ] {
        let check = program.bind::<(), bool>(entry).unwrap();
        assert!(
            actor.call_with_cancel(check, (), cancel).unwrap(),
            "{entry}"
        );
    }

    let order_int = program.bind::<(i8, i8), i32>("integer_order").unwrap();
    assert_eq!(
        actor
            .call_with_cancel(order_int, (-128, 127), cancel)
            .unwrap(),
        -1
    );
    assert_eq!(
        actor
            .call_with_cancel(order_int, (127, -128), cancel)
            .unwrap(),
        1
    );
    assert_eq!(
        actor.call_with_cancel(order_int, (-5, -5), cancel).unwrap(),
        0
    );
    let order_float = program.bind::<(f64, f64), i32>("float_order").unwrap();
    assert_eq!(
        actor
            .call_with_cancel(order_float, (-0.0, 0.0), cancel)
            .unwrap(),
        0
    );
    assert_eq!(
        actor
            .call_with_cancel(order_float, (f64::NAN, 8.0), cancel)
            .unwrap(),
        2
    );
    assert_eq!(
        actor
            .call_with_cancel(order_float, (8.0, f64::INFINITY), cancel)
            .unwrap(),
        -1
    );
    assert_eq!(
        actor
            .call_with_cancel(order_float, (8.0, f64::NEG_INFINITY), cancel)
            .unwrap(),
        1
    );

    let character = program
        .bind::<(u32, char, bool), bool>("check_character")
        .unwrap();
    for args in [(0x1f642, '🙂', false), (0xd800, '\0', true)] {
        assert!(
            actor.call_with_cancel(character, args, cancel).unwrap(),
            "character {args:?}"
        );
    }

    let array = program
        .bind::<(u64, u64, i32), bool>("check_array")
        .unwrap();
    for index in [3, u64::MAX] {
        let error = actor
            .call_with_cancel(array, (index, 3, 22), cancel)
            .unwrap_err();
        assert_eq!(error.kind(), RuntimeErrorKind::IndexOutOfBounds);
        let location = error.location().unwrap();
        assert_eq!(location.function().declaration.name(), Some("array"));
        assert!(location.source().is_some());
    }
    // A nonempty request must reach the diverging callback before
    // any attempt to materialize an impossible element.
    let generate = program.bind::<(u64,), u64>("generate_empty").unwrap();
    assert_eq!(actor.call_with_cancel(generate, (0,), cancel).unwrap(), 0);
    let error = actor.call_with_cancel(generate, (1,), cancel).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::IndexOutOfBounds);
    let span = error.location().unwrap().source().unwrap().span();
    assert_eq!(
        &FOUNDATION[span.start as usize..span.end as usize],
        "empty[i]"
    );

    let empty = program.bind::<(u64,), i32>("index_empty").unwrap();
    for (divisor, kind, site) in [
        (0, RuntimeErrorKind::ScriptTrap, "values.len() / divisor"),
        (
            2,
            RuntimeErrorKind::IndexOutOfBounds,
            "values[values.len() / divisor]",
        ),
    ] {
        let error = actor
            .call_with_cancel(empty, (divisor,), cancel)
            .unwrap_err();
        assert_eq!(error.kind(), kind);
        let location = error.location().unwrap();
        assert_eq!(location.function().declaration.name(), Some("index_empty"));
        let span = location.source().unwrap().span();
        assert_eq!(&FOUNDATION[span.start as usize..span.end as usize], site);
    }
    assert!(actor.call_with_cancel(array, (1, 3, 22), cancel).unwrap());

    let default = program.bind::<(), StringRoot>("default_text").unwrap();
    let trim = program
        .bind::<(StringRoot,), StringRoot>("trim_text")
        .unwrap();
    let input = actor.root_string("  café  ", cancel).unwrap();
    let default = actor.call_with_cancel(default, (), cancel).unwrap();
    let trimmed = actor.call_with_cancel(trim, (&input,), cancel).unwrap();
    assert_eq!(actor.string(&default).unwrap(), "");
    assert_eq!(actor.string(&trimmed).unwrap(), "café");
    let length = program.bind::<(StringRoot,), u64>("byte_length").unwrap();
    assert_eq!(
        actor.call_with_cancel(length, (&trimmed,), cancel).unwrap(),
        5
    );
    assert_eq!(
        actor.call_with_cancel(length, (&default,), cancel).unwrap(),
        0
    );

    let scoped = program
        .bind_async::<(TaskScopeRoot, i32), i32>("scoped")
        .unwrap();
    let scope = actor.task_scope();
    let handle = scope.handle(&mut actor).unwrap();
    let task = actor
        .submit_with_cancel(scoped, (&handle, 41), cancel)
        .unwrap();
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    assert_eq!(task.outcome().unwrap().result().unwrap(), 43);
}

#[test]
fn core_only_iterable_rejects_unbounded_ranges() {
    let cancel = CancellationToken::default();
    let expected = [
        "RangeFrom<i32>",
        "RangeFull",
        "RangeTo<i32>",
        "RangeToInclusive<i32>",
    ];
    let mut source = String::new();
    for (index, range) in expected.iter().enumerate() {
        source.push_str(&format!(
            "fn check_{index}(r: core::ops::{range}) {{ for _ in r {{}} }}\n"
        ));
    }
    let (input, root) = core_input("range-iterable.kgr", &source, &cancel);
    let snapshot = SemanticDb::default().snapshot(input, &cancel).unwrap();
    let error = snapshot.check_program(root, &cancel).unwrap_err();
    let ProgramCheckError::Diagnostics(diagnostics) = error else {
        panic!("expected for-loop diagnostics, got {error:?}");
    };
    let mut actual = Vec::new();
    for entry in &diagnostics {
        assert_eq!(entry.file, root, "{entry:?}");
        let DiagnosticKind::InvalidForIterable { type_name } = &entry.diagnostic.kind else {
            panic!("expected a for-loop diagnostic, got {entry:?}");
        };
        actual.push(type_name.as_str());
    }
    actual.sort_unstable();
    assert_eq!(actual, expected);
}

#[test]
fn core_without_stdlib_rejects_optional_library_imports() {
    let cancel = Default::default();
    let (input, root) = core_input(
        "stdlib-unavailable.kgr",
        include_str!("fixtures/stdlib-unavailable.kgr"),
        &cancel,
    );
    let snapshot = SemanticDb::default().snapshot(input, &cancel).unwrap();
    let file = snapshot.module(root).unwrap();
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
    let (input, root) = core_input(
        "core-num-no-sin.kgr",
        include_str!("fixtures/core-num-no-sin.kgr"),
        &cancel,
    );
    let error = SemanticDb::default()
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
