use crate::{
    Runtime,
    closure::{ClosureMode, ClosureRecord},
    error::{RuntimeError, trap::TrapReason},
    execution::roots::{ExecutionRoots, ValueBank},
    module::{ExecutableModule, dispatch::CallRouteKind, managed::source::RevisionSource},
    native::conversion::{arguments::ArgumentValues, context::ConversionContext},
    test_support::update_programs as programs,
    value::{carriers::ScopedValue, closures::ClosureObject, strings::StringObject},
};
use kagari_bytecode::{instruction::Slot, module::CallableTarget};
use kagari_exec::ids::FunctionRef;
use kagari_gc::error::GcError;
use kagari_types::{scalar::BuiltinType, ty::Ty};
use std::sync::Arc;

fn captured_function(owner: &ExecutableModule) -> FunctionRef {
    owner
        .bytecode
        .functions
        .iter()
        .find(|function| {
            function.metadata.params.len() == 1
                && owner
                    .bind_call_route(CallableTarget::Script(function.id))
                    .unwrap()
                    .kind()
                    == CallRouteKind::BodyOwned
        })
        .expect("verified generated closure with one String capture")
        .id
}

#[test]
fn retained_host_closure_admission_releases_the_object_after_frame_copy() {
    let source = include_str!("../../../tests/fixtures/metadata/closure.kgr");
    let mut runtime = Runtime::default();
    let program = runtime
        .load_verified_program("host-closure", programs::source_code(source))
        .unwrap();
    let owner = runtime.select_program(&program).unwrap();
    let function = captured_function(&owner);
    runtime.collect_garbage().unwrap();
    let baseline = runtime.gc_stats();
    let text = runtime
        .memory
        .scope(&runtime.resources, |cx, _| {
            let text = StringObject::alloc(cx, "captured by frame".into())?;
            ScopedValue::managed(text).retain(cx)
        })
        .unwrap();
    let root = {
        let mut conversion = ConversionContext::new(&mut runtime, &owner).unwrap();
        let text = conversion.import(&text).unwrap();
        let closure = conversion
            .allocate_script_closure(function, &[text], None, ClosureMode::Retained)
            .unwrap();
        conversion.retain(&closure).unwrap()
    };
    drop(text);
    let mut activation = runtime.enter_execution_stack(&owner).unwrap();
    activation
        .with(|runtime, stack| {
            let execution = runtime.resources().active_session().unwrap().id;
            let before = runtime
                .memory
                .scope(&runtime.resources, |cx, roots| {
                    ExecutionRoots::with(roots, cx, |slots| slots.len(execution, ValueBank::Local))
                })
                .unwrap();
            stack.push_rooted_closure(runtime, &root, ArgumentValues::scalars(&[]))?;
            let after = runtime
                .memory
                .scope(&runtime.resources, |cx, roots| {
                    ExecutionRoots::with(roots, cx, |slots| slots.len(execution, ValueBank::Local))
                })
                .unwrap();
            assert_eq!(
                after, before,
                "the frame borrows the root directly instead of retaining a local copy"
            );
            Ok(())
        })
        .unwrap();
    drop(root);
    activation
        .with(|runtime, stack| {
            runtime.collect_garbage().unwrap();
            assert_eq!(
                runtime.gc_stats().objects,
                baseline.objects + 1,
                "only the captured text remains, not its retired closure object"
            );
            assert_eq!(
                runtime.gc_stats().root_registrations,
                baseline.root_registrations
            );
            let callee = owner
                .execution()
                .callee(CallableTarget::Script(function))
                .unwrap();
            let location = {
                let frame = stack.current(runtime)?;
                let register = Slot::new(callee.parameter_slots[0]);
                frame.read_slot(runtime, register)?.location().unwrap()
            };
            runtime
                .memory
                .scope(&runtime.resources, |cx, roots| {
                    ExecutionRoots::with(roots, cx, |source| {
                        let value = source.get(location)?;
                        StringObject::read(source.scope(), value, |text| {
                            assert_eq!(text, "captured by frame")
                        })
                    })
                })
                .unwrap();
            Ok(())
        })
        .unwrap();
    drop(activation);
    runtime.collect_garbage().unwrap();
    assert_eq!(runtime.gc_stats().objects, baseline.objects);
    assert_eq!(
        runtime.gc_stats().root_registrations,
        baseline.root_registrations
    );
}

#[test]
fn captured_values_and_exact_body_survive_independent_sources_without_host_roots() {
    let source = include_str!("../../../tests/fixtures/metadata/closure.kgr");
    let mut runtime = Runtime::default();
    let program = runtime
        .load_verified_program("closure", programs::source_code(source))
        .unwrap();
    let owner = runtime.select_program(&program).unwrap();
    let function = captured_function(&owner);
    let record = Arc::new(
        ClosureRecord::script(&runtime, &owner, function, 1, None, ClosureMode::Ordinary).unwrap(),
    );
    assert!(record.call_route().is_none());
    assert!(record.signature().params.is_empty());
    assert_eq!(
        record.signature().result.ty(),
        &Ty::builtin(BuiltinType::String)
    );
    runtime.collect_garbage().unwrap();
    let baseline = runtime.gc_stats();
    let original = runtime.memory.enter_execution(&runtime.resources).unwrap();
    let location = runtime
        .with_revision_origin(&owner, RevisionSource::Current, |slots, body| {
            let captured = StringObject::alloc(slots.scope(), "retained capture".into())?;
            let object = ClosureObject::alloc(
                slots.scope(),
                record.clone(),
                body,
                None,
                &[ScopedValue::managed(captured)],
                Default::default(),
            )?;
            slots.push_local(original, ScopedValue::managed(object))
        })
        .unwrap();
    let original_view = runtime.memory.inspect_value(location).unwrap();
    let survivor = runtime.memory.enter_execution(&runtime.resources).unwrap();
    let copied = runtime
        .memory
        .scope(&runtime.resources, |cx, roots| {
            ExecutionRoots::with(roots, cx, |slots| {
                let value = slots.get(location)?;
                slots.push_local(survivor, value)
            })
        })
        .unwrap();
    runtime
        .memory
        .retire_execution(&runtime.resources, original)
        .unwrap();
    runtime.collect_garbage().unwrap();
    assert_eq!(runtime.gc_stats().objects, baseline.objects + 2);
    assert_eq!(
        runtime.gc_stats().root_registrations,
        baseline.root_registrations
    );
    assert_eq!(
        runtime.resolve_closure(&original_view).unwrap_err(),
        RuntimeError::from(TrapReason::InvalidClosureHandle)
    );
    let current_view = runtime.memory.inspect_value(copied).unwrap();
    let observed = runtime.resolve_closure(&current_view).unwrap();
    assert!(Arc::ptr_eq(&observed, &record));
    let (captured, body) = runtime
        .memory
        .scope(&runtime.resources, |cx, roots| {
            ExecutionRoots::with(roots, cx, |slots| {
                let value = slots.get(copied)?;
                let object = slots
                    .scope()
                    .downcast::<ClosureObject>(value.object().ok_or(GcError::Representation)?)?;
                let captured = ClosureObject::capture(slots.scope(), object, 0)?;
                let captured = slots
                    .scope()
                    .downcast::<StringObject>(captured.object().ok_or(GcError::Representation)?)?;
                let captured = slots
                    .scope()
                    .read(captured, |captured| captured.as_str().to_owned());
                let body =
                    ClosureObject::body(slots.scope(), object).expect("exact generated body");
                let body = slots
                    .scope()
                    .read(body, |body| body.code().program_identity());
                Ok((captured, body))
            })
        })
        .unwrap();
    assert_eq!(captured, "retained capture");
    assert_eq!(body, owner.program_identity());
    let named_function = owner
        .bytecode
        .functions
        .iter()
        .find(|function| function.name == "make")
        .unwrap()
        .id;
    let named_record = Arc::new(
        ClosureRecord::script(
            &runtime,
            &owner,
            named_function,
            0,
            None,
            ClosureMode::Ordinary,
        )
        .unwrap(),
    );
    assert!(named_record.call_route().is_some());
    let named_source = runtime.memory.enter_execution(&runtime.resources).unwrap();
    let named_location = runtime
        .with_revision_origin(&owner, RevisionSource::Current, |slots, body| {
            let object = ClosureObject::alloc(
                slots.scope(),
                named_record.clone(),
                body,
                None,
                &[],
                Default::default(),
            )?;
            slots.push_local(named_source, ScopedValue::managed(object))
        })
        .unwrap();
    let staged = runtime
        .stage_reload_program(&program, None, programs::bytecode(source, Some(&owner)))
        .unwrap();
    runtime.publish_staged_reload(staged).unwrap();
    let current = runtime.select_program(&program).unwrap();
    assert_ne!(current.publication_token(), owner.publication_token());
    runtime.collect_garbage().unwrap();
    assert!(
        runtime.modules.contains_module(&owner).unwrap(),
        "exact closure retains old mutable body state"
    );
    assert_eq!(
        observed.observe(&runtime).unwrap().publication,
        owner.publication_token()
    );
    assert_eq!(
        named_record.observe(&runtime).unwrap().publication,
        current.publication_token()
    );
    runtime
        .memory
        .retire_execution(&runtime.resources, survivor)
        .unwrap();
    runtime.collect_garbage().unwrap();
    assert!(
        !runtime.modules.contains_module(&owner).unwrap(),
        "a named relationship and pure records do not retain the old body"
    );
    let named_view = runtime.memory.inspect_value(named_location).unwrap();
    let named = runtime.resolve_closure(&named_view).unwrap();
    assert_eq!(
        named.observe(&runtime).unwrap().publication,
        current.publication_token()
    );
    runtime
        .memory
        .retire_execution(&runtime.resources, named_source)
        .unwrap();
    runtime.collect_garbage().unwrap();
    assert_eq!(runtime.gc_stats().objects, baseline.objects);
    assert_eq!(
        runtime.gc_stats().root_registrations,
        baseline.root_registrations
    );
    assert_eq!(
        runtime.resolve_closure(&current_view).unwrap_err(),
        RuntimeError::from(TrapReason::InvalidClosureHandle)
    );
    // Even both surviving Arc records are facts rather than graph roots.
    assert_eq!(
        observed.signature().result.ty(),
        record.signature().result.ty()
    );
    assert!(!runtime.is_quarantined());
}
