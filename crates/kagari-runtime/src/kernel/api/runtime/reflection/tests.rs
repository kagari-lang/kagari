mod indexed;

use kagari_base::cancellation::CancellationToken;
use kagari_source::source::SourceFile;

use crate::kernel::{
    api::{
        compact_fixture::compile_fixture,
        engine::Engine,
        program::{BindError, Program, StructBindError},
        tests::stripped,
        value::StringRoot,
    },
    heap::GcError,
    vm::{ExecutionError, Fault, Limits, aggregate::ReflectionAccessError},
};

const URI: &str = "compact-kernel-value-reflection.kgr";
const SOURCE: &str =
    include_str!("../../../../../tests/fixtures/compact-kernel-value-reflection.kgr");

fn load_program(cancel: &CancellationToken) -> Program {
    let draft = compile_fixture(SourceFile::new(URI, SOURCE), None, &[], cancel);
    let product = stripped(draft, cancel);
    Engine::default().link(product, cancel).unwrap()
}

#[test]
fn reflected_public_fields_alias_script_storage_and_root_managed_values() {
    let cancel = CancellationToken::default();
    let program = load_program(&cancel);
    let saved = program
        .bind_struct::<()>("saved", "PublicCounter", &[])
        .unwrap();
    let fresh = program
        .bind_struct::<()>("fresh", "PublicCounter", &[])
        .unwrap();
    let check = program.bind::<(), i32>("check").unwrap();
    let label = program.bind::<(), StringRoot>("saved_label").unwrap();
    let mut runtime = program.runtime(Limits::default());
    let receiver = runtime.call_struct(&saved, (), &cancel).unwrap();
    let alias = runtime.call_struct(&saved, (), &cancel).unwrap();
    let ty = program.public_type("PublicCounter", &[]).unwrap().ty;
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
    assert_eq!(runtime.call(check, (), &cancel).unwrap(), 92);

    let fresh = runtime.call_struct(&fresh, (), &cancel).unwrap();
    let text = "a".repeat(200) + "🦀";
    let replacement = runtime.root_string(&text, &cancel).unwrap();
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
    let source = runtime.root_string(&detached_text, &cancel).unwrap();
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
            .root_string(&" ".repeat(512 * 1024), &cancel)
            .unwrap(),
    );
    assert_eq!(runtime.string(&detached).unwrap(), detached_text);
    assert_eq!(runtime.string(&independent).unwrap(), text);
    let script = runtime.call(label, (), &cancel).unwrap();
    assert_eq!(runtime.string(&script).unwrap(), text);
}

#[test]
fn reflection_rejects_invalid_types_fields_and_actors_without_committing() {
    let cancel = CancellationToken::default();
    let program = load_program(&cancel);
    assert!(matches!(
        program.bind_struct::<()>("saved_label", "PublicCounter", &[]),
        Err(StructBindError::Function(BindError::Signature))
    ));
    let shared = program.into_shared();
    let saved = shared
        .bind_struct::<()>("saved", "PublicCounter", &[])
        .unwrap();
    let check = shared.bind::<(), i32>("check").unwrap();
    let mut runtime = shared.runtime(Limits::default());
    let receiver = runtime.call_struct(&saved, (), &cancel).unwrap();
    for field in ["secret_number", "missing"] {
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

    let mut sibling = shared.runtime(Limits::default());
    assert!(matches!(
        sibling.reflect_get_field::<i32>(&receiver, "missing", &cancel),
        Err(ReflectionAccessError::Fault(ExecutionError {
            fault: Fault::Heap(GcError::InvalidSlot),
            ..
        }))
    ));
    let sibling_text = sibling.root_string("other actor", &cancel).unwrap();
    assert!(matches!(
        runtime.reflect_set_field::<StringRoot>(&receiver, "label", &sibling_text, &cancel),
        Err(ReflectionAccessError::Fault(ExecutionError {
            fault: Fault::Heap(GcError::InvalidSlot),
            ..
        }))
    ));
    let mut foreign = load_program(&cancel).runtime(Limits::default());
    assert!(matches!(
        foreign.reflect_type_of(&receiver),
        Err(ExecutionError {
            fault: Fault::InvalidAggregateLayout,
            ..
        })
    ));
    assert!(
        matches!(foreign.call_struct(&saved, (), &cancel), Err(error) if matches!(error.fault, Fault::InvalidEntry))
    );

    assert_eq!(runtime.call(check, (), &cancel).unwrap(), 104);
    assert!(
        runtime
            .reflect_get_field::<bool>(&receiver, "ready", &cancel)
            .unwrap()
    );
    let label = runtime
        .reflect_get_field::<StringRoot>(&receiver, "label", &cancel)
        .unwrap();
    assert_eq!(runtime.string(&label).unwrap(), "initial");

    let replacement = SOURCE.replace(
        "SAVED.count + SAVED.secret_number",
        "SAVED.count + SAVED.secret_number + 1",
    );
    let draft = compile_fixture(SourceFile::new(URI, &replacement), None, &[], &cancel);
    let update = shared.prepare_update(draft, &cancel).unwrap();
    shared.publish(update).unwrap();
    assert_eq!(runtime.call(check, (), &cancel).unwrap(), 105);
    runtime
        .reflect_set_field::<i32>(&receiver, "count", 12, &cancel)
        .unwrap();
    assert_eq!(runtime.call(check, (), &cancel).unwrap(), 112);
}
