use std::slice;

mod indexed;
mod struct_calls;

use kagari_base::cancellation::CancellationToken;
use kagari_core_source::include_foundation;
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};
use kagari_types::{scalar::BuiltinType, ty::Ty};

use crate::{
    api::{
        compact_fixture::compile_fixture,
        engine::Engine,
        program::{BindError, Program, StructBindError, inherent::InherentBindError},
        runtime::reflection::StructFieldBindError,
        tests::stripped,
        value::StringRoot,
    },
    code::tests::patch,
    compact::{ConversionLimits, Update, ValType, Value},
    heap::GcError,
    native::bundled::CompactProviders,
    vm::{ExecutionError, Fault, RuntimeLimits, aggregate::ReflectionAccessError},
};

const URI: &str = "compact-kernel-value-reflection.kgr";
const SOURCE: &str = include_str!("../../../../tests/fixtures/compact-kernel-value-reflection.kgr");

fn load_program(cancel: &CancellationToken) -> Program {
    let draft = compile_fixture(SourceFile::new(URI, SOURCE), None, &[], cancel);
    let product = stripped(draft, cancel);
    CompactProviders::core(cancel)
        .unwrap()
        .into_engine()
        .link(product, cancel)
        .unwrap()
}

#[test]
fn reflected_public_fields_alias_script_storage_and_root_managed_values() {
    let cancel = CancellationToken::default();
    let program = load_program(&cancel);
    let saved = program.bind_struct::<()>("saved").unwrap();
    let fresh = program
        .bind_struct_as::<()>("fresh", "PublicCounter", &[])
        .unwrap();
    let check = program.bind::<(), i32>("check").unwrap();
    let label = program.bind::<(), StringRoot>("saved_label").unwrap();
    let mut runtime = program.runtime(RuntimeLimits::default());
    let receiver = runtime.call_struct(&saved, ()).unwrap();
    let dynamic = program.function("saved").unwrap();
    let ty = program.public_type("PublicCounter", &[]).unwrap().ty;
    assert_eq!(dynamic.return_type(), &ValType::Struct(ty.clone()));
    let Value::Struct(alias) = runtime.call_dynamic(&dynamic, &[]).unwrap() else {
        panic!("expected rooted counter")
    };
    assert_eq!(runtime.reflect_type_of(&receiver).unwrap(), &ty);
    assert_eq!(
        runtime
            .reflect_get_field::<i32>(&receiver, "count", &cancel)
            .unwrap(),
        5
    );
    assert!(
        runtime
            .reflect_get_field::<bool>(&receiver, "ready", &cancel)
            .unwrap()
    );
    runtime
        .reflect_set_field::<i32>(&receiver, "count", -7, &cancel)
        .unwrap();
    assert_eq!(
        runtime
            .reflect_get_field::<i32>(&alias, "count", &cancel)
            .unwrap(),
        -7
    );
    assert_eq!(runtime.call_with_cancel(check, (), &cancel).unwrap(), 92);

    let fresh = runtime
        .call_struct_with_cancel(&fresh, (), &cancel)
        .unwrap();
    let text = "a".repeat(200) + "🦀";
    let replacement = runtime.root_string_with_cancel(&text, &cancel).unwrap();
    runtime
        .reflect_set_field::<StringRoot>(&receiver, "label", &replacement, &cancel)
        .unwrap();
    runtime
        .reflect_set_field::<StringRoot>(&fresh, "label", &replacement, &cancel)
        .unwrap();
    drop(replacement);
    let independent = runtime
        .reflect_get_field::<StringRoot>(&fresh, "label", &cancel)
        .unwrap();
    let detached_text = "independent".repeat(32);
    let source = runtime
        .root_string_with_cancel(&detached_text, &cancel)
        .unwrap();
    runtime
        .reflect_set_field::<StringRoot>(&fresh, "label", &source, &cancel)
        .unwrap();
    drop(source);
    let detached = runtime
        .reflect_get_field::<StringRoot>(&fresh, "label", &cancel)
        .unwrap();
    drop(fresh);
    drop(
        runtime
            .root_string_with_cancel(&" ".repeat(512 * 1024), &cancel)
            .unwrap(),
    );
    assert_eq!(runtime.borrow(&detached).unwrap(), detached_text);
    assert_eq!(runtime.borrow(&independent).unwrap(), text);
    let before = runtime.vm.heap.live_bytes();
    let Value::StringRoot(rooted) = runtime
        .call_dynamic_rooted_with_cancel(&program.function("saved_label").unwrap(), &[], &cancel)
        .unwrap()
    else {
        panic!("expected rooted string")
    };
    assert_eq!(runtime.vm.heap.live_bytes(), before);
    assert_eq!(
        runtime.borrow(&rooted).unwrap().as_ptr(),
        runtime.borrow(&independent).unwrap().as_ptr()
    );
    let script = runtime.call_with_cancel(label, (), &cancel).unwrap();
    assert_eq!(runtime.borrow(&script).unwrap(), text);
}

#[test]
fn reflection_rejects_invalid_types_fields_and_actors_without_committing() {
    let cancel = CancellationToken::default();
    let program = load_program(&cancel);
    assert!(matches!(
        program.bind_struct_as::<()>("saved_label", "PublicCounter", &[]),
        Err(StructBindError::Function(BindError::Signature))
    ));
    assert!(matches!(
        program.bind_struct::<()>("saved_label"),
        Err(StructBindError::Function(BindError::Signature))
    ));
    let shared = program.into_shared();
    let saved = shared.bind_struct::<()>("saved").unwrap();
    let check = shared.bind::<(), i32>("check").unwrap();
    let mut runtime = shared.runtime(RuntimeLimits::default());
    let receiver = runtime.call_struct(&saved, ()).unwrap();
    for field in ["secret_number", "missing"] {
        assert!(matches!(
            runtime.get_struct_field_dynamic_rooted(&receiver, field, &cancel),
            Err(ReflectionAccessError::Missing)
        ));
        assert!(matches!(
            runtime.reflect_get_field::<i32>(&receiver, field, &cancel),
            Err(ReflectionAccessError::Missing)
        ));
        assert!(matches!(
            runtime.reflect_set_field::<i32>(&receiver, field, 0, &cancel),
            Err(ReflectionAccessError::Missing)
        ));
    }
    assert!(matches!(
        runtime.reflect_get_field::<u32>(&receiver, "count", &cancel),
        Err(ReflectionAccessError::Type)
    ));
    assert!(matches!(
        runtime.reflect_set_field::<u32>(&receiver, "count", 0, &cancel),
        Err(ReflectionAccessError::Type)
    ));
    assert!(matches!(
        runtime.reflect_set_field::<bool>(&receiver, "ready", false, &cancel),
        Err(ReflectionAccessError::ReadOnly)
    ));
    let stopped = CancellationToken::default();
    stopped.cancel();
    assert!(matches!(
        runtime.reflect_set_field::<i32>(&receiver, "count", 0, &stopped),
        Err(ReflectionAccessError::Fault(ExecutionError {
            fault: Fault::Cancelled,
            ..
        }))
    ));

    assert!(matches!(
        runtime.get_struct_field_dynamic_rooted(&receiver, "count", &stopped),
        Err(ReflectionAccessError::Fault(ExecutionError {
            fault: Fault::Cancelled,
            ..
        }))
    ));
    let mut stale = receiver.clone();
    stale.generation ^= 1;
    assert!(matches!(
        runtime.get_struct_field_dynamic_rooted(&stale, "missing", &cancel),
        Err(ReflectionAccessError::Fault(ExecutionError {
            fault: Fault::StaleImage,
            ..
        }))
    ));
    let mut sibling = shared.runtime(RuntimeLimits::default());
    assert!(matches!(
        sibling.reflect_get_field::<i32>(&receiver, "missing", &cancel),
        Err(ReflectionAccessError::Fault(ExecutionError {
            fault: Fault::Heap(GcError::InvalidSlot),
            ..
        }))
    ));
    let sibling_text = sibling
        .root_string_with_cancel("other actor", &cancel)
        .unwrap();
    assert!(matches!(
        runtime.reflect_set_field::<StringRoot>(&receiver, "label", &sibling_text, &cancel),
        Err(ReflectionAccessError::Fault(ExecutionError {
            fault: Fault::Heap(GcError::InvalidSlot),
            ..
        }))
    ));
    let mut foreign = load_program(&cancel).runtime(RuntimeLimits::default());
    assert!(matches!(
        foreign.reflect_type_of(&receiver),
        Err(ExecutionError {
            fault: Fault::InvalidAggregateLayout,
            ..
        })
    ));
    assert!(
        matches!(foreign.call_struct(&saved, ()), Err(error) if matches!(error.fault, Fault::InvalidHandle))
    );

    assert_eq!(runtime.call_with_cancel(check, (), &cancel).unwrap(), 104);
    assert!(
        runtime
            .reflect_get_field::<bool>(&receiver, "ready", &cancel)
            .unwrap()
    );
    let label = runtime
        .reflect_get_field::<StringRoot>(&receiver, "label", &cancel)
        .unwrap();
    assert_eq!(runtime.borrow(&label).unwrap(), "initial");
}

#[test]
fn retained_struct_uses_current_methods_but_keeps_its_allocation_generation() {
    let cancel = CancellationToken::default();
    let shared = load_program(&cancel).into_shared();
    let mut runtime = shared.runtime(RuntimeLimits::default());
    let mut sibling = shared.runtime(RuntimeLimits::default());
    let saved = shared.bind_struct::<()>("saved").unwrap();
    let receiver = runtime.call_struct(&saved, ()).unwrap();
    let check = shared.bind::<(), i32>("check").unwrap();
    let selected = shared
        .bind_method::<(i32,), i32>(
            "PublicCounter",
            &[],
            "selected",
            &[Ty::builtin(BuiltinType::I32)],
        )
        .unwrap();
    let old_count = shared
        .bind_struct_field::<i32>("PublicCounter", &[], "count")
        .unwrap();
    let fresh = shared.bind_struct::<()>("fresh").unwrap();
    let mut frozen = shared
        .fixed_runtime(RuntimeLimits::default())
        .with_conversion_limits(ConversionLimits {
            max_string_bytes: 1,
            ..Default::default()
        });
    assert!(matches!(
        shared.bind_struct_field::<i32>("PublicCounter", &[], "secret_number"),
        Err(StructFieldBindError::Missing)
    ));
    assert!(matches!(
        receiver.bind_field::<u32>("count"),
        Err(StructFieldBindError::Signature)
    ));
    let method = "pub fn selected<U>(self, value: U) -> U {";
    assert_eq!(SOURCE.matches(method).count(), 1);
    let mut replacement = SOURCE
        .replace(method, &format!("{method} self.secret_number += 1;"))
        .replace(
            "SAVED.count + SAVED.secret_number",
            "SAVED.count + SAVED.secret_number + 1",
        );
    replacement.push_str(
        "\npub fn named(label: String) -> PublicCounter { SAVED.label = label; SAVED }\n",
    );
    let update = Update(patch::edit_with(
        &shared.patch_base().0,
        URI,
        SOURCE,
        &replacement,
        &cancel,
        |file| include_foundation(SourceSnapshot::single_file(file), &cancel).unwrap(),
    ));
    shared.publish(update).unwrap();
    let named = shared.bind_struct::<(String,)>("named").unwrap();
    // A matching lineage is not enough: the frozen image predates this entry.
    let error = frozen.call_struct(&named, ("new".into(),)).unwrap_err();
    assert!(matches!(error.fault, Fault::InvalidHandle));
    assert_eq!(error.conversion_stage(), None);
    let renamed = runtime.call_struct(&named, ("new".into(),)).unwrap();
    let label = renamed.bind_field::<StringRoot>("label").unwrap();
    let text = runtime.get(&receiver, &label).unwrap();
    assert_eq!(runtime.borrow(&text).unwrap(), "new");
    assert_eq!(runtime.call_with_cancel(check, (), &cancel).unwrap(), 105);
    assert_eq!(
        runtime.call_method(&receiver, &selected, (42,)).unwrap(),
        42
    );
    assert_eq!(runtime.call(check, ()).unwrap(), 106);
    let current_saved = shared.bind_struct::<()>("saved").unwrap();
    let reacquired = runtime.call_struct(&current_saved, ()).unwrap();
    let new_count = shared
        .bind_struct_field::<i32>("PublicCounter", &[], "count")
        .unwrap();
    let new_object = runtime.call_struct(&fresh, ()).unwrap();
    assert!(old_count.is_mutable());
    assert!(!receiver.bind_field::<bool>("ready").unwrap().is_mutable());
    assert!(matches!(
        runtime.set_with_cancel(&new_object, &old_count, 0, &cancel),
        Err(ReflectionAccessError::Generation)
    ));
    assert!(matches!(
        runtime.get_with_cancel(&reacquired, &new_count, &cancel),
        Err(ReflectionAccessError::Generation)
    ));
    assert_eq!(
        runtime
            .get_with_cancel(&new_object, &new_count, &cancel)
            .unwrap(),
        9
    );
    runtime
        .set_with_cancel(&reacquired, &old_count, 12, &cancel)
        .unwrap();
    assert_eq!(
        runtime
            .get_with_cancel(&receiver, &old_count, &cancel)
            .unwrap(),
        12
    );
    assert_eq!(runtime.call_with_cancel(check, (), &cancel).unwrap(), 113);
    let rebound = reacquired.bind_field::<i32>("count").unwrap();
    assert_eq!(
        runtime
            .get_with_cancel(&receiver, &rebound, &cancel)
            .unwrap(),
        12
    );
    assert!(matches!(
        sibling.get_with_cancel(&reacquired, &old_count, &cancel),
        Err(ReflectionAccessError::Fault(ExecutionError {
            fault: Fault::Heap(GcError::InvalidSlot),
            ..
        }))
    ));
}

#[test]
fn reflected_methods_require_visible_exact_compiled_applications() {
    let cancel = CancellationToken::default();
    let program = load_program(&cancel);
    let saved = program.bind_struct::<()>("saved").unwrap();
    let i32_ty = Ty::builtin(BuiltinType::I32);
    let method = program
        .bind_method::<(i32,), i32>("PublicCounter", &[], "selected", slice::from_ref(&i32_ty))
        .unwrap();
    let mut actor = program.runtime(RuntimeLimits::default());
    let object = actor.call_struct(&saved, ()).unwrap();
    assert_eq!(
        actor
            .call_method_with_cancel(&object, &method, (42,), &cancel)
            .unwrap(),
        42
    );

    assert!(matches!(
        program.bind_method::<(u64,), u64>(
            "PublicCounter",
            &[],
            "selected",
            &[Ty::builtin(BuiltinType::U64)]
        ),
        Err(InherentBindError::Function(BindError::Missing))
    ));
    assert!(matches!(
        program.bind_method::<(), i32>("PublicCounter", &[], "hidden", &[]),
        Err(InherentBindError::Function(BindError::Missing))
    ));
    assert!(matches!(
        program.bind_method::<(u64,), u64>(
            "PublicCounter",
            &[],
            "selected",
            slice::from_ref(&i32_ty)
        ),
        Err(InherentBindError::Function(BindError::Signature))
    ));
    assert!(matches!(
        program.bind_associated_function::<(i32,), i32>(
            "PublicCounter",
            &[],
            "selected",
            slice::from_ref(&i32_ty)
        ),
        Err(InherentBindError::ReceiverKind)
    ));
    let mut sibling = program.runtime(Default::default());
    assert!(matches!(
        sibling.call_method_with_cancel(&object, &method, (42,), &cancel),
        Err(ExecutionError {
            fault: Fault::Heap(GcError::InvalidSlot),
            ..
        })
    ));
}

#[test]
fn boxed_interface_methods_require_the_exact_view_and_receiving_actor() {
    let cancel = CancellationToken::default();
    let source = SourceFile::new(
        "compact-kernel-interface-reflection.kgr",
        include_str!("../../../../tests/fixtures/compact-kernel-interface-reflection.kgr"),
    );
    let draft = compile_fixture(source, None, &[], &cancel);
    let program = Engine::default()
        .link(stripped(draft, &cancel), &cancel)
        .unwrap();
    let integer = program.bind_interface_func::<()>("integer").unwrap();
    let boolean = program.bind_interface_func::<()>("boolean").unwrap();
    let child = program.bind_interface_func::<()>("child").unwrap();
    let mut actor = program.runtime(RuntimeLimits::default());
    let integer = actor.call_interface_func(&integer, (), &cancel).unwrap();
    let boolean = actor.call_interface_func(&boolean, (), &cancel).unwrap();
    let child = actor.call_interface_func(&child, (), &cancel).unwrap();
    let read = program
        .bind_interface_method::<(), i32>(&integer, "read")
        .unwrap();
    let read_boolean = program
        .bind_interface_method::<(), i32>(&boolean, "read")
        .unwrap();
    let read_parent = program
        .bind_interface_method::<(), i32>(&child, "read")
        .unwrap();
    assert_eq!(
        actor
            .call_interface_method(&integer, &read, (), &cancel)
            .unwrap(),
        42
    );
    assert_eq!(
        actor
            .call_interface_method(&boolean, &read_boolean, (), &cancel)
            .unwrap(),
        7
    );
    assert_eq!(
        actor
            .call_interface_method(&child, &read_parent, (), &cancel)
            .unwrap(),
        42
    );
    assert!(matches!(
        program.bind_interface_method::<(), u32>(&integer, "read"),
        Err(BindError::Signature)
    ));
    assert!(matches!(
        actor.call_interface_method(&boolean, &read, (), &cancel),
        Err(ExecutionError {
            fault: Fault::InvalidInterface,
            ..
        })
    ));
    let mut sibling = program.runtime(Default::default());
    assert!(matches!(
        sibling.call_interface_method(&integer, &read, (), &cancel),
        Err(ExecutionError {
            fault: Fault::Heap(GcError::InvalidSlot),
            ..
        })
    ));
}
