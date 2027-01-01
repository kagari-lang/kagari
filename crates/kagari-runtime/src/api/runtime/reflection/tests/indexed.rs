use kagari_base::cancellation::CancellationToken;
use kagari_source::source::SourceFile;
use kagari_types::{scalar::BuiltinType, ty::Ty};

use crate::{
    api::{compact_fixture::compile_fixture, program::Program, tests::stripped, value::StringRoot},
    heap::GcError,
    native::bundled::CompactProviders,
    vm::{ExecutionError, Fault, RuntimeLimits, aggregate::ReflectionAccessError},
};

const URI: &str = "compact-kernel-index-reflection.kgr";
const SOURCE: &str =
    include_str!("../../../../../tests/fixtures/compact-kernel-index-reflection.kgr");

fn load_program(cancel: &CancellationToken) -> Program {
    let draft = compile_fixture(SourceFile::new(URI, SOURCE), None, &[], cancel);
    CompactProviders::core(cancel)
        .unwrap()
        .into_engine()
        .link(stripped(draft, cancel), cancel)
        .unwrap()
}

#[test]
fn reflected_array_banks_match_script_storage_and_managed_reads_remain_rooted() {
    let cancel = CancellationToken::default();
    let program = load_program(&cancel);
    let saved = program
        .bind_struct::<()>("saved", "Collections", &[])
        .unwrap();
    let fresh = program
        .bind_struct::<()>("fresh", "Collections", &[])
        .unwrap();
    let number = program.bind::<(), i32>("number").unwrap();
    let label = program.bind::<(), StringRoot>("label").unwrap();
    let mut actor = program.runtime(RuntimeLimits::default());
    let parent = actor.call_struct(&saved, (), &cancel).unwrap();
    let array = actor
        .reflect_indexed_field(&parent, "numbers", &cancel)
        .unwrap();
    assert_eq!(
        actor.reflect_type_of(&array).unwrap(),
        &Ty::array(Box::new(Ty::builtin(BuiltinType::I32)))
    );
    assert_eq!(
        actor.reflect_get_index::<i32>(&array, 1, &cancel).unwrap(),
        20
    );
    let updated = actor
        .reflect_set_index::<i32>(&array, 1, -41, &cancel)
        .unwrap();
    assert_eq!(actor.call_with_cancel(number, (), &cancel).unwrap(), -41);
    actor
        .reflect_set_index::<i32>(&updated, 1, 18, &cancel)
        .unwrap();
    assert_eq!(
        actor.reflect_get_index::<i32>(&array, 1, &cancel).unwrap(),
        18
    );

    let text = "outside".repeat(120) + "🦀";
    let source = actor.root_string_with_cancel(&text, &cancel).unwrap();
    let labels = actor
        .reflect_indexed_field(&parent, "labels", &cancel)
        .unwrap();
    actor
        .reflect_set_index::<StringRoot>(&labels, 0, &source, &cancel)
        .unwrap();
    let script_label = actor.call_with_cancel(label, (), &cancel).unwrap();
    assert_eq!(actor.borrow(&script_label).unwrap(), text);
    assert_eq!(
        actor.reflect_type_of(&script_label).unwrap(),
        &Ty::builtin(BuiltinType::String)
    );

    // This fresh array has no static owner. Its lease must survive dropping the
    // parent, then the read element's own lease must survive dropping the array.
    let fresh_parent = actor.call_struct(&fresh, (), &cancel).unwrap();
    let fresh_labels = actor
        .reflect_indexed_field(&fresh_parent, "labels", &cancel)
        .unwrap();
    drop(fresh_parent);
    let detached = actor
        .root_string_with_cancel("only in the fresh array", &cancel)
        .unwrap();
    actor
        .reflect_set_index::<StringRoot>(&fresh_labels, 0, &detached, &cancel)
        .unwrap();
    drop(detached);
    drop(
        actor
            .root_string_with_cancel(&" ".repeat(512 * 1024), &cancel)
            .unwrap(),
    );
    let rooted = actor
        .reflect_get_index::<StringRoot>(&fresh_labels, 0, &cancel)
        .unwrap();
    drop(fresh_labels);
    drop(
        actor
            .root_string_with_cancel(&" ".repeat(512 * 1024), &cancel)
            .unwrap(),
    );
    assert_eq!(actor.borrow(&rooted).unwrap(), "only in the fresh array");
}

#[test]
fn reflected_index_rejects_wrong_types_bounds_cancellation_and_foreign_roots() {
    let cancel = CancellationToken::default();
    let program = load_program(&cancel);
    let saved = program
        .bind_struct::<()>("saved", "Collections", &[])
        .unwrap();
    let mut actor = program.runtime(RuntimeLimits::default());
    let parent = actor.call_struct(&saved, (), &cancel).unwrap();
    let array = actor
        .reflect_indexed_field(&parent, "numbers", &cancel)
        .unwrap();
    let labels = actor
        .reflect_indexed_field(&parent, "labels", &cancel)
        .unwrap();
    let pair = actor
        .reflect_indexed_field(&parent, "pair", &cancel)
        .unwrap();
    assert!(matches!(
        actor.reflect_indexed_field(&parent, "hidden", &cancel),
        Err(ReflectionAccessError::Missing)
    ));
    assert!(matches!(
        actor.reflect_get_index::<StringRoot>(&array, 0, &cancel),
        Err(ReflectionAccessError::Type)
    ));
    assert!(matches!(
        actor.reflect_set_index::<u32>(&array, 0, 10, &cancel),
        Err(ReflectionAccessError::Type)
    ));
    assert!(matches!(
        actor.reflect_set_index::<i32>(&labels, 0, 10, &cancel),
        Err(ReflectionAccessError::Type)
    ));
    for invalid in [2, 1 << 32, u64::MAX] {
        assert!(matches!(
            actor.reflect_get_index::<i32>(&array, invalid, &cancel),
            Err(ReflectionAccessError::Fault(ExecutionError {
                fault: Fault::ArrayIndexOutOfBounds,
                ..
            }))
        ));
        assert!(matches!(
            actor.reflect_set_index::<i32>(&array, invalid, 0, &cancel),
            Err(ReflectionAccessError::Fault(ExecutionError {
                fault: Fault::ArrayIndexOutOfBounds,
                ..
            }))
        ));
    }
    let stopped = CancellationToken::default();
    stopped.cancel();
    assert!(matches!(
        actor.reflect_set_index::<i32>(&array, 0, 0, &stopped),
        Err(ReflectionAccessError::Fault(ExecutionError {
            fault: Fault::Cancelled,
            ..
        }))
    ));
    assert!(matches!(
        actor.reflect_set_index::<i32>(&pair, 2, -1, &cancel),
        Err(ReflectionAccessError::Type)
    ));
    assert!(matches!(
        actor.reflect_set_index::<bool>(&pair, 4, false, &cancel),
        Err(ReflectionAccessError::Fault(ExecutionError {
            fault: Fault::ArrayIndexOutOfBounds,
            ..
        }))
    ));
    assert!(matches!(
        actor.reflect_set_index::<i32>(&pair, 1, -1, &stopped),
        Err(ReflectionAccessError::Fault(ExecutionError {
            fault: Fault::Cancelled,
            ..
        }))
    ));
    assert_eq!(
        actor.reflect_get_index::<i32>(&pair, 1, &cancel).unwrap(),
        9
    );
    let right = actor
        .reflect_get_index::<StringRoot>(&pair, 2, &cancel)
        .unwrap();
    assert_eq!(actor.borrow(&right).unwrap(), "right");
    assert!(actor.reflect_get_index::<bool>(&pair, 3, &cancel).unwrap());

    let mut sibling = program.runtime(RuntimeLimits::default());
    let foreign = sibling.root_string_with_cancel("foreign", &cancel).unwrap();
    assert!(matches!(
        actor.reflect_type_of(&foreign),
        Err(ExecutionError {
            fault: Fault::Heap(GcError::InvalidSlot),
            ..
        })
    ));
    assert!(matches!(
        sibling.reflect_type_of(&array),
        Err(ExecutionError {
            fault: Fault::Heap(GcError::InvalidSlot),
            ..
        })
    ));
    assert!(matches!(
        sibling.reflect_get_index::<i32>(&array, 0, &cancel),
        Err(ReflectionAccessError::Fault(ExecutionError {
            fault: Fault::Heap(GcError::InvalidSlot),
            ..
        }))
    ));
    assert!(matches!(
        sibling.reflect_set_index::<i32>(&pair, 1, -1, &cancel),
        Err(ReflectionAccessError::Fault(ExecutionError {
            fault: Fault::Heap(GcError::InvalidSlot),
            ..
        }))
    ));
    assert!(matches!(
        actor.reflect_set_index::<StringRoot>(&labels, 0, &foreign, &cancel),
        Err(ReflectionAccessError::Fault(ExecutionError {
            fault: Fault::Heap(GcError::InvalidSlot),
            ..
        }))
    ));
    assert_eq!(
        actor.reflect_get_index::<i32>(&array, 0, &cancel).unwrap(),
        10
    );
    let unchanged = actor
        .reflect_get_index::<StringRoot>(&labels, 0, &cancel)
        .unwrap();
    assert_eq!(actor.borrow(&unchanged).unwrap(), "initial");
    assert!(matches!(
        actor.reflect_set_index::<StringRoot>(&pair, 2, &foreign, &cancel),
        Err(ReflectionAccessError::Fault(ExecutionError {
            fault: Fault::Heap(GcError::InvalidSlot),
            ..
        }))
    ));
    let unchanged = actor
        .reflect_get_index::<StringRoot>(&pair, 2, &cancel)
        .unwrap();
    assert_eq!(actor.borrow(&unchanged).unwrap(), "right");
}

#[test]
fn reflected_tuple_replacement_keeps_original_aliases_and_roots_both_banks() {
    let cancel = CancellationToken::default();
    let program = load_program(&cancel);
    let fresh = program
        .bind_struct::<(StringRoot,)>("fresh_with", "Collections", &[])
        .unwrap();
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 16 * 1024,
        ..RuntimeLimits::default()
    });
    let left = actor
        .root_string_with_cancel("managed left", &cancel)
        .unwrap();
    let parent = actor.call_struct(&fresh, (&left,), &cancel).unwrap();
    let original = actor
        .reflect_indexed_field(&parent, "pair", &cancel)
        .unwrap();
    let alias = actor
        .reflect_indexed_field(&parent, "pair", &cancel)
        .unwrap();
    drop((parent, left));

    let scalar_copy = actor
        .reflect_set_index::<bool>(&original, 3, false, &cancel)
        .unwrap();
    let right = actor
        .root_string_with_cancel("new managed right 🦀", &cancel)
        .unwrap();
    actor.vm.heap.collect_after_next_allocation();
    let both = actor
        .reflect_set_index::<StringRoot>(&scalar_copy, 2, &right, &cancel)
        .unwrap();
    assert!(
        !actor.vm.heap.collection_due(),
        "the allocation safepoint must run GC"
    );
    assert_eq!(
        actor.reflect_type_of(&both).unwrap(),
        actor.reflect_type_of(&original).unwrap()
    );
    assert!(actor.reflect_get_index::<bool>(&alias, 3, &cancel).unwrap());
    assert!(!actor.reflect_get_index::<bool>(&both, 3, &cancel).unwrap());
    let old_right = actor
        .reflect_get_index::<StringRoot>(&alias, 2, &cancel)
        .unwrap();
    assert_eq!(actor.borrow(&old_right).unwrap(), "right");
    drop((original, alias, scalar_copy, right));

    // SAFETY: there is no executing frame; the new tuple's external lease is
    // the only remaining heap root for its two allocated String members.
    unsafe { actor.vm.heap.collect(&[]) }.unwrap();
    let kept = actor
        .reflect_get_index::<StringRoot>(&both, 0, &cancel)
        .unwrap();
    let inserted = actor
        .reflect_get_index::<StringRoot>(&both, 2, &cancel)
        .unwrap();
    assert_eq!(actor.borrow(&kept).unwrap(), "managed left");
    assert_eq!(actor.borrow(&inserted).unwrap(), "new managed right 🦀");
    assert_eq!(
        actor.reflect_get_index::<i32>(&both, 1, &cancel).unwrap(),
        9
    );
}
