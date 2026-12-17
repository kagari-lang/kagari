use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    native::jit::{CallPolicy, project},
    program::{CompactProgram, ConstantOperand, TypedConstant},
    word::{Opcode, Operands, ResultSlot},
};
use kagari_exec::{
    abi::{native_call::JIT_STATUS_OK, representation::SlotType},
    ids::FunctionRef,
    jit::PollSite,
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
        call::ScriptCall,
        jit::{Reply, invoke_effect_for_test, invoke_poll_for_test},
        native::guard::GuardOperation::{Leave, Probe},
        tests::{assert_idle, interpolation::root_string, parameter},
    },
};

const CALLER: usize = 0;
const REPEAT: usize = 1;
const OUTER: usize = 2;
const COUNT: u64 = 3;

fn fixture() -> (CompactProgram, [u32; 2], usize) {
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
    let outer = add_body(&mut program, "outer", array.clone());
    for body in [caller, repeat, outer] {
        parameter(&mut program, body, "value", &string);
        parameter(&mut program, body, "count", &count_ty);
        program.functions[body]
            .refs
            .push(SlotType::Value(array.clone()));
    }
    // The outer root window is wider than both descendants. Its scalar
    // window is narrower. The two calls have distinct word PCs.
    let sites = [
        (outer, caller, [6, 1], [2, 1]),
        (caller, repeat, [2, 2], [3, 2]),
    ]
    .map(|(index, target, outgoing, [ref_base, scalar_base])| {
        let body = &mut program.functions[index];
        [body.max_out_refs, body.max_out_scalars] = outgoing;
        emit(
            body,
            Opcode::MoveToOutRef,
            Operands::Ab { a: ref_base, b: 0 },
        );
        emit(
            body,
            Opcode::MoveToOutScalar,
            Operands::Ab {
                a: scalar_base,
                b: 0,
            },
        );
        emit(
            body,
            Opcode::LoadString,
            Operands::Index { reg: 0, index: 0 },
        );
        if index == caller {
            // A staged root preceding the actual user window must die at handoff.
            emit(body, Opcode::MoveToOutRef, Operands::Ab { a: 2, b: 0 });
        }
        let pc = body.words.len() as u32;
        emit(
            body,
            Opcode::CallDirect,
            Operands::CallDirect {
                ref_base,
                scalar_base,
                result: ResultSlot::Ref(1),
                target: target as u32,
            },
        );
        // The same replacement is live only in the middle frame.
        // Both original call sites must use their own continuation.
        if index == caller {
            emit(body, Opcode::MoveToOutRef, Operands::Ab { a: 2, b: 0 });
        }
        emit(body, Opcode::ReturnRef, Operands::A { a: 1 });
        pc
    });

    let repeat = &mut program.functions[repeat];
    repeat.scalars.push(SlotType::Value(count_ty));
    // ArrayRepeatRef consumes no outgoing slots. A partially assembled
    // argument at a nonzero offset must survive a collecting effect.
    repeat.max_out_scalars = 39;
    emit(
        repeat,
        Opcode::MoveToOutScalar,
        Operands::Ab { a: 40, b: 0 },
    );
    let effect_pc = repeat.words.len();
    emit(
        repeat,
        Opcode::ArrayRepeatRef,
        Operands::Abc { a: 1, b: 0, c: 0 },
    );
    emit(repeat, Opcode::ReturnRef, Operands::A { a: 1 });
    (program, sites, effect_pc)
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
    let (program, sites @ [outer_pc, call_pc], effect_pc) = fixture();
    assert_ne!(outer_pc, call_pc);
    let verified = verify(program);
    let [outer_ref, caller_ref, repeat_ref] = [OUTER, CALLER, REPEAT].map(FunctionRef::new);
    for body in [outer_ref, caller_ref, repeat_ref] {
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
    let null = GcSlot::NULL;
    let input = root_string(&mut vm, "pending 🦀");
    let input_slot = vm.heap.root_slot(&input.root).unwrap();
    vm.with_execution([8, 2], &cancel, |execution| {
        execution
            .enter(outer_ref, &[Argument::Ref(&input), Argument::Scalar(COUNT)])
            .unwrap();
        drop(input);
        let replacement = execution.image.function(outer_ref).unwrap().literal_slot(0);
        let scratch = &mut execution.scratch;
        scratch
            .reserve_chain([8, 44], 3, 0, execution.limits)
            .unwrap();
        // Simulate two admitted native children. Only the innermost
        // argument still roots the string. The effect reads one scalar
        // staged at offset 1 and published at offset 3. The unrelated
        // outgoing argument at child slot 40 is not a helper input.
        assert_eq!([scratch.refs.len(), scratch.scalars.len()], [8, 2]);
        scratch.refs[0] = replacement;
        scratch.refs[2] = replacement;
        scratch.refs[4] = replacement;
        scratch.refs[5] = input_slot;

        // Open a scope in the pending middle frame. Its nested child
        // cannot release it, even though neither frame is published yet.
        scratch.reserve_guard(execution.limits.bytes).unwrap();
        let scope = execution.heap.scoped_reserve(1).unwrap();
        execution.heap.scoped_truncate(scope);
        let owner = execution.heap.alloc_leaf(0, &[0]).unwrap();
        execution.try_guard_leaf(owner, Probe, 1).unwrap();
        assert!(execution.try_guard_leaf(owner, Leave, 2).is_none());
        make_collection_due(execution.heap);
        let before = execution.heap.live_bytes();
        // SAFETY: the pending root windows and the one initialized
        // scalar match the verified collecting operation.
        let status =
            unsafe { invoke_effect_for_test(execution, effect_pc, Some((&sites, 5)), (0, COUNT)) };
        assert_eq!(status, JIT_STATUS_OK);
        assert!(execution.heap.live_bytes() < before);
        let [outer, caller, repeat] = execution.scratch.frames.as_slice() else {
            panic!("expected both pending calls to be published");
        };
        let (outer, caller, repeat) = (*outer, *caller, *repeat);
        assert_eq!(execution.body(outer).word_pc(outer.pc), outer_pc as usize);
        assert_eq!(execution.body(caller).word_pc(caller.pc), call_pc as usize);
        assert_eq!((caller.ref_base, caller.scalar_base), (2, 1));
        assert_eq!((repeat.ref_base, repeat.scalar_base), (5, 3));
        let array = execution.scratch.refs[6];
        assert_eq!(
            execution.scratch.refs,
            [null, null, replacement, null, null, input_slot, array]
        );
        let scalars = &execution.scratch.scalars;
        assert_eq!(&scalars[..4], [COUNT, COUNT, 0, COUNT]);
        assert_eq!(&scalars[4..], [0; 40]);
        // SAFETY: the materialized child roots the allocated array.
        assert_eq!(
            unsafe { execution.heap.refs(array) }.unwrap(),
            [input_slot; COUNT as usize]
        );
        execution
            .return_to_caller(repeat, Returned::Ref(array))
            .unwrap();
        let resumed = *execution.scratch.frames.last().unwrap();
        assert_eq!(
            execution.scratch.refs,
            [null, null, replacement, array, null, null]
        );
        assert_eq!(execution.heap.scoped_base(), scope + 1);
        assert_eq!(execution.heap.scoped_slot(scope), owner);
        execution
            .return_to_caller(resumed, Returned::Ref(array))
            .unwrap();
        assert_eq!(execution.heap.scoped_base(), scope);
        // SAFETY: no collection since the last live Guard root was dropped.
        assert_eq!(unsafe { execution.heap.scalars(owner) }.unwrap(), [0]);
        assert_eq!(
            execution.scratch.refs,
            [null, array, null, null, null, null, null, null]
        );
        assert_eq!(execution.scratch.scalars[..], [COUNT, COUNT]);
    });

    let input = root_string(&mut vm, "dynamic 🦀");
    let input_slot = vm.heap.root_slot(&input.root).unwrap();
    vm.with_execution([4, 3], &cancel, |execution| {
        execution
            .enter(
                caller_ref,
                &[Argument::Ref(&input), Argument::Scalar(COUNT)],
            )
            .unwrap();
        drop(input);

        // Exercise ordinary admission with an independently rooted input.
        let image = execution.image;
        let body = image.function(caller_ref).unwrap();
        let replacement = body.literal_slot(0);
        execution.scratch.refs[0] = replacement;
        execution.scratch.refs[2] = replacement;
        execution.scratch.refs[3] = input_slot;
        execution.scratch.scalars[2] = COUNT;
        let caller = execution.scratch.frames.last_mut().unwrap();
        caller.pc = body.exec_pc(call_pc as usize);
        let caller = *caller;
        let call = body.instruction(call_pc as usize);
        execution
            .admit_script_call(
                execution.call_handoff(caller, [call.a(), call.b()]),
                ScriptCall::direct(image, repeat_ref).unwrap(),
                ResultSlot::Ref(1),
                false,
            )
            .unwrap();
        let [caller, callee] = execution.scratch.frames.as_slice() else {
            panic!("expected the suspended caller and admitted callee");
        };
        let (caller, callee) = (*caller, *callee);
        let callee_body = execution.body(callee);
        let callee_word = effect_pc;
        let callee_return = callee_body.instruction(callee_word).next_pc(callee_word);
        let caller_body = execution.body(caller);
        let return_pc = call.next_pc(call_pc as usize);
        let replacement = caller_body.literal_slot(0);
        assert_eq!((callee.ref_base, callee.scalar_base), (3, 2));
        assert_eq!(
            execution.scratch.refs,
            [replacement, null, null, input_slot, null]
        );
        assert_eq!(execution.scratch.scalars.len(), 43);
        execution.scratch.scalars[42] = COUNT;
        assert_eq!(execution.scratch.scalars[2], COUNT);

        // Native staging has published the count at the callee base. The
        // String has no external root and lives in the extended window.
        make_collection_due(execution.heap);
        let before_effect = execution.heap.live_bytes();
        // SAFETY: the admitted RepeatRef site reads the protected value and
        // the callee holds its canonical u64 count in scalar local zero.
        let status = unsafe { invoke_effect_for_test(execution, callee_word, None, (0, COUNT)) };
        assert_eq!(status, JIT_STATUS_OK);
        assert_eq!(execution.scratch.scalars[42], COUNT);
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
        let Reply::Value(returned) = execution
            .return_from_jit(body, callee_return, [0; 4])
            .unwrap()
        else {
            panic!("expected a canonical result")
        };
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
        assert!(matches!(
            execution.return_to_caller(completed, returned).unwrap(),
            Returned::Ref(slot) if slot == array
        ));
        let resumed = *execution.scratch.frames.last().unwrap();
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
