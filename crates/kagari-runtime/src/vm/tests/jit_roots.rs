use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    native::jit::{CallPolicy, project},
    program::{CompactProgram, ConstantOperand, SlotType, TypedConstant},
    word::{Opcode, Operands, ResultSlot},
};
use kagari_exec::{
    abi::native_call::JIT_STATUS_OK,
    ids::FunctionRef,
    jit::{JitBanks, JitLink, PollSite},
};
use kagari_types::{scalar::BuiltinType, ty::Ty};

use crate::{
    code::{
        StagedProgram,
        tests::{add_body, emit, empty_product, verify},
    },
    heap::{GcHeap, GcSlot},
    vm::{
        Argument, Returned, RuntimeLimits, Vm,
        jit::{invoke_effect_for_test, invoke_poll_for_test},
        tests::{assert_idle, interpolation::root_string, parameter},
    },
};

const CALLER: usize = 0;
const REPEAT: usize = 1;
const COUNT: u64 = 3;

fn fixture() -> CompactProgram {
    let mut program = empty_product("jit-root-window");
    program.modules[0].constants.push(TypedConstant {
        ty: BuiltinType::String,
        value: ConstantOperand::Str("overwritten".into()),
    });
    let string = Ty::builtin(BuiltinType::String);
    let array = Ty::array(Box::new(string.clone()));
    let count_ty = Ty::builtin(BuiltinType::U64);
    let caller = add_body(&mut program, "caller", array.clone());
    let repeat = add_body(&mut program, "repeat", array.clone());
    for body in [caller, repeat] {
        parameter(&mut program, body, "value", &string);
        parameter(&mut program, body, "count", &count_ty);
        program.functions[body]
            .refs
            .push(SlotType::Value(array.clone()));
    }
    let caller = &mut program.functions[caller];
    caller.max_out_refs = 2;
    caller.max_out_scalars = 2;
    emit(caller, Opcode::MoveToOutRef, Operands::Ab { a: 3, b: 0 });
    emit(caller, Opcode::MoveToOutScalar, Operands::Ab { a: 2, b: 0 });
    // Leave the dynamic string rooted only in the nonfirst outgoing slot.
    emit(
        caller,
        Opcode::LoadString,
        Operands::Index { reg: 0, index: 0 },
    );
    emit(
        caller,
        Opcode::CallDirect,
        Operands::CallDirect {
            ref_base: 3,
            scalar_base: 2,
            result: ResultSlot::Ref(1),
            target: REPEAT as u32,
        },
    );
    emit(caller, Opcode::ReturnRef, Operands::A { a: 1 });

    let repeat = &mut program.functions[repeat];
    repeat.scalars.push(SlotType::Value(count_ty));
    emit(
        repeat,
        Opcode::ArrayRepeatRef,
        Operands::Abc { a: 1, b: 0, c: 0 },
    );
    emit(repeat, Opcode::ReturnRef, Operands::A { a: 1 });
    program
}

fn make_collection_due(heap: &mut GcHeap) {
    heap.collect_after_next_allocation();
    // Larger than the small repeat result, so reclamation is visible even
    // when the helper also allocates in the same step.
    heap.alloc_leaf(0, &[0; 1024]).unwrap();
    assert!(heap.collection_due());
}

#[test]
fn jit_root_windows_survive_effect_and_internal_reference_return() {
    let cancel = CancellationToken::default();
    let verified = verify(fixture());
    let [caller_ref, repeat_ref] = [CALLER, REPEAT].map(FunctionRef::new);
    for body in [caller_ref, repeat_ref] {
        assert!(
            project(&verified, body, CallPolicy::Canonical, &cancel)
                .unwrap()
                .is_some()
        );
    }
    let staged = StagedProgram::link(verified, &cancel).unwrap();
    let mut vm = Vm::dedicated(staged.image, RuntimeLimits::default());
    let scoped_base = vm.heap.scoped_base();
    let baseline = vm.heap.live_bytes();
    let input = root_string(&mut vm, "dynamic 🦀");
    let input_slot = vm.heap.root_slot(&input.root).unwrap();
    vm.with_execution([4, 3], &cancel, |execution| {
        let null = GcSlot::NULL;
        execution
            .enter(
                caller_ref,
                &[Argument::Ref(&input), Argument::Scalar(COUNT)],
            )
            .unwrap();
        drop(input);

        // Stage the verified call's inputs and admit its callee directly.
        // No attempt is made to enter machine code or bypass its stack guard.
        let caller = *execution.scratch.frames.last().unwrap();
        let image = execution.image;
        let body = image.code.body(caller.body).unwrap();
        let call_pc = body
            .packed_instructions()
            .scan(body.word_pc(body.entry_pc) as u32, |pc, op| {
                let start = *pc;
                *pc = op.next_pc(*pc as usize) as u32;
                Some((start, op.opcode()))
            })
            .find_map(|(pc, opcode)| (opcode == Opcode::CallDirect).then_some(pc))
            .unwrap();
        let replacement = body.literal_slot(0);
        execution.scratch.refs[3] = input_slot;
        execution.scratch.scalars[2] = COUNT;
        execution.scratch.refs[0] = replacement;
        // Publish a pending frame at its first effect. The original
        // string is visible only through the shadow after replacement.
        execution
            .scratch
            .reserve(5, 4, false, execution.limits)
            .unwrap();
        let mut roots = [input_slot, null];
        let mut scalars = [COUNT, 0];
        let mut link = JitLink {
            previous: std::ptr::null_mut(),
            pc: call_pc as usize,
            roots: roots.as_mut_ptr().cast(),
            scalars: scalars.as_mut_ptr(),
        };
        let banks = JitBanks {
            pending: &mut link,
            roots: roots.as_mut_ptr().cast(),
            scalars: scalars.as_mut_ptr(),
        };
        make_collection_due(execution.heap);
        execution.scratch.refs[3] = replacement;
        let before = execution.heap.live_bytes();
        // SAFETY: the verified repeat has two slots in each bank and starts at word zero.
        let status = unsafe { invoke_effect_for_test(execution, 0, Some(banks)) };
        assert_eq!(status, JIT_STATUS_OK);
        assert!(execution.heap.live_bytes() < before);
        let array = execution.scratch.refs[4];
        // SAFETY: the materialized child roots the allocated array.
        assert_eq!(
            unsafe { execution.heap.refs(array) }.unwrap(),
            [input_slot; COUNT as usize]
        );
        let materialized = *execution.scratch.frames.last().unwrap();
        execution
            .return_to_caller(materialized, Returned::Ref(array))
            .unwrap();
        execution.scratch.refs[1] = null;
        execution.scratch.refs[3] = input_slot;
        execution.scratch.scalars[2] = COUNT;
        let caller = execution.scratch.frames.last_mut().unwrap();
        caller.pc = body.exec_pc(call_pc as usize);
        let caller = *caller;
        let body = image.code.body(caller.body).unwrap();
        let call = body.instruction(call_pc as usize);
        execution
            .call(
                caller,
                body,
                repeat_ref,
                [call.a(), call.b()],
                ResultSlot::Ref(1),
            )
            .unwrap();
        let [caller, callee] = execution.scratch.frames.as_slice() else {
            panic!("expected the suspended caller and admitted callee");
        };
        let (caller, callee) = (*caller, *callee);
        let callee_body = execution.body(callee);
        let callee_word = callee_body.word_pc(callee.pc);
        let callee_return = callee_body.instruction(callee_word).next_pc(callee_word);
        let caller_body = execution.body(caller);
        let return_pc = call.next_pc(call_pc as usize);
        let replacement = caller_body.literal_slot(0);
        assert_eq!((callee.ref_base, callee.scalar_base), (3, 2));
        assert_eq!(
            execution.scratch.refs,
            [replacement, null, null, input_slot, null]
        );
        assert_eq!(execution.scratch.scalars.len(), 4);
        assert_eq!(execution.scratch.scalars[2], COUNT);

        // Native staging has published the count at the callee base. The
        // String has no external root and lives in the extended window.
        make_collection_due(execution.heap);
        let before_effect = execution.heap.live_bytes();
        // SAFETY: the admitted RepeatRef site reads the protected value and
        // the callee holds its canonical u64 count in scalar local zero.
        let status = unsafe { invoke_effect_for_test(execution, callee_word, None) };
        assert_eq!(status, JIT_STATUS_OK);
        let retained_bytes = execution.heap.live_bytes();
        assert!(
            retained_bytes < before_effect,
            "effect did not reclaim garbage"
        );
        let array = execution.scratch.refs[4];
        assert!(!array.is_null());

        make_collection_due(execution.heap);
        let before_return = execution.heap.live_bytes();
        assert_eq!(
            invoke_poll_for_test(execution, PollSite::Instruction(callee_return)),
            JIT_STATUS_OK
        );
        assert_eq!(
            execution.heap.live_bytes(),
            before_return,
            "native cancellation helper must not collect"
        );
        let lease = execution.frame_lease(callee).clone();
        let body = lease.body(callee.body).unwrap();
        let returned = execution.return_from_jit(body, callee_return, 0).unwrap();
        assert!(matches!(returned, Returned::Ref(slot) if slot == array));
        assert!(
            execution.heap.collection_due(),
            "native return must not collect"
        );
        assert_eq!(execution.scratch.refs[4], array);
        assert_eq!(
            execution.heap.live_bytes(),
            before_return,
            "native return must leave collection to the next allocation"
        );
        let completed = *execution.scratch.frames.last().unwrap();
        assert_eq!(body.word_pc(completed.pc), callee_return);
        let resumed = execution.return_to_caller(completed, returned).unwrap();
        assert_eq!(execution.body(resumed).word_pc(resumed.pc), return_pc);
        assert_eq!(execution.scratch.frames.as_slice(), [resumed]);
        assert_eq!(execution.scratch.refs, [replacement, array, null, null]);
        assert_eq!(execution.scratch.scalars.len(), 3);
        assert_eq!(execution.scratch.scalars[0], COUNT);

        make_collection_due(execution.heap);
        execution.poll_tail([0, 0]).unwrap();
        assert_eq!(
            execution.heap.live_bytes(),
            retained_bytes,
            "allocation checkpoint lost the return or retained garbage"
        );
        execution.heap.alloc_leaf(0, &[]).unwrap();
        // SAFETY: the restored caller roots the array, whose elements trace
        // the original same-heap string; neither borrow crosses a safepoint.
        let elements = unsafe { execution.heap.refs(array) }.unwrap();
        assert_eq!(elements, [input_slot; COUNT as usize]);
        assert_eq!(
            unsafe { execution.heap.string(elements[0]) }.unwrap(),
            "dynamic 🦀"
        );
    });
    let scratch = vm.dedicated.as_deref().unwrap();
    assert_idle(scratch);
    assert_eq!(scratch.reentry_depth, 0);
    assert_eq!(vm.heap.scoped_base(), scoped_base);
    // SAFETY: there are no active frames or unregistered live roots.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    assert_eq!(vm.heap.live_bytes(), baseline);
}
