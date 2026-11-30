use crate::test_library;
use kagari_runtime::{
    Runtime, RuntimeConfig,
    error::{
        RuntimeError, RuntimeErrorKind,
        reason::{ErrorReason, IndexError},
    },
    execution::memory::GcHeapConfig,
    execution::{JitExecutionStatus, owned::DriveResult},
    frame::ExecutionFrame,
    module::{
        ExecutableModule, ModuleEpochRetention, entry::ProgramEntry, retention::RetentionOrigin,
        state::StaticState,
    },
    native::{
        adapter::Async, builder::ModuleBuilder, completion::Completion, declarations::FunctionDecl,
        future::NativeStart, types::Type,
    },
    reload::ReloadValidationError,
    session::{ExecutionEvent, ExecutionObserver},
    task::{CancellationCause, drive::TaskDriveResult},
    value::carriers::RootedValue,
};

use crate::tests::support::authored;
#[cfg(test)]
use crate::tests::support::bytecode::load_bytecode;

use crate::tests::execution::{
    common::{
        compile_print_test_bytecode, compile_test_bytecode, output_runtime, round_trip_bytecode,
        standard_runtime,
    },
    native_fixtures,
};

use kagari_bytecode::{instruction::ModuleSlot, program::BytecodeProgram};
use kagari_common::{cancellation::CancellationToken, identity::metadata::DefinitionMetadata};
use kagari_compiler::{bytecode::lower_program_to_bytecode, source::program::lower_program_to_mir};
use kagari_hir::{analysis::AnalysisDatabase, compile_input::program::CheckedCompilation};
use kagari_source::source_database::{SourceDatabase, SourceLayer};
use rstest::rstest;
use std::{
    num::NonZeroUsize,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

fn call(vm: &mut Runtime, loaded: &ExecutableModule, name: &str) -> RootedValue {
    vm.execute_module(loaded, name, vm.execution_options())
        .unwrap()
        .return_value
}

fn state(runtime: &mut Runtime, loaded: &ExecutableModule, name: &str) -> StaticState {
    let index = loaded
        .bytecode
        .module_slots
        .iter()
        .position(|slot| slot.contract.name == name)
        .unwrap();
    runtime
        .module_instance_snapshot(loaded)
        .unwrap()
        .module_slots[index]
        .clone()
}

// Keep scalar cell-state fixtures independent of the standard source catalog.
// Imported initializer dispatch also exercises the complete foundation below.
fn compile_scalar_static_bytecode(text: &str) -> DefinitionMetadata<BytecodeProgram> {
    let mut sources = SourceDatabase::default();
    let root = sources
        .set("test.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let mut analysis = AnalysisDatabase::default();
    let checked = analysis
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap()
        .check_program(root, &Default::default())
        .unwrap();
    let mir = lower_program_to_mir(
        &CheckedCompilation::from_program(&checked, &Default::default()).unwrap(),
        &Default::default(),
    )
    .unwrap();
    lower_program_to_bytecode(&mir, &Default::default())
        .unwrap()
        .into_unverified()
}

#[test]
fn source_and_decoded_statics_are_lazy_shared_on_reload_and_keep_fixed_recipes() {
    let first = compile_scalar_static_bytecode(include_str!(
        "../../../tests/fixtures/execution/static-recipes-initial.kgr"
    ));
    let second = compile_scalar_static_bytecode(include_str!(
        "../../../tests/fixtures/execution/static-recipes-added.kgr"
    ));
    let third_source = include_str!("../../../tests/fixtures/execution/static-recipes-current.kgr");
    let third = compile_scalar_static_bytecode(third_source);
    for pattern in ["count: i32 = 0", "cold: i32 = 7", "added: i32 = 5"] {
        assert_eq!(third_source.matches(pattern).count(), 1, "{pattern}");
    }
    let changed_recipes = compile_scalar_static_bytecode(
        &third_source
            .replace("count: i32 = 0", "count: i32 = 200")
            .replace("cold: i32 = 7", "cold: i32 = 900")
            .replace("added: i32 = 5", "added: i32 = 50"),
    );
    for decoded in [false, true] {
        let code = |program| {
            if decoded {
                round_trip_bytecode(program)
            } else {
                program
            }
        };
        let mut runtime = standard_runtime(Default::default());
        let old = load_bytecode(&mut runtime, "state", code(first.clone())).unwrap();
        let _old_program = old;
        let old = runtime.select_program(&_old_program).unwrap();
        let retained = runtime
            .retain_module(
                &old,
                ModuleEpochRetention::CompiledArtifact,
                RetentionOrigin::Current,
            )
            .unwrap();
        let mut vm = runtime;
        assert!(matches!(
            state(&mut vm, &old, "count"),
            StaticState::Uninitialized(_)
        ));
        assert_eq!(call(&mut vm, &old, "tick").as_i32(), Some(1));
        let candidate = vm
            .stage_reload_program(&_old_program, Some("state".into()), code(second.clone()))
            .unwrap();
        let current = candidate.module().clone();
        vm.publish_staged_reload(candidate).unwrap();
        let _current_program = _old_program.clone();
        vm.collect_garbage().unwrap();
        assert_eq!(call(&mut vm, &current, "tick").as_i32(), Some(2));
        assert_eq!(call(&mut vm, &old, "tick").as_i32(), Some(3));
        let retained_second = vm
            .retain_module(
                &current,
                ModuleEpochRetention::CompiledArtifact,
                RetentionOrigin::Current,
            )
            .unwrap();
        let candidate = vm
            .stage_reload_program(&_current_program, Some("state".into()), code(third.clone()))
            .unwrap();
        let latest = candidate.module().clone();
        vm.publish_staged_reload(candidate).unwrap();
        let _latest_program = _current_program.clone();
        vm.collect_garbage().unwrap();
        assert_eq!(call(&mut vm, &latest, "tick").as_i32(), Some(13));
        assert_eq!(call(&mut vm, &old, "tick").as_i32(), Some(23));
        assert_eq!(call(&mut vm, &current, "tick").as_i32(), Some(33));
        assert_eq!(call(&mut vm, &latest, "read_cold").as_i32(), Some(7));
        assert_eq!(call(&mut vm, &latest, "read_added").as_i32(), Some(5));
        assert!(matches!(
            state(&mut vm, &current, "unused"),
            StaticState::Uninitialized(_)
        ));
        assert!(matches!(
            vm.stage_reload_program(
                &_latest_program,
                Some("state".into()),
                code(changed_recipes.clone())
            ),
            Err(ReloadValidationError::UpdateEvidence(_))
        ));
        let fresh = load_bytecode(&mut vm, "state", code(changed_recipes.clone())).unwrap();
        let _fresh_program = fresh;
        let fresh = vm.select_program(&_fresh_program).unwrap();
        assert_ne!(fresh.id, latest.id);
        assert_eq!(call(&mut vm, &fresh, "tick").as_i32(), Some(210));
        assert_eq!(call(&mut vm, &fresh, "read_cold").as_i32(), Some(900));
        assert_eq!(call(&mut vm, &fresh, "read_added").as_i32(), Some(50));
        assert!(matches!(
            state(&mut vm, &latest, "count"),
            StaticState::Ready(value) if value.as_i32() == Some(33)
        ));
        drop(retained_second);
        drop(retained);
        assert_eq!(vm.resources().counters().current_call_depth, 0);
    }
}

#[test]
fn candidate_indirect_reads_and_writes_cannot_touch_shared_or_private_cells() {
    let source = include_str!("../../../tests/fixtures/execution/static-candidate-indirect.kgr");
    let candidate_source =
        include_str!("../../../tests/fixtures/execution/static-candidate-added.kgr");
    let mut runtime = standard_runtime(Default::default());
    let old = load_bytecode(
        &mut runtime,
        "candidate",
        compile_scalar_static_bytecode(source),
    )
    .unwrap();
    let _old_program = old;
    let old = runtime.select_program(&_old_program).unwrap();
    let mut vm = runtime;
    vm.collect_garbage().unwrap();
    let baseline = vm.gc_stats();
    assert_eq!(call(&mut vm, &old, "tick").as_i32(), Some(1));
    let staged = vm
        .stage_reload_program(
            &_old_program,
            Some("candidate".into()),
            round_trip_bytecode(compile_scalar_static_bytecode(candidate_source)),
        )
        .unwrap();
    {
        let mut _session = vm.begin_candidate_initialization(&staged).unwrap();
        let _session_options = _session.runtime_mut().execution_options();
        for entry in ["indirect_write", "indirect_read", "indirect_added"] {
            let error = _session
                .runtime_mut()
                .execute_module(staged.module(), entry, _session_options.clone())
                .unwrap_err();
            assert!(
                matches!(&error, error
                    if error.kind() == RuntimeErrorKind::ExecutionPhaseViolation
                        && error.to_string().contains("candidate cannot access static state")),
                "{error:?}"
            );
        }
    }
    assert!(matches!(
        state(&mut vm, &old, "count"),
        StaticState::Ready(value) if value.as_i32() == Some(1)
    ));
    assert!(matches!(
        state(&mut vm, &old, "cold"),
        StaticState::Uninitialized(_)
    ));
    let current = staged.module().clone();
    vm.publish_staged_reload(staged).unwrap();
    let _current_program = _old_program.clone();
    assert!(matches!(
        state(&mut vm, &current, "added"),
        StaticState::Uninitialized(_)
    ));
    assert_eq!(call(&mut vm, &current, "indirect_write").as_i32(), Some(2));
    assert_eq!(call(&mut vm, &current, "indirect_read").as_i32(), Some(7));
    assert_eq!(call(&mut vm, &current, "indirect_added").as_i32(), Some(9));
    assert_eq!(vm.resources().counters().current_call_depth, 0);
    vm.collect_garbage().unwrap();
    assert_eq!(
        vm.gc_stats().root_registrations,
        baseline.root_registrations
    );
}

#[test]
fn runtime_transfer_preserves_ready_failed_and_unstarted_recipe_ownership() {
    let source = include_str!("../../../tests/fixtures/execution/static-transfer.kgr");
    let read_body = "pub fn read() -> i32 {\n    cold\n}";
    assert_eq!(source.matches(read_body).count(), 1);
    let mut runtime = standard_runtime(Default::default());
    let old = load_bytecode(
        &mut runtime,
        "transfer",
        compile_scalar_static_bytecode(source),
    )
    .unwrap();
    let _old_program = old;
    let old = runtime.select_program(&_old_program).unwrap();
    let mut vm = runtime;
    vm.collect_garbage().unwrap();
    let baseline = vm.gc_stats();
    assert_eq!(call(&mut vm, &old, "tick").as_i32(), Some(1));
    assert!(
        vm.execute_module(&old, "fail", vm.execution_options())
            .is_err()
    );
    let staged = vm
        .stage_reload_program(
            &_old_program,
            Some("transfer".into()),
            round_trip_bytecode(compile_scalar_static_bytecode(
                &source.replace(read_body, "pub fn read() -> i32 {\n    cold + 0\n}"),
            )),
        )
        .unwrap();
    let current = staged.module().clone();
    vm.publish_staged_reload(staged).unwrap();
    let _current_program = _old_program.clone();
    let vm = std::thread::spawn(move || {
        vm.collect_garbage().unwrap();
        assert!(matches!(
            state(&mut vm, &current, "cold"),
            StaticState::Uninitialized(_)
        ));
        assert!(matches!(
            state(&mut vm, &current, "bad"),
            StaticState::Failed(_)
        ));
        assert_eq!(call(&mut vm, &current, "tick").as_i32(), Some(2));
        assert_eq!(call(&mut vm, &current, "read").as_i32(), Some(7));
        assert!(
            vm.execute_module(&current, "fail", vm.execution_options())
                .is_err()
        );
        vm.collect_garbage().unwrap();
        assert!(vm.validate_executable_module(&old).is_err());
        (vm, current)
    })
    .join()
    .unwrap();
    let (mut vm, current) = vm;
    assert_eq!(call(&mut vm, &current, "tick").as_i32(), Some(3));
    assert_eq!(vm.resources().counters().current_call_depth, 0);
    vm.collect_garbage().unwrap();
    assert_eq!(
        vm.gc_stats().root_registrations,
        baseline.root_registrations
    );
}

#[test]
fn task_cancellation_leaves_unstarted_statics_cold_and_poisoned_attempts_durable() {
    let program = compile_print_test_bytecode(include_str!(
        "../../../tests/fixtures/execution/static-task-cancel.kgr"
    ));
    for before_start in [true, false] {
        let cancellation = CancellationToken::default();
        let cancel_during_initializer = cancellation.clone();
        let mut runtime = output_runtime(Default::default(), move |cx, _, _| {
            cx.runtime_mut().collect_garbage().unwrap();
            cancel_during_initializer.cancel();
            Ok(())
        });
        let mut options = runtime.execution_options();
        options.cancellation = cancellation.clone();
        let loaded = load_bytecode(
            &mut runtime,
            "task_static",
            round_trip_bytecode(program.clone()),
        )
        .unwrap();
        let _loaded_program = loaded;
        let loaded = runtime.select_program(&_loaded_program).unwrap();
        let mut vm = runtime;
        vm.collect_garbage().unwrap();
        let baseline = vm.gc_stats();
        let factory = vm
            .execute_module(&loaded, "factory", vm.execution_options())
            .unwrap();
        let scope = vm
            .create_dispatched_task_scope(&loaded, options, Arc::new(|_| Ok(())))
            .unwrap();
        let task = vm
            .spawn_task(scope.capability(), &factory.return_value)
            .unwrap()
            .unwrap();
        let task_id = vm.task_id(&task).unwrap();
        drop(factory);
        if before_start {
            cancellation.cancel();
        }
        let mut complete = false;
        for _ in 0..100 {
            match vm
                .drive_task(&scope, task_id, NonZeroUsize::new(1).unwrap())
                .unwrap()
            {
                TaskDriveResult::Complete => {
                    complete = true;
                    break;
                }
                TaskDriveResult::Runnable => {}
                progress => panic!("unexpected task state: {progress:?}"),
            }
            assert!(!matches!(
                state(&mut vm, &loaded, "value"),
                StaticState::Initializing(_)
            ));
        }
        assert!(complete);
        let failure = vm
            .take_task_report(&scope, task_id)
            .unwrap()
            .unwrap()
            .outcome
            .unwrap_err();
        assert_eq!(failure.error.kind(), RuntimeErrorKind::Cancelled);
        assert_eq!(failure.cancellation, Some(CancellationCause::ScopeClose));
        assert!(scope.is_closed());
        drop(task);
        drop(scope);
        vm.collect_garbage().unwrap();
        if before_start {
            assert!(matches!(
                state(&mut vm, &loaded, "value"),
                StaticState::Uninitialized(_)
            ));
            assert!(matches!(
                state(&mut vm, &loaded, "attempts"),
                StaticState::Uninitialized(_)
            ));
        } else {
            assert!(matches!(
                state(&mut vm, &loaded, "value"),
                StaticState::Failed(_)
            ));
            assert_eq!(call(&mut vm, &loaded, "count").as_i32(), Some(1));
            assert!(
                vm.execute_module(&loaded, "read", vm.execution_options())
                    .is_err()
            );
            assert_eq!(call(&mut vm, &loaded, "count").as_i32(), Some(1));
        }
        assert_eq!(vm.resources().counters().current_call_depth, 0);
        vm.collect_garbage().unwrap();
        assert_eq!(
            vm.gc_stats().root_registrations,
            baseline.root_registrations
        );
    }
}

#[rstest]
#[case::scalar_catalog(false)]
#[case::foundation_catalog(true)]
fn imported_static_keeps_ready_values_and_calls_current_helpers_on_first_access(
    #[case] foundation: bool,
) {
    let source =
        include_str!("../../../tests/fixtures/execution/imported-static-current-helper.kgr");
    let helper = "fn helper() -> i32 {\n        7\n    }";
    assert_eq!(source.matches("value: i32 = helper()").count(), 1);
    assert_eq!(source.matches(helper).count(), 1);
    let compile = |source: &str| {
        round_trip_bytecode(if foundation {
            compile_test_bytecode(source)
        } else {
            compile_scalar_static_bytecode(source)
        })
    };
    let mut runtime = standard_runtime(Default::default());
    let program = load_bytecode(&mut runtime, "imports", compile(source)).unwrap();
    let old = runtime.select_program(&program).unwrap();
    assert_eq!(runtime.resources().counters().peak_call_depth, 0);
    let mut vm = runtime;
    vm.collect_garbage().unwrap();
    let baseline = vm.gc_stats();
    assert_eq!(call(&mut vm, &old, "read_ready").as_i32(), Some(7));
    let changed_expression = source.replace("value: i32 = helper()", "value: i32 = helper() + 1");
    assert!(matches!(
        vm.stage_reload_program(
            &program,
            Some("imports".into()),
            compile(&changed_expression)
        ),
        Err(ReloadValidationError::UpdateEvidence(_))
    ));
    assert_eq!(vm.select_program(&program).unwrap().key(), old.key());
    let changed_helper = source.replace(helper, "fn helper() -> i32 {\n        90\n    }");
    let staged = vm
        .stage_reload_program(&program, Some("imports".into()), compile(&changed_helper))
        .unwrap();
    let current = staged.module().clone();
    vm.publish_staged_reload(staged).unwrap();
    vm.collect_garbage().unwrap();
    assert_eq!(call(&mut vm, &current, "read_ready").as_i32(), Some(7));
    assert_eq!(call(&mut vm, &current, "read").as_i32(), Some(90));
    vm.collect_garbage().unwrap();
    assert!(vm.validate_executable_module(&old).is_err());
    assert_eq!(call(&mut vm, &current, "read").as_i32(), Some(90));
    assert_eq!(vm.resources().counters().current_call_depth, 0);
    vm.collect_garbage().unwrap();
    assert_eq!(
        vm.gc_stats().root_registrations,
        baseline.root_registrations
    );
}

#[test]
fn initialization_precedes_rhs_and_index_once_with_unused_read_effects_preserved() {
    for (declaration, assignment, result, expected) in [
        (
            "static var target: i32 = mark(1);",
            "target = mark(2);",
            "target",
            122,
        ),
        (
            "static var target: i32 = mark(1);",
            "target += mark(2);",
            "target",
            123,
        ),
        (
            "static val target: [i32] = { mark(1); [0] };",
            "target[index()] = mark(3);",
            "target[0]",
            1233,
        ),
    ] {
        let source = format!(
            r#"
            static var trace: i32 = 0;
            fn mark(x: i32) -> i32 {{ trace = trace * 10 + x; x }}
            fn index() -> u64 {{ mark(2); 0 }}
            {declaration}
            pub fn run() -> i32 {{ {assignment} trace * 10 + {result} }}
        "#
        );
        let program = compile_test_bytecode(&source);
        for decoded in [false, true] {
            let mut runtime = standard_runtime(Default::default());
            let loaded = load_bytecode(
                &mut runtime,
                "order",
                if decoded {
                    round_trip_bytecode(program.clone())
                } else {
                    program.clone()
                },
            )
            .unwrap();
            let _loaded_program = loaded;
            let loaded = runtime.select_program(&_loaded_program).unwrap();
            let mut vm = runtime;
            assert_eq!(call(&mut vm, &loaded, "run").as_i32(), Some(expected));
        }
    }
}

#[test]
fn static_projection_commit_uses_current_contents_of_the_captured_root() {
    for (binding, index_effect, rhs_effect, assignment, expected) in [
        ("val", "", "BOX.values = [10];", "=", 303),
        ("val", "", "BOX.values = [10];", "+=", 1313),
        ("var", "", "BOX = Box { values: [10] };", "=", 310),
        ("var", "BOX = Box { values: [10] };", "", "=", 310),
        ("val", "BOX.values = [10];", "", "+=", 1313),
    ] {
        let program = compile_test_bytecode(&format!(
            r#"
            struct Box {{ var values: [i32] }}
            static {binding} BOX: Box = Box {{ values: [0] }};
            static var trace: i32 = 0;
            fn index() -> u64 {{ trace = trace * 10 + 1; {index_effect} 0 }}
            fn rhs() -> i32 {{ trace = trace * 10 + 2; {rhs_effect} 3 }}
            pub fn run() -> i32 {{
                val original = BOX;
                BOX.values[index()] {assignment} rhs();
                original.values[0] * 100 + BOX.values[0]
            }}
            pub fn effects() -> i32 {{ trace }}
        "#
        ));
        for decoded in [false, true] {
            let mut runtime = standard_runtime(Default::default());
            let loaded = load_bytecode(
                &mut runtime,
                "projection",
                if decoded {
                    round_trip_bytecode(program.clone())
                } else {
                    program.clone()
                },
            )
            .unwrap();
            let _loaded_program = loaded;
            let loaded = runtime.select_program(&_loaded_program).unwrap();
            let mut vm = runtime;
            assert_eq!(
                call(&mut vm, &loaded, "run").as_i32(),
                Some(expected),
                "{binding}/{index_effect}/{rhs_effect}/{assignment}/decoded={decoded}"
            );
            assert_eq!(call(&mut vm, &loaded, "effects").as_i32(), Some(12));
        }
    }
}

#[test]
fn static_projection_bounds_are_checked_after_rhs_with_effects_preserved() {
    for (initial, replacement, succeeds) in [("[]", "[[10]]", true), ("[[0]]", "[]", false)] {
        let program = compile_test_bytecode(&format!(
            r#"
            struct Box {{ var values: [[i32]] }}
            static val BOX: Box = Box {{ values: {initial} }};
            static var trace: i32 = 0;
            fn index() -> u64 {{ trace = trace * 10 + 1; 0 }}
            fn rhs() -> i32 {{ trace = trace * 10 + 2; BOX.values = {replacement}; 3 }}
            pub fn run() -> i32 {{ BOX.values[index()][0] = rhs(); BOX.values[0][0] }}
            pub fn effects() -> i32 {{ trace }}
        "#
        ));
        for decoded in [false, true] {
            let mut runtime = standard_runtime(Default::default());
            let loaded = load_bytecode(
                &mut runtime,
                "projection_bounds",
                if decoded {
                    round_trip_bytecode(program.clone())
                } else {
                    program.clone()
                },
            )
            .unwrap();
            let _loaded_program = loaded;
            let loaded = runtime.select_program(&_loaded_program).unwrap();
            let mut vm = runtime;
            if succeeds {
                assert_eq!(call(&mut vm, &loaded, "run").as_i32(), Some(3));
            } else {
                let error = vm
                    .execute_module(&loaded, "run", vm.execution_options())
                    .unwrap_err();
                assert!(
                    matches!(
                        error.reason(),
                        ErrorReason::Index(IndexError::InvalidIndex { index: 0 })
                    ),
                    "decoded={decoded}: {error:?}"
                );
            }
            assert_eq!(call(&mut vm, &loaded, "effects").as_i32(), Some(12));
        }
    }
}

#[test]
fn cycles_and_traps_poison_only_started_cells_without_replaying_effects() {
    for cyclic in [false, true] {
        let initializer = if cyclic { "through()" } else { "1 / zero()" };
        let source = format!(
            r#"
            static var attempts: i32 = 0;
            static val good: i32 = 7;
            static val bad: i32 = initialize();
            static val indirect: i32 = read();
            fn through() -> i32 {{ indirect }}
            fn zero() -> i32 {{ 0 }}
            fn initialize() -> i32 {{ attempts += 1; val saved = good; {initializer} }}
            pub fn read() -> i32 {{ bad }}
            pub fn count() -> i32 {{ attempts }}
        "#
        );
        let program = compile_test_bytecode(&source);
        let repaired = compile_test_bytecode(&source.replace(
            "static val bad: i32 = initialize();",
            "static val bad: i32 = 42;",
        ));
        let repaired_helper = compile_test_bytecode(&source.replace(
            &format!("val saved = good; {initializer}"),
            "val saved = good; 42",
        ));
        for decoded in [false, true] {
            let mut runtime = standard_runtime(Default::default());
            let loaded = load_bytecode(
                &mut runtime,
                "poison",
                if decoded {
                    round_trip_bytecode(program.clone())
                } else {
                    program.clone()
                },
            )
            .unwrap();
            let _loaded_program = loaded;
            let loaded = runtime.select_program(&_loaded_program).unwrap();
            let mut vm = runtime;
            vm.collect_garbage().unwrap();
            let baseline = vm.gc_stats();
            assert!(
                vm.execute_module(&loaded, "read", vm.execution_options())
                    .is_err()
            );
            assert_eq!(call(&mut vm, &loaded, "count").as_i32(), Some(1));
            assert!(matches!(
                state(&mut vm, &loaded, "good"),
                StaticState::Ready(value) if value.as_i32() == Some(7)
            ));
            assert!(matches!(
                state(&mut vm, &loaded, "bad"),
                StaticState::Failed(_)
            ));
            assert!(if cyclic {
                matches!(state(&mut vm, &loaded, "indirect"), StaticState::Failed(_))
            } else {
                matches!(
                    state(&mut vm, &loaded, "indirect"),
                    StaticState::Uninitialized(_)
                )
            });
            let StaticState::Failed(original_failure) = state(&mut vm, &loaded, "bad") else {
                unreachable!()
            };
            assert!(matches!(
                vm.stage_reload_program(
                    &_loaded_program,
                    Some("poison".into()),
                    if decoded {
                        round_trip_bytecode(repaired.clone())
                    } else {
                        repaired.clone()
                    }
                ),
                Err(ReloadValidationError::UpdateEvidence(_))
            ));
            for candidate in [&program, &repaired_helper] {
                let staged = vm
                    .stage_reload_program(
                        &_loaded_program,
                        Some("poison".into()),
                        if decoded {
                            round_trip_bytecode(candidate.clone())
                        } else {
                            candidate.clone()
                        },
                    )
                    .unwrap();
                let current = staged.module().clone();
                vm.publish_staged_reload(staged).unwrap();
                vm.collect_garbage().unwrap();
                assert!(
                    vm.execute_module(&current, "read", vm.execution_options())
                        .is_err()
                );
                assert_eq!(call(&mut vm, &current, "count").as_i32(), Some(1));
                let StaticState::Failed(failure) = state(&mut vm, &current, "bad") else {
                    panic!("reload must preserve failure")
                };
                assert_eq!(failure.cause(), original_failure.cause());
            }
            vm.collect_garbage().unwrap();
            let roots_before_fresh = vm.gc_stats().root_registrations;
            let fresh = load_bytecode(
                &mut vm,
                "repaired_fresh",
                if decoded {
                    round_trip_bytecode(repaired.clone())
                } else {
                    repaired.clone()
                },
            )
            .unwrap();
            let _fresh_program = fresh;
            let fresh = vm.select_program(&_fresh_program).unwrap();
            vm.collect_garbage().unwrap();
            let fresh_publication_roots = vm.gc_stats().root_registrations - roots_before_fresh;
            assert_eq!(call(&mut vm, &fresh, "read").as_i32(), Some(42));
            assert_eq!(call(&mut vm, &fresh, "count").as_i32(), Some(0));
            assert_eq!(vm.resources().counters().current_call_depth, 0);
            vm.collect_garbage().unwrap();
            assert_eq!(
                vm.gc_stats().root_registrations,
                baseline.root_registrations + fresh_publication_roots
            );
        }
    }
}

#[test]
fn native_reentry_cannot_swallow_a_cycle_and_commit_success() {
    let source = include_str!("../../../tests/fixtures/execution/static-native-reentry.kgr");
    let code = compile_print_test_bytecode(source);
    let calls = Arc::new(AtomicUsize::new(0));
    let called = calls.clone();
    let mut runtime = output_runtime(Default::default(), move |cx, _, _| {
        called.fetch_add(1, Ordering::Relaxed);
        cx.runtime_mut().collect_garbage().unwrap();
        let root = cx.runtime().execution_root().unwrap();
        let options = cx.runtime().execution_options();
        assert!(
            cx.runtime_mut()
                .execute_module(&root, "read", options)
                .is_err()
        );
        Ok(())
    });
    let loaded = load_bytecode(&mut runtime, "reentry", round_trip_bytecode(code)).unwrap();
    let _loaded_program = loaded;
    let loaded = runtime.select_program(&_loaded_program).unwrap();
    let mut vm = runtime;
    vm.collect_garbage().unwrap();
    let baseline = vm.gc_stats();
    assert!(
        vm.execute_module(&loaded, "read", vm.execution_options())
            .is_err()
    );
    let StaticState::Failed(failure) = state(&mut vm, &loaded, "value") else {
        panic!("cycle must poison")
    };
    assert!(failure.cause().contains("recursive"));
    assert!(
        vm.execute_module(&loaded, "read", vm.execution_options())
            .is_err()
    );
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    assert_eq!(vm.resources().counters().current_call_depth, 0);
    vm.collect_garbage().unwrap();
    assert_eq!(
        vm.gc_stats().root_registrations,
        baseline.root_registrations
    );
}

#[derive(Debug)]
struct InitializerObserver {
    mode: u8,
}

impl ExecutionObserver for InitializerObserver {
    fn observe(
        &mut self,
        runtime: &Runtime,
        event: ExecutionEvent,
        frames: &[ExecutionFrame],
    ) -> Result<(), RuntimeError> {
        if event != ExecutionEvent::BeforeInstruction {
            return Ok(());
        }
        let initializing = frames.iter().any(|frame| {
            frame.function().is_some_and(|function| {
                frame.loaded().bytecode.module_slots.iter().any(|slot| {
                    slot.contract.supplier == frame.loaded().bytecode.identity
                        && slot.initializer == function.id
                })
            })
        });
        if initializing {
            match self.mode {
                1 => {
                    return Err(RuntimeError::module_validation(
                        "initializer observer failed",
                    ));
                }
                2 => runtime.execution_options().cancellation.cancel(),
                _ => {}
            }
        }
        Ok(())
    }
}

#[test]
fn managed_return_gc_observer_failure_and_cancellation_settle_initializer_frames() {
    let code = compile_scalar_static_bytecode(include_str!(
        "../../../tests/fixtures/execution/static-managed-observer.kgr"
    ));
    for mode in 0..3 {
        let mut runtime = Runtime::new(RuntimeConfig {
            gc: GcHeapConfig {
                collection_threshold: Some(1),
                // Trigger incremental collection on the initializer's array backing buffer,
                // not on an incidental count of installed library metadata objects.
                retained_byte_threshold: 1,
            },
            ..Default::default()
        });
        let loaded = load_bytecode(&mut runtime, "cleanup", code.clone()).unwrap();
        let _loaded_program = loaded;
        let loaded = runtime.select_program(&_loaded_program).unwrap();
        runtime
            .set_execution_observer(InitializerObserver { mode })
            .unwrap();
        let mut vm = runtime;
        vm.collect_garbage().unwrap();
        let baseline = vm.gc_stats();
        let mut session = vm.begin_execution(&loaded, Default::default()).unwrap();
        let session_options = session.runtime().execution_options();
        session.runtime().attach_execution_observer().unwrap();
        let result = session
            .runtime_mut()
            .execute_module(&loaded, "read", session_options.clone());
        drop(session);
        if mode == 0 {
            assert!(vm.gc_stats().completed_cycles > baseline.completed_cycles);
            assert_eq!(result.unwrap().return_value.as_i32(), Some(7));
            assert!(matches!(
                state(&mut vm, &loaded, "value"),
                StaticState::Ready(_)
            ));
            assert_eq!(call(&mut vm, &loaded, "business_error").as_i32(), Some(4));
            assert!(matches!(
                state(&mut vm, &loaded, "business"),
                StaticState::Ready(_)
            ));
        } else {
            assert!(result.is_err());
            assert!(matches!(
                state(&mut vm, &loaded, "value"),
                StaticState::Failed(_)
            ));
            runtime_error_is_not_new_cancellation(&mut vm, &loaded);
        }
        assert_eq!(vm.resources().counters().current_call_depth, 0);
        vm.collect_garbage().unwrap();
        assert_eq!(
            vm.gc_stats().root_registrations,
            baseline.root_registrations
        );
    }
}

fn runtime_error_is_not_new_cancellation(vm: &mut Runtime, loaded: &ExecutableModule) {
    let error = vm.read_module_slot(loaded, ModuleSlot::new(0)).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ModuleValidation);
    assert!(error.to_string().contains("initialization failed"));
}

#[test]
fn owned_slices_never_publish_a_parked_initializing_cell() {
    let mut runtime = standard_runtime(Default::default());
    let loaded = load_bytecode(
        &mut runtime,
        "slices",
        compile_test_bytecode(include_str!(
            "../../../tests/fixtures/execution/static-owned-slices.kgr"
        )),
    )
    .unwrap();
    let _loaded_program = loaded;
    let loaded = runtime.select_program(&_loaded_program).unwrap();
    let mut vm = runtime;
    let execution = vm
        .start(&loaded, ProgramEntry::Main, &[], Default::default())
        .unwrap();
    let mut complete = false;
    for _ in 0..100 {
        let progress = vm.drive(&execution, NonZeroUsize::new(1).unwrap()).unwrap();
        assert!(!matches!(
            state(&mut vm, &loaded, "value"),
            StaticState::Initializing(_)
        ));
        match progress {
            DriveResult::Runnable => {}
            DriveResult::Waiting => panic!("synchronous initializer cannot wait"),
            DriveResult::Complete(result) => {
                assert_eq!(result.unwrap().as_i32(), Some(30));
                complete = true;
                break;
            }
        }
    }
    assert!(complete);
}

#[test]
fn unsupported_native_static_entry_falls_back_before_initialization() {
    let mut runtime = standard_runtime(Default::default());
    let loaded = load_bytecode(
        &mut runtime,
        "fallback",
        compile_test_bytecode(include_str!(
            "../../../tests/fixtures/execution/static-native-fallback.kgr"
        )),
    )
    .unwrap();
    let _loaded_program = loaded;
    let loaded = runtime.select_program(&_loaded_program).unwrap();
    let mut vm = runtime;
    for expected in [1, 2] {
        let report = vm
            .execute_prepared_module(
                &loaded,
                ProgramEntry::Main,
                &native_fixtures::unsupported(),
                vm.execution_options(),
            )
            .unwrap();
        assert_eq!(report.return_value.as_i32(), Some(expected));
        assert_eq!(
            report.jit.unwrap().status,
            JitExecutionStatus::InterpreterFallback
        );
    }
}

#[test]
fn indirect_native_future_construction_is_denied_without_provider_submission() {
    let catalog = test_library::seed();
    let mut builder = ModuleBuilder::new("test::pending", &catalog).unwrap();
    let future = catalog.future_type().unwrap().apply([Type::i32()]).unwrap();
    let request = builder
        .define_function(FunctionDecl::new("request").returns(future))
        .unwrap();
    let starts = Arc::new(AtomicUsize::new(0));
    let called = starts.clone();
    builder
        .bind::<Async<()>, i32>(request, move |(), _: Completion<i32>| {
            called.fetch_add(1, Ordering::Relaxed);
            Ok(NativeStart::Ready(9))
        })
        .unwrap();
    let native = builder.finish().unwrap();
    let program = authored::compile(
        "test.kgr",
        include_str!("../../../tests/fixtures/execution/static-native-future.kgr"),
        &[(
            &native,
            include_str!("../../../tests/fixtures/execution/static-native-future-provider.kgr"),
        )],
    )
    .into_unverified();
    let mut runtime = Runtime::default();
    native.install(&mut runtime).unwrap();
    let loaded = load_bytecode(&mut runtime, "native_future", program).unwrap();
    let _loaded_program = loaded;
    let loaded = runtime.select_program(&_loaded_program).unwrap();
    let mut vm = runtime;
    assert!(
        vm.execute_module(&loaded, "read", vm.execution_options())
            .is_err()
    );
    let StaticState::Failed(failure) = state(&mut vm, &loaded, "value") else {
        panic!("failed")
    };
    assert!(failure.cause().contains("Future"), "{}", failure.cause());
    assert_eq!(starts.load(Ordering::Relaxed), 0);
}

#[test]
fn indirect_script_future_construction_is_denied_during_initialization() {
    let mut runtime = standard_runtime(Default::default());
    let loaded = load_bytecode(
        &mut runtime,
        "async",
        compile_test_bytecode(include_str!(
            "../../../tests/fixtures/execution/static-script-future.kgr"
        )),
    )
    .unwrap();
    let _loaded_program = loaded;
    let loaded = runtime.select_program(&_loaded_program).unwrap();
    let mut vm = runtime;
    assert!(
        vm.execute_module(&loaded, "read", vm.execution_options())
            .is_err()
    );
    let StaticState::Failed(failure) = state(&mut vm, &loaded, "value") else {
        panic!("failed")
    };
    assert!(failure.cause().contains("Future"), "{}", failure.cause());
}
