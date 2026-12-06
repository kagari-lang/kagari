use super::{fixture, fixture_without_foundation};
use crate::tests::{
    execution::native_boundary::{
        compile_program, publish_unused_version, support::round_trip_program,
    },
    support::{
        bytecode::{load_bytecode, reload_bytecode},
        checked_provider,
    },
};
use crate::{namespaces, test_library};

use kagari_runtime::{
    RuntimeConfig,
    error::RuntimeErrorKind,
    execution::memory::GcHeapConfig,
    native::{
        assembly::authoring::PendingBinding,
        binding::{NativeBinding, NativeResult},
        builder::ModuleBuilder,
        declarations::{CallableRequirement, FunctionDecl, MethodDecl, SelectedCall},
        objects::Object,
        selected_method::SelectedMethod,
        typed::NativeContext,
        types::Type,
    },
    session::ExecutionPhase,
};

use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicUsize, Ordering},
};

type Read = SelectedMethod<(Object, i32), i32>;
type Twice = SelectedMethod<(Object,), i32>;
type Base = SelectedMethod<(), i32>;

#[test]
fn selected_handles_retain_generic_default_and_static_calls_across_gc_and_reload() {
    let effects = Arc::new(AtomicUsize::new(0));
    let retained: Arc<Mutex<Option<(Read, Twice, Base)>>> = Arc::default();
    let foreign_requirement = Arc::new(OnceLock::<SelectedCall>::new());
    let provider = checked_provider::prepare(
        namespaces::module("example", "selected").unwrap(),
        include_str!("../../../../../tests/fixtures/native/selected-read-provider.kgr"),
        |_, signature| match signature.name.as_str() {
            "tick" => {
                let observed = effects.clone();
                (
                    vec![],
                    PendingBinding::implementation_send(
                        move |cx: &mut NativeContext<'_>, (): ()| -> NativeResult<()> {
                            observed.fetch_add(1, Ordering::Relaxed);
                            cx.collect_garbage()?;
                            Ok(())
                        },
                    ),
                )
            }
            "twice" => (
                vec![checked_provider::receiver_requirement(signature, "read")],
                PendingBinding::implementation_with_send(|view| {
                    let read = SelectedCall::at_slot(view.declaration(), 0)?;
                    Ok(NativeBinding::declared(
                        view.declaration(),
                        move |cx, (receiver,): (Object,)| {
                            let read = cx.selected_method::<(Object, i32), i32>(&read)?;
                            Ok(read.call(cx, (receiver, 1))? * 2)
                        },
                    ))
                }),
            ),
            "wrong" | "capture" => {
                let is_wrong = signature.name == "wrong";
                let receiver = signature.generic_params[0].as_type();
                let interface = &signature.bounds[0].constraints[0].declaration;
                let members = if is_wrong {
                    &["read"][..]
                } else {
                    &["read", "twice", "base"][..]
                };
                let requirements = members
                    .iter()
                    .map(|name| checked_provider::requirement(receiver.clone(), interface, name))
                    .collect();
                let foreign = foreign_requirement.clone();
                let saved = retained.clone();
                let callback = PendingBinding::implementation_with_send(move |view| {
                    let read_key = SelectedCall::at_slot(view.declaration(), 0)?;
                    if is_wrong {
                        foreign.set(read_key).unwrap();
                        return Ok(NativeBinding::declared(
                            view.declaration(),
                            |_, (_item,): (Object,)| -> NativeResult<i32> { Ok(0) },
                        ));
                    }
                    let twice_key = SelectedCall::at_slot(view.declaration(), 1)?;
                    let base_key = SelectedCall::at_slot(view.declaration(), 2)?;
                    Ok(NativeBinding::declared(
                        view.declaration(),
                        move |cx, (receiver,): (Object,)| {
                            let wrong_key = foreign.get().expect("other binding was prepared");
                            assert!(cx.selected_method::<(Object, i32), i32>(wrong_key).is_err());
                            assert!(cx.selected_method::<(Object,), i32>(&read_key).is_err());
                            assert!(
                                cx.selected_method::<(Object, i32), bool>(&read_key)
                                    .is_err()
                            );
                            let read = cx.selected_method::<(Object, i32), i32>(&read_key)?;
                            let twice = cx.selected_method::<(Object,), i32>(&twice_key)?;
                            let base = cx.selected_method::<(), i32>(&base_key)?;
                            cx.collect_garbage()?;
                            assert_eq!(base.call(cx, ())?, 20);
                            let result = twice.call(cx, (receiver,))?;
                            *saved.lock().unwrap() = Some((read, twice, base));
                            Ok(result)
                        },
                    ))
                });
                (requirements, callback)
            }
            name => panic!("unexpected Native provider entry {name}"),
        },
    );
    let source =
        include_str!("../../../../../tests/fixtures/native/function-selected-retained.kgr");
    let mut vm = provider.installation.runtime(RuntimeConfig {
        gc: GcHeapConfig {
            collection_threshold: Some(1),
            ..Default::default()
        },
        ..Default::default()
    });
    let old = load_bytecode(
        &mut vm,
        "functions",
        round_trip_program(provider.compile(source)),
    )
    .unwrap();
    let _old_program = old;
    let old = vm.select_program(&_old_program).unwrap();
    let run = vm
        .bind_function::<(), i32>(&_old_program.root(), "run")
        .unwrap();
    let make = vm
        .bind_function::<(), Object>(&_old_program.root(), "make")
        .unwrap();
    assert_eq!(vm.call(&run, ()).unwrap(), 42);
    let (read, twice, base) = retained.lock().unwrap().take().unwrap();
    let receiver = vm.call(&make, ()).unwrap();
    vm.collect_garbage().unwrap();
    let mut cx = vm.context(&old).unwrap();
    assert_eq!(read.call(&mut cx, (receiver.clone(), 1)).unwrap(), 21);
    let before = effects.load(Ordering::Relaxed);
    assert!(read.call(&mut cx, (receiver.clone(), 0)).is_err());
    assert_eq!(effects.load(Ordering::Relaxed), before + 1);
    assert_eq!(twice.call(&mut cx, (receiver.clone(),)).unwrap(), 42);
    assert_eq!(base.call(&mut cx, ()).unwrap(), 20);
    drop(cx);
    assert_eq!(source.matches("self.amount / divisor").count(), 1);
    let updated = source.replace("self.amount / divisor", "(self.amount + 1) / divisor");
    let staged = vm
        .stage_reload_program(
            &_old_program,
            Some("functions".into()),
            provider.compile(&updated),
        )
        .unwrap();
    {
        let mut cx = vm.context(staged.module()).unwrap();
        let mut options = cx.runtime().execution_options();
        options.phase = ExecutionPhase::CandidateInitialization;
        let mut session = cx
            .runtime_mut()
            .begin_candidate_initialization(&staged)
            .unwrap();
        let mut nested = session.runtime_mut().context(staged.module()).unwrap();
        assert!(base.call_with_options(&mut nested, (), options).is_err());
    }
    drop(staged);
    reload_bytecode(
        &mut vm,
        &_old_program,
        Some("functions".into()),
        provider.compile(&updated),
    )
    .unwrap();
    let _published_program = _old_program.clone();
    let published = vm.select_program(&_published_program).unwrap();
    let new_run = vm
        .bind_function::<(), i32>(&_published_program.root(), "run")
        .unwrap();
    assert_eq!(vm.call(&new_run, ()).unwrap(), 44);
    let (_, new_twice, _) = retained.lock().unwrap().take().unwrap();
    let mut cx = vm.context(&published).unwrap();
    assert_eq!(twice.call(&mut cx, (receiver.clone(),)).unwrap(), 44);
    // Arguments keep their original evidence; ordinary method code is current.
    assert_eq!(new_twice.call(&mut cx, (receiver.clone(),)).unwrap(), 44);
    let wrong_receiver: Object = cx
        .runtime_mut()
        .execute_typed(
            &_published_program,
            "wrong_receiver",
            (),
            &Default::default(),
        )
        .unwrap();
    let before = effects.load(Ordering::Relaxed);
    assert!(new_twice.call(&mut cx, (wrong_receiver,)).is_err());
    assert_eq!(effects.load(Ordering::Relaxed), before);
    let (mut foreign, foreign_owner) = fixture_without_foundation("pub fn main() {}", None);
    let _foreign_owner_program = foreign_owner;
    let foreign_owner = foreign.select_program(&_foreign_owner_program).unwrap();
    assert!(
        base.call(&mut foreign.context(&foreign_owner).unwrap(), ())
            .is_err()
    );
    drop(cx);
    // Receiver/type evidence retains the old publication; the ordinary static
    // method binding alone must not keep its obsolete code alive.
    vm.collect_garbage().unwrap();
    assert!(vm.validate_executable_module(&old).is_ok());
    drop((run, make, receiver, read, twice));
    vm.collect_garbage().unwrap();
    assert!(vm.validate_executable_module(&old).is_err());
    assert_eq!(
        base.call(&mut vm.context(&published).unwrap(), ()).unwrap(),
        20
    );
    drop(base);
}

#[test]
fn typed_generic_native_selected_member_keeps_applied_object_results_and_rejects_other_shapes() {
    let mut module =
        ModuleBuilder::new("example::selected_generic", test_library::catalog()).unwrap();
    let mut contract = module.define_trait("Identity").unwrap();
    let method = contract
        .define_method(MethodDecl::instance("identity"))
        .unwrap();
    contract
        .method(&method, |method| {
            let item = method.type_parameter("T")?.ty();
            method.parameter("item", item.clone())?;
            method.returns(item)?;
            Ok(())
        })
        .unwrap();
    let contract = contract.finish().unwrap();
    let invoke = module.define_function(FunctionDecl::new("invoke")).unwrap();
    let key = module
        .function(&invoke, |function| {
            let source = function.type_parameter("S")?.ty();
            let item = function.type_parameter("T")?.ty();
            function.parameter("source", source.clone())?;
            function.parameter("item", item.clone())?;
            function.returns(item.clone())?;
            function.bound(source.clone(), contract.apply([])?)?;
            function.requires(
                CallableRequirement::method(source, contract.method("identity")?)?
                    .arguments([item])?,
            )
        })
        .unwrap();
    let effects = Arc::new(AtomicUsize::new(0));
    let observed = effects.clone();
    module
        .bind(
            invoke,
            move |cx: &mut NativeContext<'_>,
                  (source, item): (Object, Object)|
                  -> NativeResult<Object> {
                observed.fetch_add(1, Ordering::Relaxed);
                let operation = cx.selected_method::<(Object, Object), Object>(&key)?;
                cx.collect_garbage()?;
                let result = operation.call(cx, (source, item))?;
                cx.collect_garbage()?;
                Ok(result)
            },
        )
        .unwrap();
    let module = module.finish().unwrap();
    let provider = Some((
        &module,
        include_str!("../../../../../tests/fixtures/native/selected-generic-provider.kgr"),
    ));
    let (mut vm, owner) = fixture(
        include_str!("../../../../../tests/fixtures/native/selected-generic-object-results.kgr"),
        provider,
    );
    let wrong = round_trip_program(compile_program(
        include_str!("../../../../../tests/fixtures/native/selected-generic-wrong-shape.kgr"),
        provider,
    ));
    let error = load_bytecode(&mut vm, "wrong-shape", wrong).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ModuleValidation);
    assert!(
        error
            .to_string()
            .contains("object conversion requires a script struct")
    );
    assert_eq!(effects.load(Ordering::Relaxed), 0);
    let _owner_program = owner;
    let owner = vm.select_program(&_owner_program).unwrap();
    vm.collect_garbage().unwrap();
    let baseline = vm.gc_stats();
    {
        let run = vm
            .bind_function::<(), Object>(&_owner_program.root(), "run")
            .unwrap();
        let item = vm.call(&run, ()).unwrap();
        let ty = vm.bind_type(&_owner_program.root(), "Item", &[]).unwrap();
        let value = vm.bind_field::<i32>(&ty, "value").unwrap();
        vm.collect_garbage().unwrap();
        assert_eq!(
            item.get(&mut vm.context(&owner).unwrap(), &value).unwrap(),
            43
        );
        assert_eq!(effects.load(Ordering::Relaxed), 1);
        assert_eq!(vm.resources().counters().current_call_depth, 0);
        drop(item);
    }
    publish_unused_version(&mut vm, &_owner_program);
    vm.collect_garbage().unwrap();
    assert_eq!(vm.gc_stats().objects, baseline.objects);
    assert_eq!(
        vm.gc_stats().root_registrations,
        baseline.root_registrations
    );
}

#[test]
fn selected_primitive_operations_use_checked_typed_arguments() {
    let declarations = test_library::catalog();
    let mut module = ModuleBuilder::new("example::selected_hash", declarations).unwrap();
    let hash = test_library::trait_ref("Hash");
    let function = module
        .define_function(FunctionDecl::new("repeat").returns(Type::i64()))
        .unwrap();
    let key = module
        .function(&function, |function| {
            let item = function.type_parameter("T")?.ty();
            function.parameter("item", item.clone())?;
            function.bound(item.clone(), hash.apply([])?)?;
            function.requires(CallableRequirement::method(item, hash.method("hash")?)?)
        })
        .unwrap();
    module
        .bind(
            function,
            move |cx: &mut NativeContext<'_>, (item,): (i32,)| -> NativeResult<i64> {
                let operation = cx.selected_method::<(i32,), i64>(&key)?;
                let result = operation.call(cx, (item,))?;
                cx.collect_garbage()?;
                assert_eq!(operation.call(cx, (item,))?, result);
                Ok(result)
            },
        )
        .unwrap();
    let module = module.finish().unwrap();
    let (mut vm, owner) = fixture(
        include_str!("../../../../../tests/fixtures/native/function-selected-primitive.kgr"),
        Some((
            &module,
            include_str!("../../../../../tests/fixtures/native/selected-hash-provider.kgr"),
        )),
    );
    let _owner_program = owner;
    let _owner = vm.select_program(&_owner_program).unwrap();
    vm.collect_garbage().unwrap();
    let baseline = vm.gc_stats();
    assert!(
        vm.execute_typed::<_, bool>(&_owner_program, "run", (), &Default::default())
            .unwrap()
    );
    vm.collect_garbage().unwrap();
    assert_eq!(
        vm.gc_stats().root_registrations,
        baseline.root_registrations
    );
}
