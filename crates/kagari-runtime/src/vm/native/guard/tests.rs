use std::panic::{AssertUnwindSafe, catch_unwind};

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::word::ResultSlot;
use kagari_exec::{abi::native_call::EXECUTION_CANCELLATION, ids::FunctionRef};
use kagari_types::{
    callable::Signature,
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
};

use crate::{
    code::{
        Published,
        tests::{calling_product, i32_constant, verify},
    },
    error::RuntimeErrorKind,
    heap::{GcHeap, GcSlot},
    native::binding::{NativeInvoker, PreparedNativeCall, PreparedNativeResult},
    vm::{
        CallFrame, Execution, ExecutionError, Fault, FaultOrigin, RuntimeLimits, Value, Vm,
        call::ScriptCall, jit::check_failed_release,
    },
};

use super::{
    GuardOperation::{Exclusive, Leave, Probe},
    GuardOwner::Machine,
    GuardScope,
};

fn fixture(cancel: &CancellationToken, limits: RuntimeLimits) -> (Vm, FunctionRef, FunctionRef) {
    let program = calling_product(i32_constant(42), false);
    let helper = program.functions[1].identity.clone();
    let linked = Published::link(verify(program), cancel).unwrap();
    let helper = linked.function_ref(&helper).unwrap();
    let main = linked.revision.entry().unwrap();
    let mut vm = Vm::dedicated(linked.revision, limits);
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
                execution.image.code.body(caller.body).unwrap(),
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
fn slow_guard_uses_the_leaf_mark_and_restores_the_handoff_before_reporting_failure() {
    let cancel = CancellationToken::default();
    let (mut vm, main, _) = fixture(&cancel, RuntimeLimits::default());
    let declaration = DefinitionId::root(ModuleIdentity::new("kagari-alloc", ["buffer"]).unwrap())
        .and_then(|root| root.child(DefinitionKind::Struct, "Guard", 0))
        .unwrap();
    let mut linked = PreparedNativeCall {
        invoker: NativeInvoker::Guard(Probe),
        selected: Box::default(),
        signature: Signature {
            params: vec![Ty::structure(NominalTy {
                declaration,
                arguments: vec![],
                associated_types: Default::default(),
            })],
            result: Ty::builtin(BuiltinType::Unit),
        },
        argument_counts: [1, 0],
        payload_tags: Box::default(),
        result: PreparedNativeResult::Unit,
    };
    vm.with_execution([1, 1], &cancel, |execution| {
        execution.enter(main, &[]).unwrap();
        let owner = execution.heap.alloc_leaf(0, &[0]).unwrap();
        let mut slow = |execution: &mut Execution<'_>, operation, floor| {
            linked.invoker = NativeInvoker::Guard(operation);
            let frame = execution.scratch.frames[0];
            let handoff = execution.call_handoff(frame, [0, 0]);
            execution.scratch.refs.push(owner);
            let result =
                execution.call_linked_native_at(frame, ResultSlot::Unit, &linked, handoff, floor);
            assert!(execution.scratch.refs.is_empty());
            result.map(drop)
        };
        slow(execution, Probe, None).unwrap();
        assert!(!execution.scratch.frames[0].plain_caller_return());
        slow(execution, Leave, None).unwrap();
        let parent = execution.scratch.guard_mark();
        slow(execution, Probe, Some(parent)).unwrap();
        assert!(execution.scratch.frames[0].plain_caller_return());
        let child = execution.scratch.guard_mark();
        assert_conflict(slow(execution, Leave, Some(child)));
        assert_conflict(slow(execution, Leave, None));
        assert_eq!(state(execution.heap, owner), 1);
        execution
            .try_guard_at(owner, Leave, Machine, parent)
            .unwrap();
        execution
            .try_guard_at(owner, Probe, Machine, parent)
            .unwrap();
        slow(execution, Leave, Some(parent)).unwrap();
        assert_eq!(state(execution.heap, owner), 0);

        // Model cancellation after the entrance poll. It outranks a failed leave.
        cancel.cancel();
        let result = slow(execution, Leave, Some(parent));
        if EXECUTION_CANCELLATION {
            assert!(matches!(result, Err(Fault::Cancelled)));
        } else {
            assert_conflict(result);
        }
    });
}

#[test]
fn logical_scopes_bound_leave_compaction_and_tail_replacement_without_tagging_ingress() {
    let cancel = CancellationToken::default();
    let (mut vm, main, _) = fixture(&cancel, RuntimeLimits::default());
    vm.with_execution([0, 1], &cancel, |execution| {
        execution.enter(main, &[]).unwrap();
        let a = execution.heap.alloc_leaf(0, &[0]).unwrap();
        let b = execution.heap.alloc_leaf(0, &[0]).unwrap();
        let c = execution.heap.alloc_leaf(0, &[0]).unwrap();
        let base = execution.heap.scoped_base();
        let parent = execution.scratch.guard_mark();
        execution.guard_at(a, Probe, Machine, parent).unwrap();
        execution.guard_at(b, Exclusive, Machine, parent).unwrap();
        assert!(execution.scratch.frames[0].plain_caller_return());
        assert_conflict(execution.guard_operation(a, Leave));

        let child = execution.scratch.guard_mark();
        assert!(execution.try_guard_at(a, Leave, Machine, child).is_none());
        assert_conflict(execution.guard_at(a, Leave, Machine, child));
        assert_eq!(child, execution.scratch.guard_mark());
        execution.guard_at(a, Probe, Machine, child).unwrap();
        execution.guard_at(c, Exclusive, Machine, child).unwrap();
        execution.guard_at(a, Probe, Machine, child).unwrap();
        assert_conflict(execution.guard_at(b, Leave, Machine, child));
        execution.guard_at(a, Leave, Machine, child).unwrap();
        assert_eq!(state(execution.heap, a), 2);
        execution.try_guard_at(a, Leave, Machine, child).unwrap();
        assert_eq!(state(execution.heap, a), 1);
        assert_conflict(execution.guard_at(a, Leave, Machine, child));
        assert_eq!(execution.heap.scoped_base(), base + 3);
        assert_eq!(
            [0, 1, 2].map(|i| execution.heap.scoped_slot(base + i)),
            [a, b, c]
        );

        // A tail replacement reuses the same physical frame and entry mark.
        execution.release_guards_to(child);
        assert_eq!(state(execution.heap, c), 0);
        assert_eq!(state(execution.heap, b), u64::MAX);
        assert_eq!(execution.scratch.guard_mark(), child);
        assert_conflict(execution.guard_at(a, Leave, Machine, child));
        execution
            .try_guard_at(c, Exclusive, Machine, child)
            .unwrap();
        execution.release_guards_to(child);
        execution.release_guards_to(parent);
        assert_eq!(execution.heap.scoped_base(), base);
        assert_eq!([a, b, c].map(|slot| state(execution.heap, slot)), [0; 3]);
    });
}

#[test]
fn temporary_above_a_guard_blocks_edits_until_the_nested_drive_exits() {
    let cancel = CancellationToken::default();
    let (mut vm, main, helper) = fixture(&cancel, RuntimeLimits::default());
    vm.with_execution([0, 1], &cancel, |execution| {
        execution.enter(main, &[]).unwrap();
        let owner = execution.heap.alloc_leaf(0, &[0]).unwrap();
        let result = execution.heap.alloc_leaf(0, &[42]).unwrap();
        execution.guard_operation(owner, Probe).unwrap();
        let machine = execution.scratch.guard_mark();
        execution.guard_at(owner, Probe, Machine, machine).unwrap();
        let drive = execution.scratch.guard_mark();
        execution.with_temp_roots(|execution| {
            let temp = execution.heap.scoped_reserve(1).unwrap();
            // SAFETY: this freshly allocated object is live in the same heap.
            unsafe { execution.heap.scoped_set(temp, result) };
            check_failed_release(execution, machine);
            for operation in [Leave, Probe] {
                assert!(matches!(
                    execution.guard_at(owner, operation, Machine, machine),
                    Err(Fault::InvalidEntry)
                ));
            }
            assert_eq!(execution.scratch.guard_mark(), drive);
            assert_eq!(state(execution.heap, owner), 2);
            execution
                .with_native_suffix(|execution| {
                    assert_eq!(execution.scratch.guard_floor, drive);
                    assert!(
                        execution
                            .try_guard_at(owner, Probe, Machine, drive)
                            .is_none()
                    );
                    enter_callback(execution, helper)?;
                    assert!(matches!(
                        execution.guard_at(owner, Leave, Machine, machine),
                        Err(Fault::InvalidEntry)
                    ));
                    assert_conflict(execution.guard_at(owner, Leave, Machine, drive));
                    execution.guard_at(owner, Probe, Machine, drive)?;
                    execution.release_guards_to(machine);
                    assert_eq!(execution.scratch.guard_mark(), drive);
                    execution.guard_operation(owner, Probe)
                })
                .unwrap();
            assert_eq!(execution.heap.scoped_base(), temp + 1);
            assert_eq!(execution.heap.scoped_slot(temp), result);
            assert_eq!(state(execution.heap, owner), 2);
        });
        execution.release_guards_to(machine);
        assert_eq!(state(execution.heap, owner), 1);
        assert!(!execution.scratch.frames[0].plain_caller_return());
        execution.guard_operation(owner, Leave).unwrap();
        assert!(execution.scratch.frames[0].plain_caller_return());
    });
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
                    let mark = execution.scratch.guard_mark();
                    execution.guard_at(outer, Probe, Machine, mark)?;
                    execution.guard_at(inner, Exclusive, Machine, mark)?;
                    panic!("provider unwound")
                })
            }));
            assert_eq!(
                panic.unwrap_err().downcast_ref::<&str>(),
                Some(&"provider unwound")
            );
            assert_eq!(execution.heap.scoped_base(), reserved + 1);
            assert_eq!(state(execution.heap, outer), 1);
            assert_eq!(state(execution.heap, inner), 0);
        });
        execution.guard_operation(outer, Leave).unwrap();
        execution.guard_operation(outer, Exclusive).unwrap();
    });
    assert_eq!(vm.heap.scoped_base(), base);
    assert_eq!(state(&vm.heap, outer), 0);
}

#[test]
fn cancelled_reentry_restores_only_its_machine_suffix_before_root_teardown() {
    let cancel = CancellationToken::default();
    let (mut vm, main, helper) = fixture(&cancel, RuntimeLimits::default());
    let owner = vm.heap.alloc_leaf(0, &[0]).unwrap();
    let base = vm.heap.scoped_base();
    vm.with_execution([0, 1], &cancel, |execution| {
        execution.enter(main, &[]).unwrap();
        let parent = execution.scratch.guard_mark();
        execution.guard_at(owner, Probe, Machine, parent).unwrap();
        let result = execution.with_native_suffix(|execution| {
            enter_callback(execution, helper)?;
            let child = execution.scratch.guard_mark();
            execution.guard_at(owner, Probe, Machine, child)?;
            execution.guard_at(owner, Probe, Machine, child)?;
            assert_eq!(state(execution.heap, owner), 3);
            cancel.cancel();
            execution.check_cancel()
        });
        if EXECUTION_CANCELLATION {
            assert!(matches!(result, Err(Fault::Cancelled)));
        } else {
            result.unwrap();
        }
        assert_eq!(state(execution.heap, owner), 1);
        assert_eq!(execution.heap.scoped_base(), base + 1);
        assert_eq!(execution.scratch.guard_floor, parent);
    });
    assert_eq!(state(&vm.heap, owner), 0);
    assert_eq!(vm.heap.scoped_base(), base);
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
        let mark = execution.scratch.guard_mark();
        assert!(
            execution
                .try_guard_at(owner, Probe, Machine, mark)
                .is_none()
        );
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
                .restart_self_tail(frame, body, frame.body, 0, false)
                .is_none()
        );
        assert!(matches!(
            execution.await_value(
                frame,
                execution.image.code.body(frame.body).unwrap(),
                0,
                ResultSlot::Unit
            ),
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
