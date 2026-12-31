use crate::vm::FaultOrigin;
use kagari_mir::passes::OptLevel;
use kagari_types::{arithmetic::ArithmeticError, scalar::error::ScalarError};

use super::{
    Argument, CallFrame, CancellationToken, Execution, Fault, FunctionRef, GcError, GcHeap, GcSlot,
    Opcode, Published, RuntimeLimits, Scratch, TypedRoot, Value, Vm, assert_idle,
    compile_with_level, entry_bytes, function,
};

const URI: &str = "compact-kernel-mutations.kgr";
const SOURCE: &str = include_str!("../../../tests/fixtures/compact-kernel-mutations.kgr");

fn setup<const N: usize>(level: OptLevel, names: [&str; N]) -> (Vm, [FunctionRef; N]) {
    let product = compile_with_level(URI, SOURCE, level);
    let identities = names.map(|name| function(&product, name).1);
    let image = Published::link(product, &CancellationToken::default()).unwrap();
    let slots = identities.map(|identity| image.function_ref(&identity).unwrap());
    (
        Vm::dedicated(image.revision, RuntimeLimits::default()),
        slots,
    )
}

fn reference(vm: &mut Vm, function: FunctionRef, args: &[Argument<'_>]) -> TypedRoot {
    let Value::Ref(value) = vm
        .run(function, args, &CancellationToken::default())
        .unwrap()
    else {
        panic!("expected a rooted value")
    };
    value
}

fn field(vm: &mut Vm, function: FunctionRef, value: &TypedRoot) -> u64 {
    let Value::Scalar(bits) = vm
        .run(
            function,
            &[Argument::Ref(value)],
            &CancellationToken::default(),
        )
        .unwrap()
    else {
        panic!("expected a scalar field")
    };
    bits
}

#[test]
fn local_reads_keep_their_snapshots_when_a_later_argument_stores_the_local() {
    let cancel = CancellationToken::default();
    let mut moves = Vec::new();
    for level in [OptLevel::None, OptLevel::Release] {
        let (mut vm, [item, scalar, reference_snapshot]) =
            setup(level, ["item", "scalar_snapshot", "ref_snapshot"]);
        assert!(matches!(
            vm.run(scalar, &[Argument::Scalar(7)], &cancel),
            Ok(Value::Scalar(86))
        ));
        let first = reference(&mut vm, item, &[Argument::Scalar(7)]);
        let second = reference(&mut vm, item, &[Argument::Scalar(8)]);
        assert!(matches!(
            vm.run(
                reference_snapshot,
                &[Argument::Ref(&first), Argument::Ref(&second)],
                &cancel
            ),
            Ok(Value::Scalar(86))
        ));
        moves.push(
            [
                (scalar, Opcode::MoveScalar),
                (reference_snapshot, Opcode::MoveRef),
            ]
            .map(|(entry, opcode)| {
                vm.view
                    .revision
                    .function(entry)
                    .unwrap()
                    .packed_instructions()
                    .filter(|word| word.opcode() == opcode)
                    .count()
            }),
        );
    }
    for (plain, release) in moves[0].into_iter().zip(moves[1]) {
        assert!(release < plain, "stable reads can share local slots");
    }
}

#[test]
fn invalid_struct_store_reports_the_field_instruction_without_mutating_the_owner() {
    let (mut vm, [item, holder, replace, current]) =
        setup(OptLevel::Release, ["item", "holder", "replace", "current"]);
    let old = reference(&mut vm, item, &[Argument::Scalar(10)]);
    let next = reference(&mut vm, item, &[Argument::Scalar(20)]);
    let root = reference(&mut vm, holder, &[Argument::Ref(&old)]);
    let image = &vm.view.revision;
    let body = image.function(replace).unwrap();
    let mut execution = Execution {
        actor_data: &mut Default::default(),
        conversion_limits: Default::default(),
        native: None,
        observation: None,
        tasks: None,
        image,
        scratch: &mut Scratch::default(),
        heap: &mut vm.heap,
        statics: &mut vm.statics,
        limits: vm.limits,
        cancel: &CancellationToken::default(),
        host: None,
        #[cfg(feature = "debugger")]
        debugger: None,
        before_instruction: None,
    };
    execution
        .enter(replace, &[Argument::Ref(&root), Argument::Ref(&next)])
        .unwrap();
    // Corrupt only the receiver after typed entry, without an observer
    // publishing the instruction position on behalf of the dispatcher.
    execution.scratch.refs[0] = GcSlot::NULL;
    assert!(matches!(
        execution.run_loop(&mut FaultOrigin::Instruction),
        Err(Fault::InvalidAggregateLayout)
    ));
    let frame = execution.scratch.frames[0];
    assert_eq!(body.record(frame.pc).opcode(), Opcode::SetStructFieldRef);
    drop(execution);
    assert_eq!(field(&mut vm, current, &root), 10);
}

#[test]
fn compound_field_store_reads_and_updates_the_current_child_after_rhs() {
    let cancel = CancellationToken::default();
    for level in [OptLevel::None, OptLevel::Release] {
        let (mut vm, [item, holder, compound, current, saved, inspect, replace]) = setup(
            level,
            [
                "item", "holder", "compound", "current", "saved", "inspect", "replace",
            ],
        );
        let max = i32::MAX as u64;
        for (replacement, expected) in [(100, 102), (max, max)] {
            let old = reference(&mut vm, item, &[Argument::Scalar(10)]);
            let next = reference(&mut vm, item, &[Argument::Scalar(replacement)]);
            let root = reference(&mut vm, holder, &[Argument::Ref(&old)]);
            let result = vm.run(
                compound,
                &[Argument::Ref(&root), Argument::Ref(&next)],
                &cancel,
            );
            if replacement == max {
                assert!(matches!(result, Err(error) if matches!(error.fault, Fault::Overflow)));
            } else {
                assert!(matches!(result.unwrap(), Value::Scalar(102)));
            }
            // Read through the path after the RHS replaces current. An
            // overflow must leave the replacement installed but unmodified.
            assert_eq!(field(&mut vm, current, &root), expected);
            assert_eq!(field(&mut vm, saved, &root), 10);
            assert_eq!(field(&mut vm, inspect, &next), 130);
            drop(next);
            // SAFETY: the VM is idle. The new child is rooted only by the store.
            unsafe { vm.heap.collect(&[]) }.unwrap();
            assert_eq!(field(&mut vm, current, &root), expected);

            let mut foreign = Vm::dedicated(vm.view.revision.clone(), RuntimeLimits::default());
            let foreign_item = reference(&mut foreign, item, &[Argument::Scalar(200)]);
            let Err(error) = vm.run(
                replace,
                &[Argument::Ref(&root), Argument::Ref(&foreign_item)],
                &cancel,
            ) else {
                panic!("same type is not same-heap ownership")
            };
            assert!(matches!(error.fault, Fault::Heap(GcError::InvalidSlot)));
            assert!(error.location.is_none());
            assert_eq!(field(&mut vm, current, &root), expected);
        }
    }
}

#[test]
fn authored_repeats_preserve_element_evaluation_and_both_typed_tails() {
    let cancel = CancellationToken::default();
    for level in [OptLevel::None, OptLevel::Release] {
        let (mut vm, [item, count, numbers, words]) =
            setup(level, ["item", "count", "repeat_numbers", "repeat_words"]);
        for length in [0, 3, 1025] {
            let log = reference(&mut vm, item, &[Argument::Scalar(0)]);
            let array = reference(
                &mut vm,
                numbers,
                &[Argument::Ref(&log), Argument::Scalar(length)],
            );
            assert_eq!(
                field(&mut vm, count, &log),
                12,
                "element then count, once apiece"
            );
            let slot = vm.heap.root_slot(&array.root).unwrap();
            // SAFETY: the completed scalar array is live in its external root.
            unsafe {
                assert_eq!(vm.heap.array_len(slot).unwrap(), length as usize);
                for index in 0..length as usize {
                    assert_eq!(vm.heap.array_scalar(slot, index).unwrap(), -7_i64 as u64);
                }
            }
        }

        let image = vm.view.revision.clone();
        let repeat = image
            .function(words)
            .unwrap()
            .packed_instructions()
            .find(|site| site.opcode() == Opcode::ArrayRepeatRef)
            .unwrap();
        let dst = repeat.a();
        let mut scratch = Scratch::default();
        let mut execution = Execution {
            actor_data: &mut Default::default(),
            conversion_limits: Default::default(),
            native: None,
            observation: None,
            tasks: None,
            image: &image,
            scratch: &mut scratch,
            heap: &mut vm.heap,
            statics: &mut vm.statics,
            limits: vm.limits,
            cancel: &cancel,
            host: None,
            #[cfg(feature = "debugger")]
            debugger: None,
            before_instruction: None,
        };
        execution
            .enter(words, &[Argument::Scalar(1025), Argument::Scalar(512)])
            .unwrap();
        assert!(matches!(
            execution.run_loop(&mut FaultOrigin::Instruction),
            Ok(Value::Unit)
        ));
        let slot = execution.scratch.refs[dst as usize];
        // SAFETY: this verified frame still owns the array and all its live edges.
        unsafe {
            let actual = execution.heap.refs(slot).unwrap();
            assert_eq!(actual.len(), 1025);
            for (index, &part) in actual.iter().enumerate() {
                assert_eq!(
                    execution.heap.string(part).unwrap(),
                    if index == 512 { "changed" } else { "κ🦀" }
                );
            }
        }
        drop(execution);
        assert_idle(&scratch);
    }
}

#[test]
fn repeat_length_and_allocation_failure_do_not_publish_a_destination() {
    let cancel = CancellationToken::default();
    let (mut vm, [item, count, numbers]) =
        setup(OptLevel::Release, ["item", "count", "repeat_numbers"]);
    let image = vm.view.revision.clone();
    for fail_allocation in [false, true] {
        let log = reference(&mut vm, item, &[Argument::Scalar(0)]);
        let length = if fail_allocation {
            1025
        } else {
            u64::from(u32::MAX) + 1
        };
        let mut before = None;
        let mut inject = |heap: &mut GcHeap, scratch: &mut Scratch, _: CallFrame, opcode| {
            if opcode == Opcode::ArrayRepeatScalar {
                assert!(before.replace(scratch.refs.clone()).is_none());
                if fail_allocation {
                    heap.fail_object_allocation = true;
                }
            }
        };
        let mut scratch = Scratch::default();
        let mut execution = Execution {
            actor_data: &mut Default::default(),
            conversion_limits: Default::default(),
            native: None,
            observation: None,
            tasks: None,
            image: &image,
            scratch: &mut scratch,
            heap: &mut vm.heap,
            statics: &mut vm.statics,
            limits: vm.limits,
            cancel: &cancel,
            host: None,
            #[cfg(feature = "debugger")]
            debugger: None,
            before_instruction: Some(&mut inject),
        };
        execution
            .enter(numbers, &[Argument::Ref(&log), Argument::Scalar(length)])
            .unwrap();
        let Err(fault) = execution.run_loop(&mut FaultOrigin::Instruction) else {
            panic!("bad repeat must fail")
        };
        assert!(matches!(
            (fail_allocation, fault),
            (false, Fault::ArrayTooLong) | (true, Fault::Heap(GcError::AllocationFailure))
        ));
        let after = execution.scratch.refs.clone();
        drop(execution);
        assert_eq!(before.unwrap(), after);
        assert_idle(&scratch);
        assert_eq!(
            field(&mut vm, count, &log),
            12,
            "operand effects are already committed"
        );
    }
}

#[test]
fn a_failed_calculation_precedes_the_alias_write_and_a_reread_observes_it() {
    let cancel = CancellationToken::default();
    let (mut vm, [item, count, divide, reread]) =
        setup(OptLevel::Release, ["item", "count", "divide", "reread"]);
    let log = reference(&mut vm, item, &[Argument::Scalar(7)]);
    let args = |divisor| [Argument::Ref(&log), Argument::Scalar(divisor)];

    // The nested division must finish before the caller reads the field again.
    let Err(error) = vm.run(reread, &args(0), &cancel) else {
        panic!("expected division by zero")
    };
    assert!(matches!(
        error.fault,
        Fault::Numeric(ScalarError::Arithmetic(ArithmeticError::DivisionByZero))
    ));
    assert_eq!(
        error.location.unwrap().body,
        vm.view.revision.body_index(divide).unwrap()
    );
    assert_eq!(field(&mut vm, count, &log), 7);

    let Value::Scalar(total) = vm.run(reread, &args(3), &cancel).unwrap() else {
        panic!("expected score")
    };
    assert_eq!(total, 7 + 7 + 71 + 30 - 7);
    assert_eq!(field(&mut vm, count, &log), 71);

    vm.start_backend_observation();
    let Value::Scalar(total) = vm.run(reread, &args(3), &cancel).unwrap() else {
        panic!("expected observed score")
    };
    assert_eq!(total, 71 + 71 + 711 + 30 - 7);
    assert_eq!(vm.take_backend_observation().unwrap().interpreted, 4);
    assert_idle(vm.dedicated.as_ref().unwrap());
}

#[test]
fn conditional_call_checks_storage_after_the_store_and_reports_the_failing_leaf() {
    let cancel = CancellationToken::default();
    let product = compile_with_level(URI, SOURCE, OptLevel::Release);
    let [item, count, calculate, divide, increment, next] = [
        "item",
        "count",
        "calculate",
        "divide",
        "increment",
        "next_value",
    ]
    .map(|name| function(&product, name));
    let pc = |entry, opcode| {
        product
            .instructions(entry)
            .unwrap()
            .iter()
            .find(|op| op.opcode == opcode)
            .unwrap()
            .start_pc
    };
    let call_pc = pc(calculate.0, Opcode::CallDirect);
    let nested_pc = pc(next.0, Opcode::CallDirect);
    let add_pc = pc(increment.0, Opcode::AddI32Imm);
    let divide_pc = pc(divide.0, Opcode::NumericBinary);
    let image = Published::link(product, &cancel).unwrap();
    let [item, count, calculate, divide, increment, next] =
        [item, count, calculate, divide, increment, next]
            .map(|(_, id)| image.function_ref(&id).unwrap());
    let mut vm = Vm::dedicated(image.revision, RuntimeLimits::default());
    let log = reference(&mut vm, item, &[Argument::Scalar(0)]);
    let args = |x, take| {
        [
            Argument::Ref(&log),
            Argument::Scalar(x),
            Argument::Scalar(take),
        ]
    };

    let caller = entry_bytes(&vm.view.revision, calculate);
    let outer = vm.view.revision.function(calculate).unwrap();
    let middle = vm.view.revision.function(next).unwrap();
    let end = outer.instruction(call_pc).b() as usize + middle.bank_extents[1];
    let nested = caller
        + size_of::<CallFrame>()
        + end.saturating_sub(outer.bank_extents[1]) * size_of::<u64>();
    let full = RuntimeLimits::default().max_stack_bytes;

    assert!(matches!(
        vm.run(calculate, &args(1, 1), &cancel),
        Ok(Value::Scalar(5))
    ));
    vm.limits.max_stack_bytes = caller;
    assert!(matches!(
        vm.run(calculate, &args(0, 0), &cancel),
        Ok(Value::Scalar(u64::MAX))
    ));
    assert_eq!(field(&mut vm, count, &log), 2);

    let max = i32::MAX as u64;
    for (bytes, x, target, pc, expression, committed) in [
        (caller, 1, calculate, call_pc, "next_value(x)", 3),
        (caller, max, calculate, call_pc, "next_value(x)", 4),
        (nested, 1, next, nested_pc, "increment(x)", 5),
        (nested, max, next, nested_pc, "increment(x)", 6),
        (full, max, increment, add_pc, "x + 1", 7),
        (full, u64::MAX, divide, divide_pc, "x / y", 8),
    ] {
        // Observation reports only admitted frames, even on a failed call.
        vm.limits.max_stack_bytes = bytes;
        if x == 1 {
            vm.start_backend_observation();
        }
        let Err(error) = vm.run(calculate, &args(x, 1), &cancel) else {
            panic!("the taken branch must fail with {bytes} bytes");
        };
        if x == 1 {
            let seen = vm.take_backend_observation().unwrap();
            assert_eq!(seen.interpreted, if target == calculate { 1 } else { 2 });
        }
        let expected = if bytes != full {
            matches!(error.fault, Fault::StackOverflow)
        } else if target == increment {
            matches!(error.fault, Fault::Overflow)
        } else {
            matches!(
                error.fault,
                Fault::Numeric(ScalarError::Arithmetic(ArithmeticError::DivisionByZero))
            )
        };
        assert!(expected, "{error:?}");
        let location = error.location.unwrap();
        assert_eq!(location.body, vm.view.revision.body_index(target).unwrap());
        assert_eq!(location.pc, pc);
        let span = location.source.unwrap().span;
        assert_eq!(&SOURCE[span.start as usize..span.end as usize], expression);
        assert_idle(vm.dedicated.as_ref().unwrap());
        assert_eq!(field(&mut vm, count, &log), committed);
    }
}

#[test]
fn terminal_store_commits_only_after_admission_and_survives_a_later_fault() {
    let cancel = CancellationToken::default();
    let (mut vm, [item, count, inspect, write]) = setup(
        OptLevel::Release,
        ["item", "count", "inspect", "write_then_increment"],
    );
    let target = reference(&mut vm, item, &[Argument::Scalar(0)]);
    let args = |x| [Argument::Ref(&target), Argument::Scalar(x)];
    assert!(matches!(
        vm.run(write, &args(7), &cancel),
        Ok(Value::Scalar(8))
    ));
    assert_eq!(field(&mut vm, inspect, &target), 130);
    vm.limits.max_stack_bytes = entry_bytes(&vm.view.revision, write);
    vm.start_backend_observation();
    let Err(denied) = vm.run(write, &args(9), &cancel) else {
        panic!("the setter requires storage for another frame")
    };
    assert_eq!(vm.take_backend_observation().unwrap().interpreted, 1);
    assert!(matches!(denied.fault, Fault::StackOverflow));
    let span = denied.location.unwrap().source.unwrap().span;
    assert_eq!(
        &SOURCE[span.start as usize..span.end as usize],
        "assign(target, value)"
    );
    assert_idle(vm.dedicated.as_ref().unwrap());
    vm.limits = RuntimeLimits::default();
    assert_eq!(field(&mut vm, count, &target), 7);

    let Err(failed) = vm.run(write, &args(i32::MAX as u64), &cancel) else {
        panic!("the increment must overflow")
    };
    assert!(matches!(failed.fault, Fault::Overflow));
    assert_idle(vm.dedicated.as_ref().unwrap());
    assert_eq!(field(&mut vm, count, &target), i32::MAX as u64);
    // The second call saw the new value and ran the suffix exactly once.
    assert_eq!(field(&mut vm, inspect, &target), 131);
    assert!(matches!(
        vm.run(write, &args(7), &cancel),
        Ok(Value::Scalar(8))
    ));
    assert_eq!(field(&mut vm, inspect, &target), 131);
}
