use super::{
    DtoLayout, DtoValue, FieldTag,
    types::{Conversion, Decode, Encode},
};
use crate::{
    api::compact_fixture::{compile_fixture_with_foundation, stripped_product},
    code::{
        StagedProgram,
        tests::{empty_product, verify},
    },
    heap::{GcError, storage::StringBuilder},
    vm::{
        Argument, Fault, RuntimeLimits, TypedRoot, Value, Vm,
        tests::{function, miri_fixture},
    },
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_core_source::CORE_PACKAGE_ID;
use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;
use kagari_source::source::SourceFile;
use kagari_types::{
    language::binding,
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
};

fn fixture(cancel: &CancellationToken) -> (Vm, DtoLayout) {
    let image = StagedProgram::link(verify(empty_product("dto")), cancel).unwrap();
    let declaration = DefinitionId::root(ModuleIdentity::single_file("dto"))
        .unwrap()
        .child(DefinitionKind::Struct, "Mixed", 0)
        .unwrap();
    let ty = Ty::structure(NominalTy {
        declaration,
        arguments: vec![],
        associated_types: Default::default(),
    });
    let layout = DtoLayout::new(
        ty,
        FieldTag::Struct,
        [BuiltinType::Char, BuiltinType::String, BuiltinType::U64]
            .map(Ty::builtin)
            .into_iter(),
        &image.image.code.descriptors.packed_enums,
        cancel,
    )
    .unwrap();
    (Vm::dedicated(image.image, RuntimeLimits::default()), layout)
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
fn captured_children_keep_scalar_domains_and_survive_a_changed_only_parent_edge() {
    let cancel = CancellationToken::default();
    let (mut vm, layout) = fixture(&cancel);
    let old = string(&mut vm, "old 😀");
    let old_slot = vm.heap.root_slot(old.root()).unwrap();
    let parent = vm
        .dto_construct(
            &layout,
            &[
                DtoValue::from_scalar('é'),
                DtoValue::from_root(old),
                DtoValue::from_scalar(u64::MAX),
            ],
            &cancel,
        )
        .unwrap();
    let children = vm.dto_snapshot(&layout, &parent, &cancel).unwrap();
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

    let DtoValue::Ref(captured, _) = &children[1] else {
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
        DtoValue::from_scalar(u32::from('x')),
        DtoValue::from_root(source),
        DtoValue::from_scalar(7_u64),
    ];
    assert!(matches!(
        first.dto_construct(&layout, &values, &cancel),
        Err(Fault::InvalidAggregateLayout)
    ));
    let [_, text, last] = values;
    let values = [DtoValue::from_scalar('x'), text, last];
    assert!(matches!(
        sibling.dto_construct(&layout, &values, &cancel),
        Err(Fault::Heap(GcError::InvalidSlot))
    ));
    assert!(first.dto_construct(&layout, &values, &cancel).is_ok());
}

#[test]
fn recursive_dto_rejects_back_edges_without_rejecting_shared_children() {
    let cancel = CancellationToken::default();
    let file = SourceFile::new(
        "compact-kernel-dto-graph.kgr",
        include_str!("../../../tests/fixtures/compact-kernel-dto-graph.kgr"),
    );
    let draft = miri_fixture(
        "dto.kbc",
        option_env!("KAGARI_MIRI_DTO"),
        || {
            compile_fixture_with_foundation(
                file,
                None,
                |module| {
                    module.package().as_str() == CORE_PACKAGE_ID
                        && matches!(
                            module.segment(0),
                            Some("option" | "default" | "ops" | "cmp" | "iter")
                        )
                },
                None,
                &cancel,
            )
        },
        &cancel,
    );
    let product = stripped_product(draft, &cancel);
    let (make, _) = function(&product, "graph");
    let ty = product.function(make).unwrap().signature.result.clone();
    // The product carries its Script Option implementation, so this graph
    // links with default bindings.
    let image = StagedProgram::link(product, &cancel).unwrap().image;
    let mut vm = Vm::dedicated(image, RuntimeLimits::default());
    let option = binding::option(ty.clone());
    let packed = &vm.active.code.descriptors.packed_enums;
    let node = DtoLayout::new(
        ty.clone(),
        FieldTag::Struct,
        [option.clone(), option.clone()].into_iter(),
        packed,
        &cancel,
    )
    .unwrap();
    let some = DtoLayout::new(
        option.clone(),
        FieldTag::Enum(0),
        [ty].into_iter(),
        packed,
        &cancel,
    )
    .unwrap();
    let none = DtoLayout::new(option, FieldTag::Enum(1), [].into_iter(), packed, &cancel).unwrap();
    for back_edge in [false, true] {
        let Value::Ref(root) = vm
            .run(make, &[Argument::Scalar(u64::from(back_edge))], &cancel)
            .unwrap()
        else {
            panic!("expected rooted Node")
        };
        vm.with_execution([0, 0], &cancel, |execution| {
            let mut scope = Conversion::new(execution, Default::default());
            for edge in scope.snapshot(&node, DtoValue::from_root(root))? {
                // The two siblings share one child. A direct Some and that child
                // also occupy the same slot, yet neither pair is a back edge.
                let child = scope.snapshot(&some, edge)?.remove(0);
                let link = scope.snapshot(&node, child)?.remove(0);
                if back_edge {
                    // Logical DTO depth and node limits apply to the enum
                    // before checking for a cycle on its struct payload.
                    let child = scope.snapshot(&some, link)?.remove(0);
                    assert!(matches!(scope.snapshot(&node, child), Err(Fault::DtoCycle)));
                } else {
                    assert!(scope.snapshot(&none, link)?.is_empty());
                }
            }
            Ok::<_, Fault>(())
        })
        .unwrap();
    }
}
