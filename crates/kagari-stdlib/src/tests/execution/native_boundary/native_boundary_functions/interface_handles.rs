use super::{fixture, fixture_without_foundation};
use crate::tests::{
    execution::native_boundary::compile_without_foundation, support::bytecode::reload_bytecode,
};
use crate::{namespaces, test_library};
use kagari_common::identity::{DefinitionKind, DefinitionPath, DefinitionPathSegment};
use kagari_runtime::{
    error::RuntimeErrorKind,
    native::{
        binding::NativeResult,
        builder::ModuleBuilder,
        catalog::DeclarationCatalog,
        conversion::KagariType,
        declarations::{FunctionDecl, MethodDecl},
        interfaces::Interface,
        typed::NativeContext,
        types::Type,
    },
};

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

const SOURCE: &str =
    include_str!("../../../../../tests/fixtures/native/interface-retained-handles.kgr");

#[test]
fn retained_interface_round_trips_preserve_application_and_aliases() {
    let (mut vm, owner) = fixture(SOURCE, None);
    let _owner_program = owner;
    let _owner = vm.select_program(&_owner_program).unwrap();
    vm.collect_garbage().unwrap();
    let baseline = vm.gc_stats();
    let make = vm
        .bind_function::<(), Interface>(&_owner_program.root(), "make")
        .unwrap();
    let read = vm
        .bind_function::<(Interface,), i32>(&_owner_program.root(), "read")
        .unwrap();
    let wrong = vm
        .bind_function::<(Interface,), String>(&_owner_program.root(), "read_string")
        .unwrap();
    let value = vm.call(&make, ()).unwrap();
    vm.collect_garbage().unwrap();
    assert_eq!(vm.call(&read, (value.clone(),)).unwrap(), 42);
    assert!(vm.call(&wrong, (value.clone(),)).is_err());
    let wrapped: Option<Interface> = vm
        .execute_typed(
            &_owner_program,
            "wrap",
            (value.clone(),),
            &Default::default(),
        )
        .unwrap();
    drop(value);
    assert_eq!(vm.call(&read, (wrapped.unwrap(),)).unwrap(), 42);
    let (mut foreign, foreign_owner) = fixture(SOURCE, None);
    let _foreign_owner_program = foreign_owner;
    let foreign_read = foreign
        .bind_function::<(Interface,), i32>(&_foreign_owner_program.root(), "read")
        .unwrap();
    let value = vm.call(&make, ()).unwrap();
    assert!(foreign.call(&foreign_read, (value.clone(),)).is_err());
    drop(value);
    vm.collect_garbage().unwrap();
    assert_eq!(vm.gc_stats().objects, baseline.objects);
    assert_eq!(
        vm.gc_stats().root_registrations,
        baseline.root_registrations
    );
}

struct ReadonlyInt;

impl KagariType for ReadonlyInt {
    fn kagari_type(catalog: &DeclarationCatalog) -> NativeResult<Type> {
        let contract = catalog.trait_reference(&DefinitionPath {
            module: namespaces::module("example", "interface_handles").unwrap(),
            path: vec![DefinitionPathSegment {
                kind: DefinitionKind::Trait,
                name: "Readonly".into(),
                occurrence: 0,
            }],
        })?;
        Ok(contract.apply([i32::kagari_type(catalog)?])?.ty())
    }
}

#[test]
fn typed_native_interfaces_keep_readonly_views_and_survive_collection() {
    let calls = Arc::new(AtomicUsize::new(0));
    let observed = calls.clone();
    let mut builder =
        ModuleBuilder::new("example::interface_handles", test_library::catalog()).unwrap();
    let mut declaration = builder.define_trait("Readonly").unwrap();
    let item = declaration.type_parameter("T").unwrap();
    declaration
        .define_method(MethodDecl::instance("get").returns(item.ty()))
        .unwrap();
    let contract = declaration.finish().unwrap();
    let readonly = contract.apply([Type::i32()]).unwrap().ty();
    let retain = builder
        .define_function(
            FunctionDecl::new("retain")
                .parameter("value", readonly.clone())
                .returns(readonly),
        )
        .unwrap();
    builder
        .bind(
            retain,
            move |cx: &mut NativeContext<'_>,
                  (value,): (Interface<ReadonlyInt>,)|
                  -> NativeResult<Interface<ReadonlyInt>> {
                observed.fetch_add(1, Ordering::Relaxed);
                cx.collect_garbage()?;
                Ok(value)
            },
        )
        .unwrap();
    let module = builder.finish().unwrap();
    let (mut vm, _owner_program) = fixture_without_foundation(
        include_str!(
            "../../../../../tests/fixtures/native/authored-interface-readonly-handles.kgr"
        ),
        Some((
            &module,
            include_str!(
                "../../../../../tests/fixtures/native/authored-interface-readonly-provider.kgr"
            ),
        )),
    );
    let _owner = vm.select_program(&_owner_program).unwrap();
    vm.collect_garbage().unwrap();
    let baseline = vm.gc_stats();
    let readonly: Interface<ReadonlyInt> = vm
        .execute_typed(&_owner_program, "make", (), &Default::default())
        .unwrap();
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    vm.collect_garbage().unwrap();
    let typed_error = vm
        .execute_typed::<_, i32>(
            &_owner_program,
            "write",
            (readonly.clone(),),
            &Default::default(),
        )
        .unwrap_err();
    assert_eq!(typed_error.kind(), RuntimeErrorKind::ModuleValidation);
    assert_eq!(
        vm.execute_typed::<_, i32>(&_owner_program, "read", (readonly,), &Default::default())
            .unwrap(),
        42
    );
    let dynamic: Interface = vm
        .execute_typed(&_owner_program, "make", (), &Default::default())
        .unwrap();
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    let dynamic_error = vm
        .execute_typed::<_, i32>(
            &_owner_program,
            "write",
            (dynamic.clone(),),
            &Default::default(),
        )
        .unwrap_err();
    assert_eq!(dynamic_error.kind(), RuntimeErrorKind::ModuleValidation);
    assert!(dynamic_error.to_string().contains("interface view differs"));
    assert_eq!(
        vm.execute_typed::<_, i32>(&_owner_program, "read", (dynamic,), &Default::default())
            .unwrap(),
        42
    );
    let mutable: Interface = vm
        .execute_typed(&_owner_program, "make_mutable", (), &Default::default())
        .unwrap();
    assert_eq!(
        vm.execute_typed::<_, i32>(&_owner_program, "write", (mutable,), &Default::default())
            .unwrap(),
        0
    );
    vm.collect_garbage().unwrap();
    assert_eq!(vm.gc_stats().objects, baseline.objects);
    assert_eq!(
        vm.gc_stats().root_registrations,
        baseline.root_registrations
    );
}

#[test]
fn retained_interfaces_select_current_dispatch_after_reload_and_thread_transfer() {
    let source = include_str!(
        "../../../../../tests/fixtures/native/retained-interface-current-dispatch.kgr"
    );
    let (mut vm, old) = fixture_without_foundation(source, None);
    let _old_program = old;
    let old = vm.select_program(&_old_program).unwrap();
    vm.collect_garbage().unwrap();
    let baseline = vm.gc_stats();
    let value: Interface = vm
        .execute_typed(&_old_program, "make", (), &Default::default())
        .unwrap();
    let alias = value.clone();
    // Change both code and constructor data while preserving the public contract.
    for pattern in ["Holder { value: 41 }", "self.value + 1"] {
        assert_eq!(source.matches(pattern).count(), 1, "{pattern}");
    }
    let source = source
        .replace("Holder { value: 41 }", "Holder { value: 7 }")
        .replace("self.value + 1", "self.value + 2");
    reload_bytecode(
        &mut vm,
        &_old_program,
        Some("functions".into()),
        compile_without_foundation(&source, None),
    )
    .unwrap();
    let _new_program = _old_program.clone();
    let _new = vm.select_program(&_new_program).unwrap();
    std::thread::spawn(move || {
        vm.collect_garbage().unwrap();
        assert_eq!(
            vm.execute_typed::<_, i32>(&_new_program, "read", (value,), &Default::default())
                .unwrap(),
            43
        );
        let new_value: Interface = vm
            .execute_typed(&_new_program, "make", (), &Default::default())
            .unwrap();
        assert_eq!(
            vm.execute_typed::<_, i32>(&_new_program, "read", (new_value,), &Default::default())
                .unwrap(),
            9
        );
        vm.collect_garbage().unwrap();
        assert!(vm.validate_executable_module(&old).is_ok());
        drop(alias);
        vm.collect_garbage().unwrap();
        assert!(vm.validate_executable_module(&old).is_err());
        assert_eq!(vm.gc_stats().objects, baseline.objects);
        assert_eq!(
            vm.gc_stats().root_registrations,
            baseline.root_registrations
        );
    })
    .join()
    .unwrap();
}
