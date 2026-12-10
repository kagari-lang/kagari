use std::{any::TypeId, sync::Arc};

use kagari_base::cancellation::CancellationToken;
use kagari_types::{
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
};

use crate::{
    code::{
        StagedProgram,
        tests::{empty_product, verify},
    },
    heap::{
        GcError,
        storage::native::lanes::{LaneKind, LaneValue},
    },
    native::{
        binding::{NativeFault, storage::PreparedStorage},
        generic::{PreparedGenericCall, PreparedValue},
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

#[test]
fn structural_edits_commit_once_and_remove_into_a_live_scope() {
    let cancel = CancellationToken::default();
    let module = "generic-structural-edits";
    let linked = StagedProgram::link(verify(empty_product(module)), &cancel).unwrap();
    let mut vm = Vm::dedicated(linked.image, Limits::default());
    let element = Ty::array(Box::new(Ty::builtin(BuiltinType::I32)));
    let prepared = PreparedGenericCall {
        invoke: uninvoked,
        params: Box::new([]),
        result: PreparedValue {
            ty: Ty::native_object(NominalTy {
                declaration: NativeTarget::new(module, &[], "Owner").declaration(),
                arguments: vec![element.clone()],
                associated_types: Default::default(),
            }),
            token: 0,
            storage: Some(Arc::new(PreparedStorage {
                tag: 1,
                payload: TypeId::of::<()>(),
                lanes: Box::new([element]),
                kinds: Box::new([LaneKind::Ref]),
                tokens: Box::new([1]),
            })),
        },
        callbacks: Box::new([]),
        closures: Default::default(),
    };
    vm.with_execution([0, 0], &cancel, |execution| {
        execution.with_temp_roots(|execution| {
            let mut cx = GenericCtx {
                execution,
                prepared: &prepared,
                selected: &[],
                bases: [0, 0],
                scope: Scope::new(None, None).unwrap(),
            };
            let owner = cx.alloc(())?;
            let lane = cx.lane(&owner, 0)?;
            cx.resize::<()>(&owner, &[(lane, 3)])?;
            let root_count = cx.execution.heap.scoped_base();
            assert!(cx.remove::<()>(&owner, lane, usize::MAX)?.is_none());
            assert_eq!(cx.execution.heap.scoped_base(), root_count);
            cx.with_temp_scope(|inner| {
                for number in [7, 13, 23] {
                    let value = numbers(inner, number)?;
                    inner.insert::<()>(&owner, lane, 0, &value)?;
                }
                let first = inner.get::<()>(&owner, lane, 0)?;
                assert!(matches!(inner.insert::<()>(&owner, lane, 3, &first), Err(NativeFault::Heap(GcError::InvalidIndex))));
                assert!(matches!(inner.insert::<()>(&owner, lane, 0, &owner), Err(NativeFault::Failed(_))));
                Ok(())
            })?;
            assert_eq!(cx.revision::<()>(&owner)?, 3);
            assert_eq!(cx.execution.heap.scoped_base(), root_count);
            cx.with_probe::<()>(&owner, |probe| {
                assert!(matches!(probe.remove::<()>(&owner, lane, 1), Err(NativeFault::Failed(_))));
                Ok(None)
            })?;
            let removed = cx.remove::<()>(&owner, lane, 1)?.unwrap();
            assert_eq!(cx.revision::<()>(&owner)?, 4);
            assert_eq!(cx.capacity::<()>(&owner, lane)?, 3);
            assert_eq!(cx.len::<()>(&owner, lane)?, 2);
            assert_eq!(cx.execution.heap.scoped_base(), root_count + 1);
            // SAFETY: no execution bank is active; the owner and the returned value
            // are protected by the scoped stack. The removed object has no other root.
            unsafe { cx.execution.heap.collect(&[]) }?;
            assert_eq!(number(&cx, &removed)?, 13);
            let first = cx.get::<()>(&owner, lane, 0)?;
            let second = cx.get::<()>(&owner, lane, 1)?;
            assert_eq!([number(&cx, &first)?, number(&cx, &second)?], [23, 7]);

            let root_count = cx.execution.heap.scoped_base();
            cancel.cancel();
            for error in [cx.insert::<()>(&owner, lane, 1, &removed).err(), cx.remove::<()>(&owner, lane, 1).err()] {
                assert!(matches!(error, Some(NativeFault::Execution(error)) if matches!(error.fault, Fault::Cancelled)));
            }
            assert_eq!(cx.execution.heap.scoped_base(), root_count);
            assert_eq!(cx.revision::<()>(&owner)?, 4);
            assert_eq!(cx.len::<()>(&owner, lane)?, 2);
            Ok::<_, NativeFault>(())
        }).unwrap();
    });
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
        storage: None,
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
