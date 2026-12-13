use crate::vm::FaultOrigin;
use kagari_mir::passes::OptLevel;

use super::{
    Argument, CallFrame, CancellationToken, Execution, Fault, FunctionRef, GcError, GcHeap, Limits,
    Opcode, Scratch, StagedProgram, TypedRoot, Value, Vm, assert_idle, compile_with_level,
    function,
};

const URI: &str = "compact-kernel-mutations.kgr";
const SOURCE: &str = include_str!("../../../tests/fixtures/compact-kernel-mutations.kgr");

fn setup<const N: usize>(level: OptLevel, names: [&str; N]) -> (Vm, [FunctionRef; N]) {
    let product = compile_with_level(URI, SOURCE, level);
    let identities = names.map(|name| function(&product, name).1);
    let image = StagedProgram::link(product, &CancellationToken::default()).unwrap();
    let slots = identities.map(|identity| image.function_ref(&identity).unwrap());
    (Vm::dedicated(image.image, Limits::default()), slots)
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
                vm.active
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

            let mut foreign = Vm::dedicated(vm.active.clone(), Limits::default());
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

        let image = vm.active.clone();
        let repeat = image
            .function(words)
            .unwrap()
            .packed_instructions()
            .find(|site| site.opcode() == Opcode::ArrayRepeatRef)
            .unwrap();
        let dst = repeat.a();
        let mut scratch = Scratch::default();
        let mut execution = Execution {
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
    let image = vm.active.clone();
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
