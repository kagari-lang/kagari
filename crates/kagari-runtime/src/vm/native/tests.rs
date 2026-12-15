mod array_callbacks;
mod generic_storage;
mod traced_storage;

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::verify::layout::EnumStorage;
use kagari_exec::abi::representation::SlotBank;
use kagari_types::{scalar::BuiltinType, ty::Ty};

use crate::{
    code::{
        StagedProgram,
        aggregate::NativeOptionLayout,
        tests::{empty_product, verify},
    },
    heap::{GcError, GcHeap, storage::StringBuilder},
    native::binding::{NativeOutput, NativeValue, PreparedRefResult},
    vm::{Execution, Fault, RuntimeLimits, TypedRoot, Vm},
};

#[test]
fn cancellation_and_root_registration_do_not_collect_an_overdue_heap() {
    let cancel = CancellationToken::default();
    let staged =
        StagedProgram::link(verify(empty_product("allocation-checkpoint")), &cancel).unwrap();
    let mut vm = Vm::dedicated(staged.image, RuntimeLimits::default());
    vm.heap.set_min_gc_threshold(1);
    let garbage = vm.heap.alloc_leaf(0, &[73]).unwrap();
    let before = vm.heap.live_bytes();
    vm.with_execution([0, 0], &cancel, |execution| {
        assert!(execution.heap.collection_due_for(0));
        execution.check_cancel().unwrap();
        // SAFETY: cancellation did not collect the still-live allocation.
        let root = unsafe { execution.heap.root(garbage) }.unwrap();
        assert_eq!(execution.heap.live_bytes(), before);
        drop(root);
        #[cfg(target_pointer_width = "64")]
        {
            let layout = NativeOptionLayout {
                some: 1,
                none: 0,
                payload_bank: SlotBank::Scalar,
                storage: EnumStorage::Scalar,
            };
            let payload_ty = Ty::builtin(BuiltinType::I32);
            let bits = i32::MIN as u64;
            for (payload, tag) in [(Some(bits), layout.some), (None, layout.none)] {
                let value = payload.map(NativeValue::Scalar);
                let slot = execution.native_option(layout, &payload_ty, value).unwrap();
                assert!(slot.is_inline());
                // SAFETY: the inline value has no heap edges.
                unsafe {
                    assert_eq!(execution.heap.layout_tag(slot).unwrap(), tag);
                    assert_eq!(
                        execution.heap.value_scalars(slot, &mut 0).unwrap(),
                        payload.as_slice()
                    );
                }
            }
            let invalid = NativeValue::Scalar(1_u64 << 32);
            assert!(matches!(
                execution.native_option(layout, &payload_ty, Some(invalid)),
                Err(Fault::InvalidAggregateLayout)
            ));
        }
        assert_eq!(execution.heap.live_bytes(), before);
        assert_eq!(execution.heap.upcoming_tail_bytes(0, 0).unwrap(), 0);
        execution.poll_tail([0, 0]).unwrap();
        assert_eq!(execution.heap.live_bytes(), 0);
        let allocated = execution.heap.alloc_leaf(1, &[]).unwrap();
        // SAFETY: the allocation just followed its allocation checkpoint.
        assert_eq!(unsafe { execution.heap.layout_tag(allocated) }.unwrap(), 1);
    });
}

#[test]
fn native_option_roots_a_fresh_string_across_finite_quota_admission() {
    let cancel = CancellationToken::default();
    let staged =
        StagedProgram::link(verify(empty_product("option-string-quota")), &cancel).unwrap();
    let mut vm = Vm::dedicated(staged.image, RuntimeLimits::default());
    let text = "x".repeat(65);
    let mut probe = GcHeap::with_limit(4096);
    let mut builder = StringBuilder::new(text.len() as u32).unwrap();
    builder.push(&text);
    probe.finish_string(builder).unwrap();
    let string_bytes = probe.live_bytes();
    let option_bytes = probe.upcoming_tail_bytes(1, 0).unwrap();
    vm.heap = GcHeap::with_limit(string_bytes + option_bytes);
    vm.heap.alloc_leaf(0, &[]).unwrap();
    let ballast_bytes = vm.heap.live_bytes();
    assert_eq!(ballast_bytes, option_bytes);
    vm.with_execution([0, 0], &cancel, |execution| {
        let layout = NativeOptionLayout {
            some: 0,
            none: 1,
            payload_bank: SlotBank::Ref,
            storage: EnumStorage::Boxed,
        };
        let string = Ty::builtin(BuiltinType::String);
        let value = NativeValue::String(text.clone());
        let option = execution
            .native_option(layout, &string, Some(value))
            .unwrap();
        assert_eq!(execution.heap.live_bytes(), string_bytes + option_bytes);
        // SAFETY: no allocation follows materialization before these reads.
        let payload = unsafe {
            assert_eq!(execution.heap.layout_tag(option).unwrap(), layout.some);
            let [string] = execution.heap.refs(option).unwrap() else {
                panic!("expected one Some payload")
            };
            assert_eq!(execution.heap.string(*string).unwrap(), text);
            execution.heap.root(*string).unwrap()
        };
        // SAFETY: keep the fresh Some and its String live at the quota limit.
        let _root = unsafe { execution.heap.root(option) }.unwrap();
        let empty = execution.native_option(layout, &string, None);
        if cfg!(target_pointer_width = "64") {
            assert!(empty.unwrap().is_inline());
            assert_eq!(execution.heap.live_bytes(), string_bytes + option_bytes);
        } else {
            assert!(matches!(empty, Err(Fault::Heap(GcError::LimitExceeded))));
        }
        let managed = || {
            NativeValue::Managed(TypedRoot {
                ty: string.clone(),
                root: payload.clone(),
            })
        };
        let array = Ty::array(Box::new(string.clone()));
        let direct = |execution: &mut Execution<'_>, expected: &Ty| {
            execution.materialize_reference_output(
                &PreparedRefResult::Direct(expected.clone()),
                NativeOutput::Value(managed()),
            )
        };
        assert!(matches!(
            direct(execution, &array),
            Err(Fault::InvalidAggregateLayout)
        ));
        assert_eq!(
            direct(execution, &string).unwrap(),
            execution.heap.root_slot(&payload).unwrap()
        );
        // A wrong managed payload must fail before charging a Some wrapper.
        assert!(matches!(
            execution.materialize_reference_output(
                &PreparedRefResult::Option(layout, array),
                NativeOutput::Option(Some(managed()))
            ),
            Err(Fault::InvalidAggregateLayout)
        ));
        assert!(matches!(
            execution.native_option(layout, &string, Some(managed())),
            Err(Fault::Heap(GcError::LimitExceeded))
        ));
    });
}

#[test]
fn native_result_keeps_the_fieldless_error_live_across_wrapper_admission() {
    let cancel = CancellationToken::default();
    let staged = StagedProgram::link(verify(empty_product("result-error-quota")), &cancel).unwrap();
    let mut vm = Vm::dedicated(staged.image, RuntimeLimits::default());
    let probe = GcHeap::with_limit(4096);
    let inline = cfg!(target_pointer_width = "64");
    let error_bytes = if inline {
        0
    } else {
        probe.upcoming_tail_bytes(0, 0).unwrap()
    };
    let result_bytes = probe.upcoming_tail_bytes(1, 0).unwrap();
    vm.heap = GcHeap::with_limit(error_bytes + result_bytes);
    vm.heap.alloc_leaf(0, &[]).unwrap();
    vm.with_execution([0, 0], &cancel, |execution| {
        let result = execution.native_scalar_result(Err(2), 3).unwrap();
        assert!(!result.is_inline());
        assert_eq!(execution.heap.live_bytes(), error_bytes + result_bytes);
        // SAFETY: the fresh Result retains its error and no allocation intervenes.
        unsafe {
            assert_eq!(execution.heap.layout_tag(result).unwrap(), 1);
            let [error] = execution.heap.refs(result).unwrap() else {
                panic!("expected one Err payload")
            };
            assert_eq!(error.is_inline(), inline);
            assert_eq!(execution.heap.layout_tag(*error).unwrap(), 2);
        }
        let ok = execution.native_scalar_result(Ok(7), 3).unwrap();
        assert!(!ok.is_inline());
        // SAFETY: the Ok is fresh and has not crossed a safepoint.
        unsafe {
            assert_eq!(execution.heap.layout_tag(ok).unwrap(), 0);
            assert_eq!(execution.heap.value_scalars(ok, &mut 0).unwrap(), &[7]);
        }
    });
}
