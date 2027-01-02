use std::sync::Arc;

use super::{
    ConversionLayout, ConversionMember, ConversionValue, FieldTag, at_member,
    types::{CallContext, Conversion, Decode, Encode},
};
use crate::{
    api::compact_fixture::{compile_fixture_with_foundation, foundation, stripped_product},
    code::{
        Published,
        entry::CollectionCodec,
        tests::{empty_product, miri_fixture, verify},
    },
    compact::{ConversionStage, NativeFault},
    error::RuntimeErrorKind,
    heap::{GcError, storage::StringBuilder},
    vm::{
        Argument, Fault, RuntimeLimits, TypedRoot, Value, Vm,
        tests::{function, link_core_fixture},
    },
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::verify::VerifiedCompactProgram;
use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;
use kagari_source::source::SourceFile;
use kagari_types::{
    language::binding,
    scalar::BuiltinType,
    ty::{NominalTy, Ty, TyKind},
};

fn fixture(cancel: &CancellationToken) -> (Vm, ConversionLayout) {
    let image = Published::link(verify(empty_product("record")), cancel).unwrap();
    let declaration = DefinitionId::root(ModuleIdentity::single_file("record"))
        .unwrap()
        .child(DefinitionKind::Struct, "Mixed", 0)
        .unwrap();
    let ty = Ty::structure(NominalTy {
        declaration,
        arguments: vec![],
        associated_types: Default::default(),
    });
    let layout = ConversionLayout::new(
        ty,
        FieldTag::Struct,
        [BuiltinType::Char, BuiltinType::String, BuiltinType::U64]
            .map(Ty::builtin)
            .into_iter(),
        &image.revision.code.descriptors.storage_layouts,
        cancel,
    )
    .unwrap();
    (
        Vm::dedicated(image.revision, RuntimeLimits::default()),
        layout,
    )
}

fn string(vm: &mut Vm, text: &str) -> TypedRoot {
    let mut builder = StringBuilder::new(u32::try_from(text.len()).unwrap()).unwrap();
    builder.push(text);
    let slot = vm.heap.finish_string(builder).unwrap();
    TypedRoot {
        ty: Ty::builtin(BuiltinType::String),
        // SAFETY: the allocation is fresh and no collection has intervened.
        root: unsafe { vm.heap.root(slot) }.unwrap(),
    }
}

#[test]
fn terminal_collection_reentry_preserves_the_conversion_path_and_original_failure() {
    let cancel = CancellationToken::default();
    let file = SourceFile::new(
        "terminal-collection.kgr",
        include_str!("../../../tests/fixtures/providers/terminal-collection.kgr"),
    );
    let draft = compile_fixture_with_foundation(file, None, |m| foundation(m, &[]), &cancel);
    let product = VerifiedCompactProgram::new(draft, &cancel).unwrap();
    let [from, to] = ["from_entries", "to_entries"].map(|name| function(&product, name).1);
    let linked = link_core_fixture(product, &cancel);
    let entries = Ty::array(Box::new(Ty::builtin(BuiltinType::I32)));
    let adapter = CollectionCodec {
        collection: Ty::array(Box::new(entries.clone())),
        entries,
        from_entries: linked.bind_named(&from).unwrap(),
        to_entries: linked.bind_named(&to).unwrap(),
    };
    let mut vm = Vm::dedicated(linked.revision, RuntimeLimits::default());
    vm.limits.max_stack_bytes = 4096;
    for stage in [ConversionStage::Input { index: 1 }, ConversionStage::Output] {
        vm.with_execution([0, 0], &cancel, |execution| {
            let mut original = None;
            let result = execution.with_reentry_result(|execution| {
                let mut scope = Conversion::new(execution, Default::default());
                let result = match stage {
                    ConversionStage::Input { .. } => {
                        adapter.construct(vec![1_i32], &mut scope, 0).map(drop)
                    }
                    ConversionStage::Output => {
                        let value = vec![vec![1_i32]].encode(&mut scope, 0)?;
                        adapter.export::<Vec<i32>>(value, &mut scope, 0).map(drop)
                    }
                };
                original = scope.execution.scratch.reentry_failure.clone();
                result.map_err(|fault| {
                    let member = ConversionMember::Field("items".into());
                    stage.failure(at_member(fault, member)).into()
                })
            });
            let Err(NativeFault::Execution(error)) = result else {
                panic!("expected a terminal adapter error");
            };
            let original = original.unwrap();
            assert_eq!(error.kind(), RuntimeErrorKind::StackOverflow);
            assert_eq!(error.conversion_stage(), Some(stage));
            assert!(error.location().is_some());
            assert!(error.to_string().contains("field items"));
            let Fault::Conversion { cause, .. } = &error.fault else {
                panic!("missing stage");
            };
            let Fault::ConversionMember { cause, .. } = cause.as_ref() else {
                panic!("missing member");
            };
            assert!(matches!(cause.as_ref(), Fault::NativeCallback(inner) if Arc::ptr_eq(inner, &original)));
            assert!(matches!(execution.check_reentry_failure(), Err(NativeFault::Execution(sticky))
                if Arc::ptr_eq(&sticky, &error)));
        });
    }
}

#[test]
fn successful_or_substituted_conversion_cannot_override_an_inner_terminal_error() {
    let cancel = CancellationToken::default();
    let (mut vm, _) = fixture(&cancel);
    for (fault, substitute) in [
        (Fault::StackOverflow, false),
        (Fault::StackOverflow, true),
        (Fault::AllocationFailure, false),
        (Fault::Heap(GcError::AllocationFailure), true),
    ] {
        vm.with_execution([0, 0], &cancel, |execution| {
            let mut first = None;
            let result = execution.with_reentry_result(|execution| {
                let Err(NativeFault::Execution(error)) =
                    execution.with_reentry_result::<()>(|_| Err(fault.into()))
                else {
                    panic!("missing inner failure");
                };
                first = Some(Arc::clone(&error));
                if substitute {
                    let copy = Fault::NativeCallback(Arc::new((*error).clone()));
                    return Err(ConversionStage::Output.failure(copy).into());
                }
                Ok(())
            });
            let first = first.unwrap();
            assert!(
                matches!(result, Err(NativeFault::Execution(error)) if Arc::ptr_eq(&first, &error))
            );
            assert!(
                matches!(execution.check_reentry_failure(), Err(NativeFault::Execution(sticky))
                if Arc::ptr_eq(&first, &sticky))
            );
        });
    }
}

#[test]
fn captured_children_keep_scalar_domains_and_survive_a_changed_only_parent_edge() {
    let cancel = CancellationToken::default();
    let (mut vm, layout) = fixture(&cancel);
    let old = string(&mut vm, "old 😀");
    let old_slot = vm.heap.root_slot(old.root()).unwrap();
    let parent = vm
        .conversion_construct(
            &layout,
            &[
                ConversionValue::from_scalar('é'),
                ConversionValue::from_root(old),
                ConversionValue::from_scalar(u64::MAX),
            ],
            &cancel,
        )
        .unwrap();
    let children = vm.conversion_snapshot(&layout, &parent, &cancel).unwrap();
    assert_eq!(children[0].scalar::<char>(), Some('é'));
    assert_eq!(children[0].scalar::<u32>(), None);
    assert_eq!(children[2].scalar::<u64>(), Some(u64::MAX));

    let replacement = string(&mut vm, "new");
    let new_slot = vm.heap.root_slot(replacement.root()).unwrap();
    let parent_slot = vm.heap.root_slot(parent.root()).unwrap();
    // SAFETY: both objects are rooted here, and field 0 of the reference tail
    // is the verified layout's only String field.
    unsafe { vm.heap.set_ref(parent_slot, 0, new_slot) }.unwrap();
    drop(replacement);
    // SAFETY: there are no active execution frames.
    unsafe { vm.heap.collect(&[]) }.unwrap();

    let ConversionValue::Ref(captured, _) = &children[1] else {
        panic!("expected an independent String root");
    };
    let captured_slot = vm.heap.root_slot(captured.root()).unwrap();
    assert_eq!(captured_slot, old_slot);
    // SAFETY: the captured child root remains live across the collection.
    assert_eq!(unsafe { vm.heap.string(captured_slot) }.unwrap(), "old 😀");

    drop(children);
    // SAFETY: weak observation uses the previous live address only through
    // the collection's marking view. It never reads an unmarked object.
    unsafe {
        vm.heap.collect_with_weak(&[], |marked| {
            assert!(!marked.is_marked(old_slot));
            assert!(marked.is_marked(new_slot));
        })
    }
    .unwrap();
}

#[test]
fn array_decoding_roots_later_edges_before_visiting_the_first_element() {
    let cancel = CancellationToken::default();
    let (mut vm, _) = fixture(&cancel);
    let result = vm
        .convert(&cancel, |scope| {
            let item = Ty::builtin(BuiltinType::String);
            let input = vec!["first".to_owned(), "second".to_owned()].encode(scope, 0)?;
            let slot = scope.execution.heap.root_slot(input.root()?.root())?;
            // SAFETY: the input still owns this exact String array.
            let alias = unsafe { scope.execution.heap.root(slot) }?;
            let mut replace = true;
            scope.unpack(item, input, 0, |value, scope, depth| {
                if replace {
                    replace = false;
                    let execution = &mut scope.execution;
                    let array = execution.heap.root_slot(&alias)?;
                    // SAFETY: this writable alias owns the array and its
                    // first String. All ordinary roots are visible to GC.
                    unsafe {
                        let first = execution.heap.array_ref(array, 0)?;
                        execution.heap.array_set_ref(array, 1, first)?;
                        execution.heap.collect(&execution.scratch.refs)?;
                    }
                }
                String::decode(value, scope, depth)
            })
        })
        .unwrap();
    assert_eq!(result, ["first", "second"]);
}

#[test]
fn cancellation_during_array_encoding_releases_staged_element_roots() {
    let cancel = CancellationToken::default();
    let (mut vm, _) = fixture(&cancel);
    let mut visited = 0;
    let mut last = None;
    let result = vm.convert(&cancel, |scope| {
        let item = Ty::builtin(BuiltinType::String);
        scope.pack(
            item,
            ["one", "two", "three"].into_iter(),
            0,
            |s, scope, depth| {
                visited += 1;
                let child = s.to_owned().encode(scope, depth)?;
                last = Some(scope.execution.heap.root_slot(child.root()?.root())?);
                if visited == 2 {
                    cancel.cancel();
                }
                Ok(child)
            },
        )
    });
    if EXECUTION_CANCELLATION {
        assert!(matches!(result, Err(Fault::Cancelled)));
        assert_eq!(visited, 2);
    } else {
        drop(result.unwrap());
        assert_eq!(visited, 3);
    }
    // SAFETY: no frames are active. The last allocated String is only
    // observed through the collector's marking view.
    unsafe {
        vm.heap.collect_with_weak(&[], |marked| {
            assert!(!marked.is_marked(last.unwrap()));
        })
    }
    .unwrap();
}

#[test]
fn aggregate_ingress_rejects_equal_bits_of_the_wrong_type_and_foreign_roots() {
    let cancel = CancellationToken::default();
    let (mut first, layout) = fixture(&cancel);
    let (mut sibling, _) = fixture(&cancel);
    let source = string(&mut first, "owned by first");
    let values = [
        ConversionValue::from_scalar(u32::from('x')),
        ConversionValue::from_root(source),
        ConversionValue::from_scalar(7_u64),
    ];
    assert!(matches!(
        first.conversion_construct(&layout, &values, &cancel),
        Err(Fault::InvalidAggregateLayout)
    ));
    let [_, text, last] = values;
    let values = [ConversionValue::from_scalar('x'), text, last];
    assert!(matches!(
        sibling.conversion_construct(&layout, &values, &cancel),
        Err(Fault::Heap(GcError::InvalidSlot))
    ));
    assert!(
        first
            .conversion_construct(&layout, &values, &cancel)
            .is_ok()
    );
}

fn record_fixture(cancel: &CancellationToken) -> VerifiedCompactProgram {
    let file = SourceFile::new(
        "compact-kernel-record-graph.kgr",
        include_str!("../../../tests/fixtures/compact-kernel-record-graph.kgr"),
    );
    let draft = miri_fixture(
        "record.kbc",
        option_env!("KAGARI_MIRI_RECORD"),
        || compile_fixture_with_foundation(file, None, |module| foundation(module, &[]), cancel),
        cancel,
    );
    stripped_product(draft, cancel)
}

#[test]
fn recursive_record_rejects_back_edges_without_rejecting_shared_children() {
    let cancel = CancellationToken::default();
    let product = record_fixture(&cancel);
    let (make, _) = function(&product, "graph");
    let graph = product.function(make).unwrap();
    let ty = graph.signature.result.clone();
    let identity = graph.identity.clone();
    let linked = link_core_fixture(product, &cancel);
    let make = linked.function_ref(&identity).unwrap();
    let mut vm = Vm::dedicated(linked.revision, RuntimeLimits::default());
    let option = binding::option(ty.clone());
    let packed = &vm.view.revision.code.descriptors.storage_layouts;
    let node = ConversionLayout::new(
        ty.clone(),
        FieldTag::Struct,
        [option.clone(), option.clone()].into_iter(),
        packed,
        &cancel,
    )
    .unwrap();
    let some = ConversionLayout::new(
        option.clone(),
        FieldTag::Enum(0),
        [ty].into_iter(),
        packed,
        &cancel,
    )
    .unwrap();
    let none =
        ConversionLayout::new(option, FieldTag::Enum(1), [].into_iter(), packed, &cancel).unwrap();
    for back_edge in [false, true] {
        let Value::Ref(root) = vm
            .run(make, &[Argument::Scalar(u64::from(back_edge))], &cancel)
            .unwrap()
        else {
            panic!("expected rooted Node")
        };
        vm.with_execution([0, 0], &cancel, |execution| {
            let mut scope = Conversion::new(execution, Default::default());
            for edge in scope.snapshot(&node, ConversionValue::from_root(root))? {
                // The two siblings share one child. A direct Some and that child
                // also occupy the same slot, yet neither pair is a back edge.
                let child = scope.snapshot(&some, edge)?.remove(0);
                let link = scope.snapshot(&node, child)?.remove(0);
                if back_edge {
                    // Logical record depth and node limits apply to the enum
                    // before checking for a cycle on its struct payload.
                    let child = scope.snapshot(&some, link)?.remove(0);
                    assert!(matches!(
                        scope.snapshot(&node, child),
                        Err(Fault::ConversionCycle)
                    ));
                } else {
                    assert!(scope.snapshot(&none, link)?.is_empty());
                }
            }
            Ok::<_, Fault>(())
        })
        .unwrap();
    }
}

#[test]
fn product_snapshot_precedes_the_first_visitor() {
    let cancel = CancellationToken::default();
    let product = record_fixture(&cancel);
    let (make, _) = function(&product, "points");
    let entry = product.function(make).unwrap();
    let TyKind::Array(item) = entry.signature.result.kind() else {
        panic!("expected an array")
    };
    let item = item.as_ref().clone();
    let identity = entry.identity.clone();
    let linked = link_core_fixture(product, &cancel);
    let make = linked.function_ref(&identity).unwrap();
    let mut vm = Vm::dedicated(linked.revision, RuntimeLimits::default());
    let Value::Ref(root) = vm.run(make, &[], &cancel).unwrap() else {
        panic!("expected a root")
    };
    let alias = root.clone();
    let mut first = true;
    let result = vm
        .convert(&cancel, |scope| {
            let layout = ConversionLayout::new(
                item.clone(),
                FieldTag::Struct,
                [BuiltinType::I32; 3].map(Ty::builtin).into_iter(),
                &scope.descriptors.storage_layouts,
                &cancel,
            )?;
            scope.unpack(
                item.clone(),
                ConversionValue::from_root(root),
                0,
                |child, scope, depth| {
                    if first {
                        first = false;
                        let heap = &mut scope.execution.heap;
                        let array = heap.root_slot(alias.root())?;
                        let layouts = &scope.descriptors.storage_layouts;
                        let plan = layouts.product(layouts.array(&item)).unwrap();
                        // SAFETY: the alias retains this exact two-element Point array.
                        // Its three scalar words contain no GC edges.
                        unsafe {
                            heap.array_insert_product(array, 1, 0, plan, &[7, 8, 9])?;
                            heap.collect(&scope.execution.scratch.refs)?;
                        }
                    }
                    let fields = scope.snapshot(&layout, child)?;
                    fields
                        .into_iter()
                        .map(|field| i32::decode(field, scope, depth + 1))
                        .collect::<Result<Vec<_>, _>>()
                },
            )
        })
        .unwrap();
    assert_eq!(result, [[1, 2, 3], [4, 5, 6]]);
}
