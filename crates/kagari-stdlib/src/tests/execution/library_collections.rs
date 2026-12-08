use super::common::{cold_compact_artifact, compile_compact};
#[cfg(test)]
use crate::tests::support::bytecode::load_bytecode;
use crate::{authored_standard, portable, test_library};
use kagari_analyzer::AnalyzerQueries;
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::compact::verify::VerifiedCompactProgram;
use kagari_runtime::{
    Runtime, RuntimeConfig,
    compact::{Limits, Program, Scalar},
    module::{ExecutableModule, entry::ProgramEntry},
    native::{
        binding::NativeResult,
        builder::ModuleBuilder,
        context::NativeCall,
        conversion::{FromKagari, context::ConversionContext},
        declarations::FunctionDecl,
        module::NativeModule,
        types::Type,
        views::ValueHandle,
    },
    value::carriers::RootedValue,
};
use kagari_sema::db::SemanticDb;

use kagari_bytecode::program::BytecodeProgram;
use std::sync::{
    Mutex,
    atomic::{AtomicUsize, Ordering},
};
use std::{fmt::Debug, sync::Arc};

mod library_mapping;
mod list_failures;

const PROBE: &str =
    include_str!("../../../tests/fixtures/collections/collection-probe-provider.kgr");

fn program(text: &str, probes: &[&NativeModule]) -> BytecodeProgram {
    let providers = probes
        .iter()
        .map(|&module| (module, PROBE))
        .collect::<Vec<_>>();
    authored_standard::compile_with("main.kgr", text, false, &providers, &Default::default())
        .into_unverified()
}

// Deferred library algorithms are observed through checked script methods, not
// privileged Runtime sequence storage. The generated fragment follows each case's
// concrete expected length and element type; it also proves the failed edit ended.
fn after_failure_source(element: &str, count: usize) -> String {
    let fields = (0..count)
        .map(|index| format!("values[{index}]"))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "pub fn after_failure(values: Vec<{element}>) -> [{element}] {{ if values.len() != {count}u64 {{ val fail = 1 / 0; }} val snapshot = [{fields}]; values.push(values[0]); snapshot }}"
    )
}

fn inspect_retained(vm: &mut Runtime, owner: &ExecutableModule, probe: &Probe) -> RootedValue {
    let value = probe.retained.lock().unwrap().as_ref().unwrap().clone();
    crate::tests::support::invoke(vm, owner, "after_failure", &[value])
}

fn array_i32(vm: &mut Runtime, owner: &ExecutableModule, root: &RootedValue) -> Vec<i32> {
    let mut cx = ConversionContext::new(vm, owner).unwrap();
    let array = cx.import(root).unwrap();
    (0..cx.array_len(&array).unwrap())
        .map(|index| {
            cx.array_element(&array, index)
                .unwrap()
                .unwrap()
                .as_i32()
                .expect("i32 element")
        })
        .collect()
}

fn run<T: FromKagari>(text: &str) -> T {
    let mut config = RuntimeConfig::default();
    config.gc.collection_threshold = Some(1);
    let mut runtime = authored_standard::STANDARD.runtime(config);
    let loaded = load_bytecode(&mut runtime, "sort", program(text, &[])).unwrap();
    let _loaded_program = loaded;
    let loaded = runtime.select_program(&_loaded_program).unwrap();
    let mut vm = runtime;
    let result = vm
        .execute_module(&loaded, ProgramEntry::Main, vm.execution_options())
        .unwrap()
        .return_value;
    ConversionContext::new(&mut vm, &loaded)
        .unwrap()
        .decode(&result)
        .unwrap()
}

fn verified_compact(name: &str, text: &str, cancel: &CancellationToken) -> VerifiedCompactProgram {
    let (source, root) = authored_standard::capture(name, text, false, &[]);
    cold_compact_artifact(compile_compact(source, root, true, cancel), cancel)
}

fn linked_compact(name: &str, text: &str, cancel: &CancellationToken) -> Program {
    let engine = portable::installation(None, cancel).unwrap().into_engine();
    engine
        .link(verified_compact(name, text, cancel), cancel)
        .unwrap()
}

fn run_compact<T: Scalar + Copy + PartialEq + Debug>(name: &str, text: &str, expected: T) {
    let cancel = CancellationToken::default();
    let program = linked_compact(name, text, &cancel);
    let mut actor = program.runtime(Limits {
        max_heap_bytes: 8192,
        ..Default::default()
    });
    // A leaked capture cycle or cursor would exhaust the actor's small heap.
    for _ in 0..256 {
        assert_eq!(
            actor.run_entry(&cancel).unwrap().scalar::<T>(),
            Some(expected)
        );
    }
}

#[test]
fn list_equality_calls_selected_script_comparator_and_stops_at_first_difference() {
    let source = concat!(
        include_str!("../../../tests/fixtures/collections/selected-list-equality.kgr"),
        include_str!("../../../tests/fixtures/native/authored-list-witness.kgr"),
    );
    let cancel = CancellationToken::default();
    let (source, root) =
        authored_standard::capture("selected-list-equality.kgr", source, false, &[]);
    let verified = cold_compact_artifact(compile_compact(source, root, true, &cancel), &cancel);
    let engine = portable::installation(None, &cancel).unwrap().into_engine();
    let program = engine.link(verified, &cancel).unwrap();
    let value = program
        .runtime(Default::default())
        .run_entry(&cancel)
        .unwrap();
    assert_eq!(value.scalar::<i32>(), Some(21));
}

#[test]
fn primitive_sort_and_supplied_comparator_preserve_shared_identity() {
    assert!(run::<bool>(include_str!(
        "../../../tests/fixtures/collections/sort-aliases.kgr"
    )));
}

#[test]
fn script_ord_is_selected_and_equal_elements_remain_stable() {
    assert!(run::<bool>(include_str!(
        "../../../tests/fixtures/collections/selected-stable-order.kgr"
    )));
}

struct Probe {
    module: NativeModule,
    retained: Arc<Mutex<Option<RootedValue>>>,
    calls: Arc<AtomicUsize>,
}

impl Probe {
    fn new() -> Self {
        let mut module = ModuleBuilder::new("test::probe", test_library::catalog()).unwrap();
        let retained = Arc::new(Mutex::new(None));
        let calls = Arc::new(AtomicUsize::new(0));
        let keep = module.define_function(FunctionDecl::new("keep")).unwrap();
        module
            .function(&keep, |function| {
                let item = function.type_parameter("T")?;
                function.parameter("value", item.ty())?;
                Ok(())
            })
            .unwrap();
        let capture = retained.clone();
        module
            .bind(
                keep,
                move |cx: &mut NativeCall<'_>, value: ValueHandle<'_>| -> NativeResult<()> {
                    *capture.lock().unwrap() = Some(value.root(cx)?);
                    Ok(())
                },
            )
            .unwrap();
        let tick = module
            .define_function(FunctionDecl::new("tick").returns(Type::u64()))
            .unwrap();
        let count = calls.clone();
        module
            .bind(
                tick,
                move |cx: &mut NativeCall<'_>| -> NativeResult<usize> {
                    count.fetch_add(1, Ordering::SeqCst);
                    cx.collect_garbage()?;
                    Ok(count.load(Ordering::SeqCst))
                },
            )
            .unwrap();
        Self {
            module: module.finish().unwrap(),
            retained,
            calls,
        }
    }
}

#[test]
fn comparator_failure_stops_callbacks_and_preserves_original_elements() {
    let probe = Probe::new();
    let source = include_str!("../../../tests/fixtures/collections/sort-comparator-failure.kgr");
    let mut config = RuntimeConfig::default();
    config.gc.collection_threshold = Some(1);
    let mut runtime = authored_standard::STANDARD.runtime(config);
    probe.module.install(&mut runtime).unwrap();
    let loaded = load_bytecode(
        &mut runtime,
        "sort",
        program(
            &format!("{source} {}", after_failure_source("Item", 4)),
            &[&probe.module],
        ),
    )
    .unwrap();
    let _loaded_program = loaded;
    let loaded = runtime.select_program(&_loaded_program).unwrap();
    let mut vm = runtime;
    vm.collect_garbage().unwrap();
    let baseline = vm.gc_stats();
    assert!(
        vm.execute_module(&loaded, ProgramEntry::Main, vm.execution_options())
            .is_err()
    );
    assert_eq!(probe.calls.load(Ordering::SeqCst), 3);
    let snapshot = inspect_retained(&mut vm, &loaded, &probe);
    let mut keys = Vec::new();
    let mut visits = 0;
    {
        let mut cx = ConversionContext::new(&mut vm, &loaded).unwrap();
        let array = cx.import(&snapshot).unwrap();
        for index in 0..cx.array_len(&array).unwrap() {
            let value = cx.array_element(&array, index).unwrap().unwrap();
            let value = cx.retain(&value).unwrap();
            keys.push(
                cx.runtime_mut()
                    .reflect_get_field(&value, "key")
                    .unwrap()
                    .as_i32()
                    .unwrap(),
            );
            visits += cx
                .runtime_mut()
                .reflect_get_field(&value, "visits")
                .unwrap()
                .as_i32()
                .unwrap();
        }
    }
    keys.sort();
    assert_eq!(keys, vec![0, 1, 2, 3]);
    assert_eq!(
        visits, 3,
        "completed effects on referenced payloads survive failure"
    );
    drop(snapshot);
    probe.retained.lock().unwrap().take();
    vm.collect_garbage().unwrap();
    assert_eq!(vm.gc_stats().objects, baseline.objects);
    assert_eq!(
        vm.gc_stats().root_registrations,
        baseline.root_registrations
    );
}

#[test]
fn callback_alias_writes_and_nested_edits_are_rejected_without_changing_slots() {
    for source in [
        include_str!("../../../tests/fixtures/collections/sort-guard-write.kgr"),
        include_str!("../../../tests/fixtures/collections/sort-guard-push.kgr"),
        include_str!("../../../tests/fixtures/collections/sort-guard-nested.kgr"),
    ] {
        let probe = Probe::new();
        let mut runtime = authored_standard::STANDARD.runtime(Default::default());
        probe.module.install(&mut runtime).unwrap();
        let loaded = load_bytecode(
            &mut runtime,
            "sort",
            program(
                &format!("{source} {}", after_failure_source("i32", 3)),
                &[&probe.module],
            ),
        )
        .unwrap();
        let _loaded_program = loaded;
        let loaded = runtime.select_program(&_loaded_program).unwrap();
        let mut vm = runtime;
        vm.collect_garbage().unwrap();
        let baseline = vm.gc_stats();
        let error = vm
            .execute_module(&loaded, ProgramEntry::Main, vm.execution_options())
            .unwrap_err();
        assert!(
            format!("{error:?}").contains("guarded callback"),
            "{error:?}"
        );
        let snapshot = inspect_retained(&mut vm, &loaded, &probe);
        assert_eq!(array_i32(&mut vm, &loaded, &snapshot), [3, 1, 2]);
        drop(snapshot);
        probe.retained.lock().unwrap().take();
        vm.collect_garbage().unwrap();
        assert_eq!(vm.gc_stats().objects, baseline.objects);
        assert_eq!(
            vm.gc_stats().root_registrations,
            baseline.root_registrations
        );
    }
}

#[test]
fn primitive_selection_covers_unsigned_bounds_and_string_ordering() {
    assert!(run::<bool>(include_str!(
        "../../../tests/fixtures/collections/sort-scalars.kgr"
    )));
}

#[test]
fn scalar_ord_overrides_are_rejected_before_native_selection() {
    let (input, file) = authored_standard::capture(
        "invalid.kgr",
        include_str!("../../../tests/fixtures/collections/invalid-scalar-ord.kgr"),
        false,
        &[],
    );
    let snapshot = SemanticDb::default()
        .snapshot(input, &Default::default())
        .unwrap();
    let error = snapshot
        .check_program(file, &Default::default())
        .unwrap_err();
    assert!(format!("{error:?}").contains("InvalidTraitImpl"));
}

#[test]
fn adapter_navigation_resolves_authored_docs_and_signatures() {
    let text = include_str!("../../../tests/fixtures/collections/mapped-navigation.kgr");
    let (input, file) = authored_standard::capture("tooling.kgr", text, false, &[]);
    let snapshot = SemanticDb::default()
        .snapshot(input, &Default::default())
        .unwrap();
    let offset = text.find("map(|value|").unwrap();
    let target = snapshot
        .queries()
        .definition_at(file, offset, &Default::default())
        .unwrap()
        .unwrap();
    let source = snapshot
        .source(target.source_location().unwrap().file)
        .unwrap();
    assert_eq!(source.name(), "kagari-core:///core/iter.kgr");
    assert_eq!(
        &source.text()[target.source_location().unwrap().range.start
            ..target.source_location().unwrap().range.end],
        "map"
    );
    let documentation = snapshot
        .queries()
        .documentation_at(file, offset, &Default::default())
        .unwrap()
        .unwrap();
    assert!(!documentation.documentation.is_empty());
    assert!(documentation.written_signature.contains("MapIterator"));
    assert!(documentation.written_signature.contains("Self"));
    let owner = snapshot
        .module(target.source_location().unwrap().file)
        .unwrap();
    for name in ["map", "MapIterator"] {
        assert!(owner.declarations().iter().any(|item| item.name == name));
    }
}
