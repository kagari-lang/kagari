// Share the Runtime-owned verified bytecode preparation helper.
#[path = "../../../kagari-runtime/tests/support/bytecode.rs"]
mod bytecode;
// The parent test target selects this file with #[path]; keep its fixture nested.
#[path = "host_interfaces/common.rs"]
mod common;

use bytecode::load_bytecode;
use kagari::{
    BytecodeArtifact,
    context::{ExecutionContext, JitPolicy},
    engine::source_bindings::{NativeBindings, NativeTarget},
    program::{Compilation, native::NativeCompiler},
};
use kagari_bytecode::{
    instruction::NativeImportId,
    module::CallableTarget,
    program::{BytecodeProgram, identity, verify_program},
};
use kagari_codegen_cranelift::CraneliftBackend;
use kagari_common::identity::{map::DefinitionContext, metadata::DefinitionMetadata};
use kagari_contract::types::{InterfaceBridge, PublicItem};
use kagari_runtime::{
    error::RuntimeErrorKind,
    execution::reentry::reenter,
    host::HostError,
    module::entry::ProgramEntry,
    native::{conversion::context::ConversionContext, host},
    value::{carriers::RootedValue, view::ValueView},
};
use kagari_types::{
    declaration::host::{HostCallPolicy, HostPassingStyle, HostTypeOwnership, PathAccess},
    scalar::BuiltinType,
    ty::Ty,
};
use std::{
    slice,
    sync::{Arc, Mutex},
};

fn context(jit: bool) -> ExecutionContext {
    ExecutionContext {
        jit_policy: if jit {
            JitPolicy::Enabled
        } else {
            JitPolicy::Disabled
        },
        ..Default::default()
    }
}

#[test]
fn host_associated_types_and_dynamic_interfaces_share_the_host_call_boundary() {
    let fixture = common::Fixture::new(Default::default(), |_, args| Ok(args[1]));
    let native_module = fixture
        .artifact
        .records()
        .program
        .modules
        .iter()
        .find(|module| &module.identity == fixture.provider_owner())
        .unwrap();
    assert_eq!(native_module.interface_tables.len(), 1);
    for (encoded, jit) in [(false, false), (true, false), (true, true)] {
        fixture.trace.lock().unwrap().clear();
        let artifact = if encoded {
            fixture.decoded_artifact()
        } else {
            fixture.artifact.clone()
        };
        let context = context(jit);
        let mut runtime = fixture.runtime();
        common::register_root(&mut runtime);
        let loaded_program =
            Compilation::from_artifact(artifact, &Default::default(), &Default::default()).unwrap();
        assert!(
            loaded_program
                .program()
                .bytecode()
                .source_package()
                .is_none()
        );
        let loaded = runtime
            .load_program(loaded_program.program(), Default::default())
            .unwrap();
        runtime.collect_garbage().unwrap();
        let roots = runtime.gc_stats().root_registrations;
        let result = if jit {
            let mut backend = CraneliftBackend::for_host().unwrap();
            let prepared = NativeCompiler::default()
                .prepare(
                    &loaded_program,
                    ProgramEntry::Main,
                    &mut backend,
                    &context.cancellation,
                )
                .and_then(|native_code| (native_code).install(&mut runtime, &loaded))
                .unwrap();
            runtime.execute_prepared(&loaded, ProgramEntry::Main, &[], &context, &prepared)
        } else {
            runtime.execute(&loaded, ProgramEntry::Main, &[], &context)
        }
        .unwrap();
        assert_eq!(result.return_value.as_i32().unwrap(), 42);
        assert_eq!(*fixture.trace.lock().unwrap(), [0, 20, 0, 22]);
        drop(result);
        runtime.collect_garbage().unwrap();
        assert_eq!(runtime.gc_stats().root_registrations, roots);
    }
}

#[test]
fn host_child_interfaces_upcast_through_precompiled_parent_bridges() {
    let fixture = common::Fixture::new(
        common::Config {
            client: include_str!("../fixtures/host_interfaces/client-child.kgr"),
            provider: include_str!("../fixtures/host_interfaces/counter-child.kgr"),
            ..Default::default()
        },
        |_, args| Ok(args[1]),
    );
    let artifact = fixture.decoded_artifact();
    let context = context(false);
    let mut runtime = fixture.runtime();
    common::register_root(&mut runtime);
    let program =
        Compilation::from_artifact(artifact, &Default::default(), &Default::default()).unwrap();
    assert!(program.program().bytecode().source_package().is_none());
    let loaded = runtime
        .load_program(program.program(), Default::default())
        .unwrap();
    runtime.collect_garbage().unwrap();
    let roots = runtime.gc_stats().root_registrations;
    let result = runtime
        .execute(&loaded, ProgramEntry::Main, &[], &context)
        .unwrap();
    assert_eq!(result.return_value.as_i32().unwrap(), 42);
    assert_eq!(*fixture.trace.lock().unwrap(), [0, 20, 22]);
    drop(result);
    runtime.collect_garbage().unwrap();
    assert_eq!(runtime.gc_stats().root_registrations, roots);
}

#[test]
fn invalid_host_associated_schemas_and_dispatch_targets_are_rejected() {
    let fixture = common::Fixture::new(Default::default(), |_, args| Ok(args[1]));
    let definitions = DefinitionContext::new().unwrap();
    let artifact = fixture
        .artifact
        .import_into(&definitions, &Default::default())
        .unwrap()
        .into_records();
    let table = identity::collect(
        &artifact.program.modules.iter().collect::<Vec<_>>(),
        &definitions,
        &Default::default(),
    )
    .unwrap();
    verify_program(&artifact.program, &table, &Default::default()).unwrap();
    let native = artifact
        .program
        .modules
        .iter()
        .position(|module| &module.identity == fixture.provider_owner())
        .unwrap();
    let make = artifact
        .program
        .modules
        .iter()
        .flat_map(|module| &module.native_imports)
        .find(|import| {
            table
                .resolve(import.instance.declaration)
                .unwrap()
                .last()
                .is_some_and(|part| part.name == "make")
        })
        .unwrap()
        .clone();
    for mutation in 0..6 {
        let mut program = artifact.program.clone();
        let module = &mut program.modules[native];
        let interface = module
            .public_items
            .iter_mut()
            .find_map(|item| {
                if let PublicItem::InterfaceTable(table) = item {
                    Some(table)
                } else {
                    None
                }
            })
            .unwrap();
        let Ty::Trait(applied) = &mut interface.trait_type else {
            unreachable!()
        };
        match mutation {
            0 => applied.associated_types.clear(),
            1 => {
                *applied.associated_types.values_mut().next().unwrap() =
                    Ty::Builtin(BuiltinType::F32)
            }
            2 => {
                *applied.associated_types.values_mut().next().unwrap() =
                    Ty::Builtin(BuiltinType::I64)
            }
            3 => interface.bridge = Some(InterfaceBridge::Intrinsic),
            4 => module.interface_tables[0].methods.clear(),
            5 => {
                let target = NativeImportId::new(module.native_imports.len());
                module.native_imports.push(make.clone());
                module.interface_tables[0].methods[0].target = CallableTarget::Native(target);
            }
            _ => unreachable!(),
        }
        assert!(
            verify_program(&program, &definitions.snapshot(), &Default::default()).is_err(),
            "accepted mutation {mutation}"
        );
        assert!(
            BytecodeArtifact::from_program(
                program,
                Default::default(),
                &definitions,
                &Default::default()
            )
            .is_err()
        );
    }
}

#[test]
fn rooted_host_interfaces_survive_gc_reentry_reload_and_trap_cleanup() {
    let fixture = common::Fixture::new(
        common::Config {
            client: include_str!("../fixtures/host_interfaces/client-reentry.kgr"),
            ..Default::default()
        },
        |ctx, args| {
            let amount = args[1].as_i32().unwrap();
            if amount == -1 {
                return Err(HostError::new("expected host trap"));
            }
            if amount == 21 {
                let version = ctx.runtime().execution_root().unwrap().program_root();
                let answer = version
                    .bytecode
                    .functions
                    .iter()
                    .find(|function| function.name == "answer")
                    .unwrap()
                    .id;
                let arguments = ctx.retain_temporaries(&[]).unwrap();
                let value = reenter(ctx, &version, answer, arguments).unwrap();
                ctx.runtime_mut().collect_garbage().unwrap();
                return ctx
                    .import(&value)
                    .map_err(|error| HostError::new(error.to_string()));
            }
            Ok(args[1])
        },
    );
    let mut vm = fixture.runtime();
    let root = common::register_root(&mut vm);
    let loaded = load_bytecode(
        &mut vm,
        "host-interfaces",
        artifact_program(fixture.artifact.clone()),
    )
    .unwrap();
    let _loaded_program = loaded;
    let loaded = vm.select_program(&_loaded_program).unwrap();
    vm.collect_garbage().unwrap();
    let roots = vm.gc_stats().root_registrations;
    let value = vm
        .execute_module(&loaded, "boxed", vm.execution_options())
        .unwrap()
        .return_value;
    vm.collect_garbage().unwrap();
    let method = fixture.method(&loaded);
    assert_eq!(
        vm.invoke_interface_method(&value, &method, &[RootedValue::from(21_i32)])
            .unwrap()
            .as_i32()
            .unwrap(),
        42
    );
    let error = vm
        .execute_module(&loaded, "fail", vm.execution_options())
        .unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure);
    assert!(error.to_string().contains("expected host trap"), "{error}");
    vm.collect_garbage().unwrap();
    assert_eq!(vm.gc_stats().root_registrations, roots + 1);
    {
        let host_value = vm.host_root_value(root).unwrap();
        let scope = vm.host_scope(slice::from_ref(&host_value)).unwrap();
        assert!(
            scope
                .borrows()
                .borrow_unique(root.object_id(), root.type_id())
                .is_ok()
        );
    }
    let artifact = fixture.compile(include_str!(
        "../fixtures/host_interfaces/client-reloaded.kgr"
    ));
    vm.stage_reload_artifact(
        &_loaded_program,
        Some("host-interfaces".into()),
        artifact,
        &Default::default(),
    )
    .and_then(|candidate| vm.publish_staged_reload(candidate))
    .unwrap();
    let _new_program = _loaded_program.clone();
    let new = vm.select_program(&_new_program).unwrap();
    let current_method = fixture.method(&new);
    let new_value = vm
        .execute_module(&new, "boxed", vm.execution_options())
        .unwrap()
        .return_value;
    assert_eq!(
        vm.invoke_interface_method(&value, &method, &[RootedValue::from(21_i32)])
            .unwrap()
            .as_i32()
            .unwrap(),
        43
    );
    assert_eq!(
        vm.invoke_interface_method(&new_value, &current_method, &[RootedValue::from(21_i32)])
            .unwrap()
            .as_i32()
            .unwrap(),
        43
    );
    let table_owner = fixture.table_owner(&new);
    let host_value = vm.host_root_value(root).unwrap();
    drop(vm.make_interface(&table_owner, 0, &host_value).unwrap());
    let mut foreign = fixture.runtime();
    let foreign_handle = common::register_root(&mut foreign);
    let foreign_value = foreign.host_root_value(foreign_handle).unwrap();
    assert_eq!(
        vm.make_interface(&table_owner, 0, &foreign_value)
            .unwrap_err()
            .kind(),
        RuntimeErrorKind::ModuleValidation
    );
    drop(host_value);
    drop(value);
    drop(new_value);
    vm.collect_garbage().unwrap();
    assert_eq!(vm.gc_stats().root_registrations, roots);
    assert!(
        vm.modules().loaded(loaded.key()).is_none(),
        "retained interface values release their old executable after the last root"
    );
}

#[test]
fn host_associated_outputs_are_checked_against_trait_bounds_without_calls() {
    let provider = common::Provider::new(
        &[],
        include_str!("../fixtures/host_interfaces/reader-bounds.kgr"),
        include_str!("../fixtures/host_interfaces/counter-bounds.kgr"),
    );
    let demo = provider.demo();
    let mut bindings = NativeBindings::new(demo);
    let policy = HostCallPolicy {
        passing: vec![HostPassingStyle::SharedBorrow],
        effects: Default::default(),
    };
    let callback = host::callback(policy.clone(), |_, _| {
        panic!("cold bound checking called Rust")
    });
    common::bind_host(
        &mut bindings,
        NativeTarget::ImplMethod {
            header: "impl Describe<Counter> for Other",
            method: "number",
        },
        policy,
        callback,
    );
    let engine = provider.engine(
        bindings,
        vec![
            common::counter_type(demo.identity()),
            common::host_type(
                demo.identity(),
                "Other",
                HostTypeOwnership::Opaque,
                PathAccess::None,
            ),
        ],
    );
    let artifact = provider.compile(
        &engine,
        include_str!("../fixtures/host_interfaces/client-bounds.kgr"),
    );
    let definitions = DefinitionContext::new().unwrap();
    let artifact = artifact
        .import_into(&definitions, &Default::default())
        .unwrap()
        .into_records();
    let table = identity::collect(
        &artifact.program.modules.iter().collect::<Vec<_>>(),
        &definitions,
        &Default::default(),
    )
    .unwrap();
    verify_program(&artifact.program, &table, &Default::default()).unwrap();
    let mut program = artifact.program;
    let module = program
        .modules
        .iter_mut()
        .find(|module| module.identity.package() == "demo")
        .unwrap();
    let removed = module
        .public_items
        .iter()
        .find_map(|item| {
            if let PublicItem::InterfaceTable(table) = item {
                let Ty::Trait(trait_type) = &table.trait_type else {
                    unreachable!()
                };
                definitions
                    .snapshot()
                    .resolve(trait_type.declaration)
                    .unwrap()
                    .last()
                    .is_some_and(|part| part.name == "Describe")
                    .then_some(table.declaration)
            } else {
                None
            }
        })
        .unwrap();
    module.public_items.retain(
        |item| !matches!(item, PublicItem::InterfaceTable(table) if table.declaration == removed),
    );
    assert!(verify_program(&program, &definitions.snapshot(), &Default::default()).is_err());
    assert!(
        BytecodeArtifact::from_program(
            program,
            Default::default(),
            &definitions,
            &Default::default()
        )
        .is_err()
    );
}

#[test]
fn imported_host_interfaces_preserve_generic_inputs_and_associated_outputs() {
    let fixture = common::Fixture::new(
        common::Config {
            traits: include_str!("../fixtures/host_interfaces/reader-generic.kgr"),
            provider: include_str!("../fixtures/host_interfaces/counter-generic.kgr"),
            client: include_str!("../fixtures/host_interfaces/client-generic.kgr"),
            interface_path: &["api"],
            read_impl: "impl Reader<i32> for Counter",
        },
        |_, args| Ok(args[1]),
    );
    let artifact = fixture.decoded_artifact();
    let context = context(false);
    let mut runtime = fixture.runtime();
    common::register_root(&mut runtime);
    let program =
        Compilation::from_artifact(artifact, &Default::default(), &Default::default()).unwrap();
    assert!(program.program().bytecode().source_package().is_none());
    let loaded = runtime
        .load_program(program.program(), Default::default())
        .unwrap();
    runtime.collect_garbage().unwrap();
    let roots = runtime.gc_stats().root_registrations;
    let result = runtime
        .execute(&loaded, ProgramEntry::Main, &[], &context)
        .unwrap();
    assert_eq!(result.return_value.as_i32().unwrap(), 42);
    assert_eq!(*fixture.trace.lock().unwrap(), [0, 42]);
    drop(result);
    runtime.collect_garbage().unwrap();
    assert_eq!(runtime.gc_stats().root_registrations, roots);
}

#[test]
fn dynamic_host_calls_enforce_permissions_and_registered_output_contracts() {
    let calls = Arc::new(Mutex::new(0));
    let recorded = calls.clone();
    let fixture = common::Fixture::new(Default::default(), move |_, args| {
        *recorded.lock().unwrap() += 1;
        Ok(args[1])
    });
    let mut vm = fixture.runtime();
    common::register_root(&mut vm);
    let loaded = load_bytecode(
        &mut vm,
        "permissions",
        artifact_program(fixture.artifact.clone()),
    )
    .unwrap();
    let _loaded_program = loaded;
    let loaded = vm.select_program(&_loaded_program).unwrap();
    vm.collect_garbage().unwrap();
    let roots = vm.gc_stats().root_registrations;
    let value = vm
        .execute_module(&loaded, "boxed", vm.execution_options())
        .unwrap()
        .return_value;
    let method = fixture.method(&loaded);
    assert_eq!(
        vm.invoke_interface_method(&value, &method, &[RootedValue::from(42_i32)])
            .unwrap()
            .as_i32()
            .unwrap(),
        42
    );
    assert_eq!(*calls.lock().unwrap(), 1);
    drop(value);
    vm.collect_garbage().unwrap();
    assert_eq!(vm.gc_stats().root_registrations, roots);

    // Same source-owned trait ABI, different installed associated output. The
    // portable requirement rejects it before any callback can run.
    let mut runtime =
        common::output_installation(include_str!("../fixtures/host_interfaces/counter.kgr"));
    load_bytecode(
        &mut runtime,
        "registered-outputs",
        artifact_program(fixture.artifact.clone()),
    )
    .unwrap();
    let mut runtime =
        common::output_installation(include_str!("../fixtures/host_interfaces/counter-wide.kgr"));
    let error = load_bytecode(
        &mut runtime,
        "registered-outputs",
        artifact_program(fixture.artifact.clone()),
    )
    .unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ModuleValidation);
    assert!(
        error
            .to_string()
            .contains("native declaration differs from its installed contract"),
        "{error}"
    );
}

#[test]
fn interface_method_results_validate_nested_host_roots() {
    let config = common::Config {
        client: include_str!("../fixtures/host_interfaces/client-nested.kgr"),
        traits: include_str!("../fixtures/host_interfaces/reader-nested.kgr"),
        provider: include_str!("../fixtures/host_interfaces/counter-nested.kgr"),
        ..Default::default()
    };
    let fixture = common::Fixture::new(config, |cx, args| {
        let root = cx.runtime().host().root(common::COUNTER).unwrap();
        let root = cx.runtime_mut().host_root_value(root).unwrap();
        let amount = args[1].as_i32().unwrap();
        let owner = cx.runtime().execution_root().unwrap();
        cx.convert_value(&owner, |conversion| {
            let root = conversion.import(&root)?;
            conversion.allocate_tuple(&[root, ValueView::from(amount)])
        })
        .map_err(|error| HostError::new(error.to_string()))
    });
    let context = context(false);
    let mut runtime = fixture.runtime();
    let root = common::register_root(&mut runtime);
    let loaded_program = Compilation::from_artifact(
        fixture.artifact.clone(),
        &Default::default(),
        &Default::default(),
    )
    .unwrap();
    let loaded = runtime
        .load_program(loaded_program.program(), Default::default())
        .unwrap();
    assert_eq!(
        runtime
            .execute(&loaded, ProgramEntry::Main, &[], &context)
            .unwrap()
            .return_value
            .as_i32()
            .unwrap(),
        42
    );
    let value = runtime
        .execute(&loaded, "boxed", &[], &context)
        .unwrap()
        .return_value;
    let method = runtime
        .resolve_interface_method(
            &value,
            &fixture.method(&runtime.select_program(&loaded).unwrap()),
        )
        .unwrap();
    let selected = runtime.select_program(&loaded).unwrap();
    let host_value = runtime.host_root_value(root).unwrap();
    let output = {
        let mut cx = ConversionContext::new(&mut runtime, &selected).unwrap();
        let host_value = cx.import(&host_value).unwrap();
        let tuple = cx
            .allocate_tuple(&[host_value, ValueView::from(42_i32)])
            .unwrap();
        cx.retain(&tuple).unwrap()
    };
    runtime
        .validate_interface_method_result(&method, &output)
        .unwrap();
    let mut foreign = fixture.runtime();
    let foreign_root = common::register_root(&mut foreign);
    let foreign_program = foreign
        .load_program(loaded_program.program(), Default::default())
        .unwrap();
    let foreign_owner = foreign.select_program(&foreign_program).unwrap();
    let foreign_value = foreign.host_root_value(foreign_root).unwrap();
    let invalid_output = {
        let mut cx = ConversionContext::new(&mut foreign, &foreign_owner).unwrap();
        let root = cx.import(&foreign_value).unwrap();
        let tuple = cx.allocate_tuple(&[root, ValueView::from(42_i32)]).unwrap();
        cx.retain(&tuple).unwrap()
    };
    assert_eq!(
        runtime
            .validate_interface_method_result(&method, &invalid_output)
            .unwrap_err()
            .kind(),
        RuntimeErrorKind::ModuleValidation
    );
    assert!(!runtime.is_quarantined());
}

fn artifact_program(
    artifact: DefinitionMetadata<BytecodeArtifact>,
) -> DefinitionMetadata<BytecodeProgram> {
    let (definitions, artifact) = artifact.into_parts();
    DefinitionMetadata::checked(definitions, artifact.program, &Default::default()).unwrap()
}
