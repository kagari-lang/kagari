//! Concrete scalar native bindings remain usable from decoded code and as callable values.
use crate::authored_standard;
use crate::tests::execution::native_boundary::{
    compile_program,
    native_boundary_interfaces::generic_identity_module,
    support::{declaration_query, round_trip_program},
};
use kagari_runtime::native::{conversion::context::ConversionContext, function_handle::Function};

#[cfg(test)]
use crate::tests::support::bytecode::load_bytecode;
use kagari_base::identity::DefinitionKind;
use kagari_types::{scalar::BuiltinType, ty::Ty};
use std::slice;

#[test]
fn source_free_concrete_native_application_reuses_binding_without_retaining_old_code() {
    let module = generic_identity_module();
    let declaration = declaration_query(&module, DefinitionKind::Function, "identity");
    let program = compile_program(
        include_str!("../../../../../tests/fixtures/native/function-concrete-application.kgr"),
        Some((
            &module,
            include_str!("../../../../../tests/fixtures/native/generic-identity-provider.kgr"),
        )),
    );

    let imports = &program.modules[program.root.index()].native_imports;
    let import = imports
        .iter()
        .find(|import| import.instance.declaration == declaration)
        .unwrap();
    assert_eq!(import.instance.arguments, [Ty::builtin(BuiltinType::I32)]);
    assert_eq!(import.signature.params, import.instance.arguments);
    assert_eq!(import.signature.result, Ty::builtin(BuiltinType::I32));
    let decoded = round_trip_program(program);
    let mut runtime = authored_standard::STANDARD.runtime(Default::default());
    module.install(&mut runtime).unwrap();
    let owner = load_bytecode(&mut runtime, "concrete-application", decoded).unwrap();
    let _owner_program = owner;
    let owner = runtime.select_program(&_owner_program).unwrap();
    let mut vm = runtime;
    vm.collect_garbage().unwrap();
    let baseline = vm.gc_stats();
    assert_eq!(
        vm.execute_typed::<(), i32>(&_owner_program, "evidence", (), &Default::default())
            .unwrap(),
        42
    );
    assert_eq!(
        vm.execute_typed::<(), i32>(&_owner_program, "specialized", (), &Default::default())
            .unwrap(),
        7
    );
    vm.collect_garbage().unwrap();
    let prepared = vm.gc_stats();
    // This closed scalar application is edge-free. Its checked facts do not
    // require a managed environment or a persistent Host root after invocation.
    assert_eq!(prepared.objects, baseline.objects);
    assert_eq!(prepared.provider_units, baseline.provider_units);
    assert_eq!(prepared.root_registrations, baseline.root_registrations);
    let argument = ConversionContext::new(&mut vm, &owner)
        .unwrap()
        .type_for::<i32>()
        .unwrap();
    let identity = vm
        .bind_function_application_declaration::<(i32,), i32>(
            &_owner_program.root(),
            &declaration,
            slice::from_ref(&argument),
        )
        .unwrap();
    let duplicate = vm
        .bind_function_application_declaration::<(i32,), i32>(
            &_owner_program.root(),
            &declaration,
            &[argument],
        )
        .unwrap();
    vm.collect_garbage().unwrap();
    assert_eq!(vm.gc_stats().objects, prepared.objects);
    assert_eq!(vm.gc_stats().provider_units, prepared.provider_units);
    assert_eq!(
        vm.gc_stats().root_registrations,
        prepared.root_registrations
    );
    assert_eq!(vm.call(&identity, (41,)).unwrap(), 41);
    drop(identity);
    vm.collect_garbage().unwrap();
    assert_eq!(vm.call(&duplicate, (42,)).unwrap(), 42);
    let boxed: Function<(i32,), i32> = vm
        .execute_typed(
            &_owner_program,
            "echo",
            (duplicate.clone(),),
            &Default::default(),
        )
        .unwrap();
    drop(duplicate);
    vm.collect_garbage().unwrap();
    assert_eq!(vm.call(&boxed, (44,)).unwrap(), 44);
    assert_eq!(
        vm.execute_typed::<_, i32>(
            &_owner_program,
            "invoke",
            (boxed.clone(),),
            &Default::default()
        )
        .unwrap(),
        43
    );
    // Passing the handle through Script creates a callable value, not a new application.
    // A later ordinary invocation must select the replacement publication.
    let candidate = vm
        .stage_reload_verified_program(
            &_owner_program,
            Some("concrete-application".into()),
            owner.verified_program().clone(),
        )
        .unwrap();
    vm.publish_staged_reload(candidate).unwrap();
    vm.collect_garbage().unwrap();
    assert_eq!(vm.call(&boxed, (45,)).unwrap(), 45);
    drop(boxed);
    vm.collect_garbage().unwrap();
    // The named callable's actual retained owner ends with its last alias.
    // Scalar preparation itself must not keep the obsolete revision alive.
    assert!(vm.validate_executable_module(&owner).is_err());
    assert_eq!(vm.gc_stats().objects, baseline.objects);
    let current = vm.select_program(&_owner_program).unwrap();
    let candidate = vm
        .stage_reload_verified_program(&_owner_program, None, current.verified_program().clone())
        .unwrap();
    vm.publish_staged_reload(candidate).unwrap();
    vm.collect_garbage().unwrap();
    assert!(vm.validate_executable_module(&current).is_err());
    assert_eq!(vm.gc_stats().objects, baseline.objects);
    assert_eq!(vm.gc_stats().provider_units, baseline.provider_units);
    assert_eq!(
        vm.gc_stats().root_registrations,
        baseline.root_registrations
    );
}
