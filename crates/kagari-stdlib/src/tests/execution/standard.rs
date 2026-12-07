use crate::tests::execution::common::{
    compile_print_test_bytecode, compile_test_bytecode, load_bytecode_program, load_test_module,
    output_runtime, round_trip_bytecode,
};
use kagari_base::cancellation::CancellationToken;
use kagari_compiler::{
    bytecode::lower_program_to_bytecode,
    source::{admission::CheckedCompilation, program::lower_program_with_demands},
};
use kagari_core_source::include_foundation;
use kagari_runtime::{
    Runtime, RuntimeConfig, host::HostError, module::entry::ProgramEntry,
    native::conversion::context::ConversionContext,
};
use kagari_sema::db::SemanticDb;
use kagari_source::source_database::{SourceDatabase, SourceLayer};
use std::sync::{Arc, Mutex};

#[cfg(test)]
use crate::tests::support::bytecode::load_bytecode;

#[test]
fn executes_explicitly_registered_print_and_println() {
    let messages = Arc::new(Mutex::new(Vec::<String>::new()));
    let sink = Arc::clone(&messages);

    let mut runtime = output_runtime(RuntimeConfig::default(), move |cx, message, suffix| {
        cx.read_string(message, |text| {
            sink.lock()
                .expect("message sink should lock")
                .push(format!("{text}{suffix}"));
        })
        .map_err(|error| HostError::new(error.to_string()))
    });
    let bytecode = compile_print_test_bytecode(include_str!(
        "../../../tests/fixtures/execution/std-io-output.kgr"
    ));
    let loaded =
        load_bytecode(&mut runtime, "print.kgr", bytecode).expect("print module should load");
    let _loaded_program = loaded;
    let loaded = runtime.select_program(&_loaded_program).unwrap();

    let mut vm = runtime;
    let report = vm
        .execute_module(&loaded, ProgramEntry::Main, vm.execution_options())
        .expect("vm should execute");

    ConversionContext::new(&mut vm, &loaded)
        .unwrap()
        .decode::<()>(&report.return_value)
        .unwrap();
    assert_eq!(
        *messages.lock().expect("message sink should lock"),
        ["hello", "world\n"]
    );
}

#[test]
fn executes_bytecode_foundation_collection_bindings() {
    let program = compile_test_bytecode(include_str!(
        "../../../tests/fixtures/execution/foundation-collections.kgr"
    ));
    let decoded = round_trip_bytecode(program);
    let (mut runtime, program) = load_bytecode_program("standard_collections.kbc", decoded);
    let loaded = runtime.select_program(&program).unwrap();
    runtime.collect_garbage().unwrap();
    let baseline = runtime.gc_stats();
    let report = runtime
        .execute_module(&loaded, ProgramEntry::Main, runtime.execution_options())
        .expect("vm should execute");

    assert_eq!(
        ConversionContext::new(&mut runtime, &loaded)
            .unwrap()
            .decode::<(u64, bool, u64, bool)>(&report.return_value)
            .unwrap(),
        (1, true, 1, true),
    );
    drop(report);
    runtime.collect_garbage().unwrap();
    let after = runtime.gc_stats();
    assert_eq!(after.objects, baseline.objects);
    assert_eq!(after.root_registrations, baseline.root_registrations);
}

#[test]
fn core_only_native_reductions_execute_selected_iter_and_next_from_bytecode() {
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let root = sources
        .set(
            "foundation-reductions.kgr",
            include_str!("../../../tests/fixtures/execution/foundation-reductions.kgr").into(),
            SourceLayer::Base,
        )
        .unwrap();
    let sources = include_foundation(sources.snapshot(), &cancel).unwrap();
    let snapshot = SemanticDb::default().snapshot(sources, &cancel).unwrap();
    let checked = snapshot.check_program(root, &cancel).unwrap();
    let input = CheckedCompilation::from_program(&checked, &cancel).unwrap();
    let mir = lower_program_with_demands(&input, &Default::default(), None).unwrap();
    let program = lower_program_to_bytecode(&mir, &cancel)
        .unwrap()
        .into_unverified();
    for name in ["sum", "product"] {
        let imports = program
            .modules
            .iter()
            .flat_map(|module| &module.native_imports);
        assert!(
            imports.into_iter().any(|import| {
                import.binding.name() == Some(name)
                    && matches!(import.callables.as_slice(), [iter, next]
                    if iter.requirement.member.name() == Some("iter")
                        && next.requirement.member.name() == Some("next")
                        && iter.structurally_valid() && next.structurally_valid())
            }),
            "missing concrete Native {name} with iterator callbacks"
        );
    }
    let mut runtime = Runtime::default();
    let loaded = load_bytecode(
        &mut runtime,
        "foundation-reductions",
        round_trip_bytecode(program),
    )
    .unwrap();
    let result: (i32, i32, i32, i32) = runtime
        .execute_typed(&loaded, ProgramEntry::Main, (), &Default::default())
        .unwrap();
    assert_eq!(result, (42, 24, 0, 1));
    assert_eq!(runtime.resources().counters().current_call_depth, 0);
}

#[test]
fn concrete_conversions_forward_to_intrinsic_and_native_methods() {
    let program = compile_test_bytecode(include_str!(
        "../../../tests/fixtures/execution/conversion-forwarding.kgr"
    ));
    let (mut runtime, loaded) =
        load_bytecode_program("conversions.kbc", round_trip_bytecode(program));
    let result: bool = runtime
        .execute_typed(&loaded, ProgramEntry::Main, (), &Default::default())
        .unwrap();
    assert!(result);
}

#[test]
fn standard_vec_mutation_updates_shared_sequence_handles() {
    let (runtime, loaded) = load_test_module(include_str!(
        "../../../tests/fixtures/execution/vec-alias.kgr"
    ));
    let _loaded_program = loaded;
    let loaded = runtime.select_program(&_loaded_program).unwrap();
    let mut vm = runtime;
    let report = vm
        .execute_module(&loaded, ProgramEntry::Main, vm.execution_options())
        .expect("vm should execute");

    assert_eq!(report.return_value.as_u64(), Some(3));
}

#[test]
fn struct_field_updates_mutate_shared_struct_handle_in_place() {
    let program = compile_test_bytecode(include_str!(
        "../../../tests/fixtures/execution/struct-alias.kgr"
    ));
    let (mut runtime, program) =
        load_bytecode_program("struct-alias.kbc", round_trip_bytecode(program));
    let loaded = runtime.select_program(&program).unwrap();
    let report = runtime
        .execute_module(&loaded, ProgramEntry::Main, runtime.execution_options())
        .expect("vm should execute");

    assert_eq!(report.return_value.as_i32(), Some(9));
}
