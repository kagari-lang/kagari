use std::{ops::ControlFlow, sync::Arc};

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::program::SlotBank;
use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;
use kagari_types::{
    callable::Signature,
    language::binding::option,
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
};

use crate::{
    code::{
        StagedProgram,
        aggregate::NativeOptionLayout,
        tests::{empty_product, verify},
    },
    heap::{
        GcError, GcHeap, GcSlot,
        storage::native::lanes::{LaneEntry, LaneKind, LaneLayout, LaneValue},
    },
    native::{
        binding::{
            NativeFault, NativeInvoker, PreparedNativeCall, PreparedNativeResult, PreparedRefResult,
        },
        generic::{
            Invoke, PreparedGenericCall, PreparedGenericResult, PreparedParameter, PreparedValue,
        },
        managed::NativeTarget,
    },
    vm::{
        Fault, Limits, Vm,
        native::generic::{GenericCtx, GenericOutput, GenericValue, PendingRoot, Scope, ValueData},
    },
};

fn uninvoked<'scope>(_: &mut GenericCtx<'scope, '_>) -> Result<GenericOutput<'scope>, NativeFault> {
    unreachable!("test calls checked lane operations directly")
}

fn prepare_owner(
    vm: &mut Vm,
    module: &'static str,
    lanes: Vec<Ty>,
    layouts: Vec<LaneLayout>,
) -> PreparedGenericCall {
    let arguments = lanes.clone();
    Arc::get_mut(&mut vm.active)
        .unwrap()
        .test_storage_mut()
        .install_test_storage::<()>(1, lanes.into_boxed_slice(), layouts.into_boxed_slice());
    PreparedGenericCall {
        nominals: Default::default(),
        invoke: Invoke::Plain(uninvoked),
        params: Box::new([]),
        result: PreparedGenericResult::Single(PreparedValue {
            ty: Ty::native_object(NominalTy {
                declaration: NativeTarget::new(module, &[], "Owner").declaration(),
                arguments,
                associated_types: Default::default(),
            }),
            token: 0,
            kind: LaneKind::Ref,
        }),
        callbacks: Box::new([]),
        closures: Default::default(),
        arrays: Default::default(),
    }
}

fn array_type() -> Ty {
    Ty::array(Box::new(Ty::builtin(BuiltinType::I32)))
}

#[test]
fn structural_edits_commit_once_and_remove_into_a_live_scope() {
    let cancel = CancellationToken::default();
    let module = "generic-structural-edits";
    let linked = StagedProgram::link(verify(empty_product(module)), &cancel).unwrap();
    let mut vm = Vm::dedicated(linked.image, Limits::default());
    let prepared = prepare_owner(
        &mut vm,
        module,
        vec![array_type()],
        vec![LaneLayout::Prefix(LaneKind::Ref)],
    );
    vm.with_execution([0, 0], &cancel, |execution| {
        execution.with_temp_roots(|execution| {
            let mut identity = 0;
            let mut cx = GenericCtx {
                execution,
                prepared: &prepared,
                selected: &[],
                bases: [0, 0],
                scope: Scope::new(&mut identity, None, None),
                cursor: None,
            };
            let owner = cx.alloc(())?;
            let owner = cx.bind_storage::<()>(&owner, 1)?;
            let lane = 0;
            cx.resize(&owner, &[(lane, 3)])?;
            let root_count = cx.execution.heap.scoped_base();
            assert!(cx.lookup(&owner, lane, usize::MAX)?.is_none());
            assert!(cx.remove(&owner, lane, usize::MAX)?.is_none());
            assert_eq!(cx.execution.heap.scoped_base(), root_count);
            cx.with_temp_scope(|inner| {
                for number in [7, 13, 23] {
                    let value = numbers(inner, number)?;
                    inner.insert(&owner, lane, 0, &value)?;
                }
                let first = inner.get(&owner, lane, 0)?;
                assert!(matches!(inner.insert(&owner, lane, 3, &first), Err(NativeFault::Heap(GcError::InvalidIndex))));
                assert!(matches!(inner.insert(&owner, lane, 0, &owner.value()), Err(NativeFault::Failed(_))));
                Ok(())
            })?;
            assert_eq!(cx.revision(&owner)?, 3);
            assert_eq!(cx.execution.heap.scoped_base(), root_count);
            cx.with_probe::<(), _>(&owner, |probe| {
                assert!(matches!(probe.remove(&owner, lane, 1), Err(NativeFault::Failed(_))));
                Ok(())
            })?;
            let removed = cx.remove(&owner, lane, 1)?.unwrap();
            assert_eq!(cx.revision(&owner)?, 4);
            assert_eq!(cx.capacity(&owner, lane)?, 3);
            assert_eq!(cx.len(&owner, lane)?, 2);
            assert_eq!(cx.execution.heap.scoped_base(), root_count + 1);
            // SAFETY: no execution bank is active; the owner and the returned value
            // are protected by the scoped stack. The removed object has no other root.
            unsafe { cx.execution.heap.collect(&[]) }?;
            assert_eq!(number(&cx, &removed)?, 13);
            for (a, b) in [(0, 2), (2, 1), (2, 2)] {
                assert!(matches!(cx.swap_structural(&owner, lane, a, b), Err(NativeFault::Heap(GcError::InvalidIndex))));
            }
            cx.swap_structural(&owner, lane, 1, 1)?;
            assert_eq!(cx.revision(&owner)?, 4);
            cx.swap_structural(&owner, lane, 0, 1)?;
            let first = cx.get(&owner, lane, 0)?;
            let second = cx.get(&owner, lane, 1)?;
            assert_eq!([number(&cx, &first)?, number(&cx, &second)?], [7, 23]);
            cx.swap(&owner, lane, 0, 1)?;
            assert_eq!(cx.revision(&owner)?, 5);

            let root_count = cx.execution.heap.scoped_base();
            cancel.cancel();
            if EXECUTION_CANCELLATION {
                for error in [cx.insert(&owner, lane, 1, &removed).err(), cx.remove(&owner, lane, 1).err()] {
                    assert!(matches!(error, Some(NativeFault::Execution(error)) if matches!(error.fault, Fault::Cancelled)));
                }
            } else {
                cx.check_cancel()?;
            }
            assert_eq!(cx.execution.heap.scoped_base(), root_count);
            assert_eq!(cx.revision(&owner)?, 5);
            assert_eq!(cx.len(&owner, lane)?, 2);
            Ok::<_, NativeFault>(())
        }).unwrap();
    });
}

#[test]
fn rebuild_checks_owner_and_row_before_polling_and_commits_after_collection() {
    let cancel = CancellationToken::default();
    let module = "generic-lane-rebuild";
    let linked = StagedProgram::link(verify(empty_product(module)), &cancel).unwrap();
    let limits = Limits {
        max_heap_bytes: 4096,
        ..Limits::default()
    };
    let mut vm = Vm::dedicated(linked.image, limits);
    let prepared = prepare_owner(
        &mut vm,
        module,
        vec![array_type(), Ty::builtin(BuiltinType::U32)],
        [LaneKind::Ref, LaneKind::U32]
            .map(LaneLayout::Prefix)
            .to_vec(),
    );
    vm.with_execution([0, 0], &cancel, |execution| {
        execution
            .with_temp_roots(|execution| {
                let mut identity = 0;
                let mut cx = GenericCtx {
                    execution,
                    prepared: &prepared,
                    selected: &[],
                    bases: [0, 0],
                    scope: Scope::new(&mut identity, None, None),
                    cursor: None,
                };
                let owner = cx.alloc(())?;
                let owner = cx.bind_storage::<()>(&owner, 2)?;
                let (row, rebuilt) = (0, 1);
                let value = numbers(&mut cx, 45)?;
                assert!(matches!(
                    cx.resize_rebuild_u32_and_push_row(
                        &owner,
                        &[(rebuilt, 2), (row, 1)],
                        &[rebuilt],
                        [(row, &owner.value())],
                        |_| panic!("wrong row type must not enter staging")
                    ),
                    Err(NativeFault::Failed(_))
                ));

                assert!(matches!(
                    cx.resize_rebuild_u32_and_push_row(
                        &owner,
                        &[(rebuilt, 2), (row, 1), (rebuilt, 1)],
                        &[rebuilt],
                        [(row, &value)],
                        |_| panic!("duplicate lane must not enter staging")
                    ),
                    Err(NativeFault::Failed(_))
                ));
                assert!(matches!(
                    cx.resize_rebuild_u32_and_push_row(
                        &owner,
                        &[(row, 1)],
                        &[row],
                        [(row, &value)],
                        |_| panic!("reference lane must not be rebuilt")
                    ),
                    Err(NativeFault::Failed(_))
                ));

                let capacity = 512;
                assert!(matches!(
                    cx.resize_rebuild_u32_and_push_row(
                        &owner,
                        &[(rebuilt, capacity)],
                        &[rebuilt],
                        [(row, &value)],
                        |_| { panic!("row must fit after resizing") }
                    ),
                    Err(NativeFault::Heap(GcError::InvalidIndex))
                ));
                assert_eq!(cx.capacity(&owner, rebuilt)?, 0);
                assert_eq!(cx.revision(&owner)?, 0);

                // The exact staging peak fits only after the runtime reclaims this garbage.
                cx.execution.heap.alloc_leaf(0, &[0; 300])?;
                let peak = capacity * size_of::<u32>() + size_of::<GcSlot>();
                assert_eq!(
                    cx.execution.heap.check_allocation(peak),
                    Err(GcError::LimitExceeded)
                );
                cx.resize_rebuild_u32_and_push_row(
                    &owner,
                    &[(rebuilt, capacity), (row, 1)],
                    &[rebuilt],
                    [(row, &value)],
                    |loan| {
                        assert_eq!(loan.staged_u32(1, capacity - 1)?, 0);
                        loan.set_u32(1, capacity - 1, 7)
                    },
                )?;
                assert_eq!(cx.len(&owner, rebuilt)?, capacity);
                assert_eq!(cx.len(&owner, row)?, 1);
                assert_eq!(cx.revision(&owner)?, 1);
                let [stored, index] = cx.read_pair(&owner, [(row, 0), (rebuilt, capacity - 1)])?;
                assert_eq!(number(&cx, &stored)?, 45);
                assert_eq!(cx.read_scalar::<u32>(&index)?, 7);
                cx.with_probe(&owner, |probe| {
                    let roots = probe.execution.heap.scoped_base();
                    // The selected coordinate is checked against the destination
                    // lane, even when it is valid in the scanned index lane.
                    assert!(matches!(
                        probe.scan_prefix(&owner, row, |lanes| {
                            Ok(ControlFlow::<(), _>::Continue((
                                lanes.len(rebuilt)? - 1,
                                (),
                            )))
                        }),
                        Err(NativeFault::Heap(GcError::InvalidIndex))
                    ));
                    assert_eq!(probe.execution.heap.scoped_base(), roots);
                    let scan = probe.scan_prefix(&owner, row, |lanes| {
                        let last = lanes.len(rebuilt)? - 1;
                        assert!(matches!(
                            lanes.scalar::<i32>(rebuilt, last),
                            Err(NativeFault::Failed(_))
                        ));
                        assert_eq!(lanes.scalar::<u32>(rebuilt, last)?, 7);
                        // The rejected index has no reference row. Only the
                        // accepted candidate may project a reference.
                        let result = lanes.select_fields(
                            rebuilt,
                            [row],
                            |after| {
                                Ok(match after {
                                    None => ControlFlow::Continue((last, last)),
                                    Some(index) if index == last => ControlFlow::Continue((0, 0)),
                                    Some(_) => ControlFlow::Break(()),
                                })
                            },
                            |bits| Ok(bits == 0),
                        )?;
                        assert!(matches!(
                            result,
                            ControlFlow::Continue((0, [LaneEntry::Ref(_)]))
                        ));
                        assert!(matches!(
                            lanes.select_fields(
                                rebuilt,
                                [row, usize::MAX],
                                |_| Ok(ControlFlow::<(), _>::Continue((0, ()))),
                                |_| Ok(true),
                            ),
                            Err(NativeFault::Heap(GcError::InvalidIndex))
                        ));
                        Ok(ControlFlow::<(), _>::Continue((0, last)))
                    })?;
                    let ControlFlow::Continue((value, last)) = scan else {
                        panic!("expected a selected reference")
                    };
                    assert_eq!(last, capacity - 1);
                    assert_eq!(probe.execution.heap.scoped_base(), roots + 1);
                    assert_eq!(number(probe, &value)?, 45);
                    Ok(())
                })?;
                cx.resize_rebuild_u32_and_push_row(
                    &owner,
                    &[(rebuilt, 0), (row, 2)],
                    &[rebuilt],
                    [(row, &stored)],
                    |loan| {
                        assert_eq!(loan.old_u32(1, capacity - 1)?, 7);
                        Ok(())
                    },
                )?;
                assert_eq!(cx.len(&owner, rebuilt)?, 0);
                assert_eq!(cx.len(&owner, row)?, 2);
                assert_eq!(cx.revision(&owner)?, 2);
                // A failed second field must not retain the first reference.
                let roots = cx.execution.heap.scoped_base();
                assert!(matches!(
                    cx.read_pair(&owner, [(row, 0), (rebuilt, 0)]),
                    Err(NativeFault::Heap(GcError::InvalidIndex))
                ));
                assert_eq!(cx.execution.heap.scoped_base(), roots);
                Ok::<_, NativeFault>(())
            })
            .unwrap();
    });
}

#[test]
fn ring_pop_remains_committed_when_option_allocation_fails() {
    fn pop<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let owner = cx.arg(0)?;
        let owner = cx.bind_storage::<()>(&owner, 2)?;
        cx.ring_pop(&owner, 0, true).map(GenericOutput::Option)
    }

    let cancel = CancellationToken::default();
    let module = "generic-ring-pop-commit";
    let linked = StagedProgram::link(verify(empty_product(module)), &cancel).unwrap();
    let mut vm = Vm::dedicated(linked.image, Limits::default());
    let layouts = [
        LaneLayout::Ring(LaneKind::Ref),
        LaneLayout::Prefix(LaneKind::U32),
    ];
    let baseline =
        vm.heap.upcoming_lane_native_bytes::<()>(&layouts).unwrap() + size_of::<GcSlot>();
    let child_bytes = GcHeap::with_limit(usize::MAX - 1)
        .upcoming_tail_bytes(0, 1)
        .unwrap();
    vm.heap = GcHeap::with_limit(baseline + child_bytes);
    let constructor = prepare_owner(
        &mut vm,
        module,
        vec![array_type(), Ty::builtin(BuiltinType::U32)],
        layouts.to_vec(),
    );
    let owner = vm.with_execution([0, 0], &cancel, |execution| {
        execution
            .with_temp_roots(|execution| {
                let mut identity = 0;
                let mut cx = GenericCtx {
                    execution,
                    prepared: &constructor,
                    selected: &[],
                    bases: [0, 0],
                    scope: Scope::new(&mut identity, None, None),
                    cursor: None,
                };
                let owner = cx.alloc(())?;
                let owner = cx.bind_storage::<()>(&owner, 2)?;
                let (ring, prefix) = (0, 1);
                assert!(matches!(cx.len(&owner, ring), Err(NativeFault::Failed(_))));
                assert!(matches!(
                    cx.ring_reserve(&owner, prefix, 1),
                    Err(NativeFault::Failed(_))
                ));
                cx.ring_reserve(&owner, ring, 1)?;
                let child = numbers(&mut cx, 42)?;
                cx.ring_push(&owner, ring, &child, false)?;
                let LaneValue::Ref(index) = cx.carrier(&owner.value())? else {
                    unreachable!()
                };
                let heap = &mut cx.execution.heap;
                // SAFETY: the owner remains in a live scoped root.
                Ok::<_, NativeFault>(unsafe { heap.root(heap.scoped_slot(index)) }?)
            })
            .unwrap()
    });
    let PreparedGenericResult::Single(owner_type) = constructor.result else {
        unreachable!()
    };
    let result = array_type();
    let signature = Signature {
        params: vec![owner_type.ty.clone()],
        result: option(result.clone()),
    };
    let prepared = Arc::new(PreparedGenericCall {
        nominals: Default::default(),
        invoke: Invoke::Plain(pop),
        params: Box::new([PreparedParameter {
            value: owner_type,
            offset: 0,
        }]),
        result: PreparedGenericResult::Single(PreparedValue {
            ty: result,
            token: 1,
            kind: LaneKind::Ref,
        }),
        callbacks: Box::new([]),
        closures: Default::default(),
        arrays: Default::default(),
    });
    let linked = PreparedNativeCall {
        payload_tags: Box::default(),
        invoker: NativeInvoker::Generic(Arc::clone(&prepared)),
        selected: Box::new([]),
        signature,
        argument_counts: [1, 0],
        result: PreparedNativeResult::Ref {
            encoding: PreparedRefResult::Option(NativeOptionLayout {
                some: 0,
                none: 1,
                payload_bank: SlotBank::Ref,
                inline: false,
            }),
            vtable: None,
        },
    };
    let slot = vm.heap.root_slot(&owner).unwrap();
    let error = vm.with_execution([1, 0], &cancel, |execution| {
        execution.scratch.refs.push(slot);
        execution.with_temp_roots(|execution| {
            execution.invoke_generic(&linked, &prepared, [0, 0], None, |_, _| {
                panic!("Option must not fit")
            })
        })
    });
    assert!(matches!(
        error,
        Err::<(), _>(Fault::Heap(GcError::LimitExceeded))
    ));
    assert_eq!(vm.heap.scoped_base(), 0);
    // SAFETY: `owner` remains leased. No live execution slots remain.
    unsafe {
        vm.heap
            .read_lane_native::<(), _>(slot, 1, None, |_, views| {
                assert_eq!((views.ring_len(0), views.revision()), (Ok(0), 2));
            })
            .unwrap();
        vm.heap.collect(&[]).unwrap();
    }
    assert_eq!(vm.heap.live_bytes(), baseline);
}

fn numbers<'scope>(
    cx: &mut GenericCtx<'scope, '_>,
    bits: u64,
) -> Result<GenericValue<'scope>, NativeFault> {
    let mut root = PendingRoot::new(cx.execution, true)?;
    let slot = root.execution.heap.alloc_leaf(0, &[bits])?;
    root.set(slot);
    let index = root.keep();
    drop(root);
    Ok(cx.mint(ValueData {
        token: 1,
        carrier: LaneValue::Ref(index),
    }))
}

fn number(cx: &GenericCtx<'_, '_>, value: &GenericValue<'_>) -> Result<u64, NativeFault> {
    let LaneValue::Ref(index) = cx.carrier(value)? else {
        panic!("expected a rooted array");
    };
    let heap = &cx.execution.heap;
    // SAFETY: carrier validation checked the active scope of the reference.
    Ok(unsafe { heap.scalars(heap.scoped_slot(index)) }?[0])
}
