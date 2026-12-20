use std::panic::{AssertUnwindSafe, catch_unwind};

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::word::ResultSlot;
use kagari_exec::{abi::native_call::EXECUTION_CANCELLATION, ids::FunctionRef};

use crate::{
    code::{
        StagedProgram,
        tests::{calling_product, i32_constant, verify},
    },
    error::RuntimeErrorKind,
    heap::{GcHeap, GcSlot},
    vm::{
        CallFrame, Execution, ExecutionError, Fault, FaultOrigin, RuntimeLimits, Value, Vm,
        call::ScriptCall,
    },
};

use super::{
    GuardOperation::{Exclusive, Leave, Probe},
    GuardScope,
};

fn fixture(cancel: &CancellationToken, limits: RuntimeLimits) -> (Vm, FunctionRef, FunctionRef) {
    let program = calling_product(i32_constant(42), false);
    let helper = program.functions[1].identity.clone();
    let linked = StagedProgram::link(verify(program), cancel).unwrap();
    let helper = linked.function_ref(&helper).unwrap();
    let main = linked.image.entry().unwrap();
    let mut vm = Vm::dedicated(linked.image, limits);
    vm.adopt().unwrap();
    (vm, main, helper)
}

fn state(heap: &GcHeap, slot: GcSlot) -> u64 {
    // SAFETY: tests retain this object across any intervening collection.
    unsafe { heap.scalars(slot) }.unwrap()[0]
}

fn assert_conflict(result: Result<(), Fault>) {
    let error = ExecutionError::from(result.unwrap_err());
    assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure);
    assert_eq!(
        error.to_string(),
        "native call failed: collection access conflict"
    );
}

#[test]
fn early_return_restores_only_the_child_and_preserves_the_scalar_handoff() {
    let cancel = CancellationToken::default();
    let (mut vm, main, helper) = fixture(&cancel, RuntimeLimits::default());
    vm.with_execution([0, 1], &cancel, |execution| {
        execution.enter(main, &[]).unwrap();
        let owner = execution.heap.alloc_leaf(0, &[0]).unwrap();
        execution.guard_operation(owner, Probe).unwrap();
        let caller = execution.scratch.frames[0];
        execution
            .admit_script_call(
                execution.call_handoff(caller, [0, 0]),
                ScriptCall::direct(execution.image, helper).unwrap(),
                ResultSlot::Scalar(0),
                false,
            )
            .unwrap();
        assert_conflict(execution.guard_operation(owner, Leave));
        execution.guard_operation(owner, Probe).unwrap();
        assert_eq!(state(execution.heap, owner), 2);
        assert_conflict(execution.guard_operation(owner, Exclusive));
        // No owner in either bank: both scopes must survive on their own.
        // SAFETY: these are all active VM roots, and the weak witness is fresh.
        unsafe {
            execution
                .heap
                .collect_with_weak(&execution.scratch.refs, |marked| {
                    assert!(marked.is_marked(owner));
                })
        }
        .unwrap();
        assert!(matches!(
            execution.run_loop(&mut FaultOrigin::Instruction),
            Ok(Value::Unit)
        ));
        assert_eq!(execution.scratch.scalars[..], [42]);
        assert_eq!(state(execution.heap, owner), 1);
        execution.guard_operation(owner, Leave).unwrap();
        assert_eq!(state(execution.heap, owner), 0);
        execution.guard_operation(owner, Exclusive).unwrap();
        assert_conflict(execution.guard_operation(owner, Probe));
        assert_conflict(execution.guard_operation(owner, Exclusive));
        assert_eq!(state(execution.heap, owner), u64::MAX);
        execution.guard_operation(owner, Leave).unwrap();
        assert_conflict(execution.guard_operation(owner, Leave));
        // SAFETY: no collection since the preceding witness; no bank owns it.
        unsafe {
            execution
                .heap
                .collect_with_weak(&execution.scratch.refs, |marked| {
                    assert!(!marked.is_marked(owner));
                })
        }
        .unwrap();
    });
}

fn enter_callback(execution: &mut Execution<'_>, slot: FunctionRef) -> Result<(), Fault> {
    let index = execution.image.body_index(slot).unwrap();
    execution.enter_body(index, None, None, None, &[])
}

#[test]
fn nested_failure_and_unwind_preserve_outer_roots_and_reuse_the_same_owners() {
    let cancel = CancellationToken::default();
    let (mut vm, main, helper) = fixture(&cancel, RuntimeLimits::default());
    let outer = vm.heap.alloc_leaf(0, &[0]).unwrap();
    let inner = vm.heap.alloc_leaf(0, &[0]).unwrap();
    let base = vm.heap.scoped_base();
    vm.with_execution([0, 1], &cancel, |execution| {
        execution.enter(main, &[]).unwrap();
        execution.guard_operation(outer, Probe).unwrap();
        execution.with_temp_roots(|execution| {
            let reserved = execution.heap.scoped_reserve(1).unwrap();
            let result = execution.with_native_suffix(|execution| {
                assert!(matches!(
                    execution.guard_operation(outer, Leave),
                    Err(Fault::InvalidEntry)
                ));
                enter_callback(execution, helper)?;
                execution.guard_operation(outer, Probe)?;
                execution.guard_operation(inner, Exclusive)?;
                execution.guard_operation(outer, Exclusive)
            });
            assert_conflict(result);
            assert_eq!(state(execution.heap, outer), 1);
            assert_eq!(state(execution.heap, inner), 0);
            assert_eq!(execution.heap.scoped_base(), reserved + 1);
            let panic = catch_unwind(AssertUnwindSafe(|| {
                execution.with_native_suffix::<()>(|execution| {
                    enter_callback(execution, helper)?;
                    execution.guard_operation(inner, Exclusive)?;
                    execution.guard_operation(outer, Probe)?;
                    execution.guard_operation(inner, Leave)?;
                    assert_eq!(state(execution.heap, inner), 0);
                    panic!("provider unwound")
                })
            }));
            assert_eq!(
                panic.unwrap_err().downcast_ref::<&str>(),
                Some(&"provider unwound")
            );
            assert_eq!(execution.heap.scoped_base(), reserved + 1);
            assert_eq!(state(execution.heap, outer), 1);
        });
        execution.guard_operation(outer, Leave).unwrap();
        execution.guard_operation(outer, Exclusive).unwrap();
    });
    assert_eq!(vm.heap.scoped_base(), base);
    assert_eq!(state(&vm.heap, outer), 0);
}

#[test]
fn limits_and_synchronous_boundaries_fail_before_state_or_frame_reuse() {
    let cancel = CancellationToken::default();
    let limits = RuntimeLimits {
        max_stack_bytes: size_of::<CallFrame>() + size_of::<u64>(),
        ..RuntimeLimits::default()
    };
    let (mut vm, main, _) = fixture(&cancel, limits);
    vm.with_execution([0, 1], &cancel, |execution| {
        let owner = execution.heap.alloc_leaf(0, &[0]).unwrap();
        assert!(matches!(
            execution.guard_operation(owner, Probe),
            Err(Fault::InvalidEntry)
        ));
        execution.enter(main, &[]).unwrap();
        assert!(execution.try_guard_leaf(owner, Probe, 0).is_none());
        assert_eq!(state(execution.heap, owner), 0);
        assert!(matches!(
            execution.guard_operation(owner, Probe),
            Err(Fault::StackOverflow)
        ));
        assert_eq!(state(execution.heap, owner), 0);
        let full = execution.heap.alloc_leaf(0, &[u64::MAX - 1]).unwrap();
        assert_conflict(execution.guard_operation(full, Probe));
        assert_eq!(state(execution.heap, full), u64::MAX - 1);
    });
    vm.limits = RuntimeLimits {
        max_stack_bytes: limits.max_stack_bytes + size_of::<GuardScope>(),
        ..limits
    };
    let owner = vm.heap.alloc_leaf(0, &[0]).unwrap();
    vm.with_execution([0, 1], &cancel, |execution| {
        execution.enter(main, &[]).unwrap();
        execution.guard_operation(owner, Exclusive).unwrap();
        let frame = execution.scratch.frames[0];
        let body = execution.image.function(main).unwrap();
        assert!(
            execution
                .restart_self_tail(frame, body, frame.body, 0)
                .is_none()
        );
        assert!(matches!(
            execution.await_value(frame, 0, ResultSlot::Unit),
            Err(Fault::SuspensionUnavailable)
        ));
        assert_eq!(state(execution.heap, owner), u64::MAX);
        cancel.cancel();
        let result = execution.run_loop(&mut FaultOrigin::Instruction);
        if EXECUTION_CANCELLATION {
            assert!(matches!(result, Err(Fault::Cancelled)));
        } else {
            assert!(matches!(result, Err(Fault::StackOverflow)));
        }
    });
    assert_eq!(state(&vm.heap, owner), 0);
}
