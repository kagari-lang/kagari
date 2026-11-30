use crate::tests::execution::common::{
    compile_print_test_bytecode, output_runtime, round_trip_bytecode,
};

#[cfg(test)]
use crate::tests::support::bytecode::load_bytecode;
use kagari_runtime::{
    Runtime, error::RuntimeErrorKind, execution::owned::DriveResult, session::ExecutionOptions,
    value::carriers::RootedValue,
};

use std::{
    num::NonZeroUsize,
    sync::{Arc, Mutex},
};

#[test]
fn async_owned_drive_contract_iterator_invalidation() {
    let program = compile_print_test_bytecode(include_str!(
        "../../../tests/fixtures/execution/owned-iterator-invalidation.kgr"
    ));
    let artifact = round_trip_bytecode(program);
    let seen = Arc::new(Mutex::new(0));
    let observed = seen.clone();
    let mut runtime = output_runtime(Default::default(), move |_, _, _| {
        *observed.lock().unwrap() += 1;
        Ok(())
    });
    let loaded = load_bytecode(&mut runtime, "owned-iteration", artifact).unwrap();
    let _loaded_program = loaded;
    let loaded = runtime.select_program(&_loaded_program).unwrap();
    let mut vm = runtime;
    let edit = |vm: &mut Runtime, name: &str, value: &RootedValue| {
        crate::tests::support::invoke(vm, &loaded, name, std::slice::from_ref(value))
    };
    // Prepare the program's lazily interned print literal before measuring cursor cleanup.
    drop(
        vm.execute_module(&loaded, "emit_item", vm.execution_options())
            .unwrap(),
    );
    vm.collect_garbage().unwrap();
    let baseline = vm.gc_stats();
    let slice = NonZeroUsize::new(1).unwrap();
    let drive_limit = 200;
    // Park a real Iterable cursor after its first item. Every exit must release
    // the cursor and its reference to the source.
    for exit in 0..4 {
        *seen.lock().unwrap() = 0;
        let source = vm
            .execute_module(&loaded, "make", vm.execution_options())
            .unwrap()
            .return_value;
        let owner = vm
            .start(
                &loaded,
                "sum",
                std::slice::from_ref(&source),
                ExecutionOptions::default(),
            )
            .unwrap();
        for _ in 0..drive_limit {
            assert!(matches!(
                vm.drive(&owner, slice).unwrap(),
                DriveResult::Runnable
            ));
            if *seen.lock().unwrap() == 1 {
                break;
            }
        }
        assert_eq!(*seen.lock().unwrap(), 1);
        vm.collect_garbage().unwrap();
        assert_eq!(
            vm.execute_module(&loaded, "ping", vm.execution_options())
                .unwrap()
                .return_value
                .as_i32(),
            Some(42)
        );
        if exit != 0 {
            drop(edit(&mut vm, "append", &source));
        }
        drop(edit(&mut vm, "replace", &source));
        match exit {
            0 => {
                let mut finished = false;
                for _ in 0..drive_limit {
                    if let DriveResult::Complete(result) = vm.drive(&owner, slice).unwrap() {
                        assert_eq!(result.unwrap().as_i32(), Some(24));
                        finished = true;
                        break;
                    }
                }
                assert!(finished);
                assert_eq!(*seen.lock().unwrap(), 3);
            }
            1 => {
                owner.cancel();
                assert!(matches!(
                    vm.drive(&owner, slice).unwrap(),
                    DriveResult::Complete(Err(error)) if error.kind() == RuntimeErrorKind::Cancelled
                ));
            }
            2 => {
                let mut finished = false;
                for _ in 0..drive_limit {
                    if let DriveResult::Complete(result) = vm.drive(&owner, slice).unwrap() {
                        let error = result.unwrap_err();
                        assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
                        assert!(error.to_string().contains("integer division by zero"));
                        assert!(
                            error.trace().unwrap().frames[0]
                                .function_name
                                .contains("structurally_modified_iterator")
                        );
                        finished = true;
                        break;
                    }
                }
                assert!(finished);
                assert_eq!(
                    *seen.lock().unwrap(),
                    1,
                    "no second item after invalidation"
                );
                assert_eq!(edit(&mut vm, "length", &source).as_u64(), Some(4));
            }
            _ => {
                drop(owner);
                assert_eq!(vm.drain_retired_executions().unwrap(), 1);
            }
        }
        drop(edit(&mut vm, "append", &source));
        assert_eq!(vm.resources().counters().current_call_depth, 0);
        assert_eq!(vm.modules().retention_counts(loaded.key()).active_calls, 0);
        drop(source);
        vm.collect_garbage().unwrap();
        assert_eq!(
            vm.gc_stats().root_registrations,
            baseline.root_registrations
        );
        assert_eq!(vm.gc_stats().objects, baseline.objects);
    }
}
