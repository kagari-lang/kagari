use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    verify::groups::Action,
    word::{Opcode, Operands, ResultSlot},
};
use kagari_exec::{abi::representation::SlotType, ids::FunctionRef};
use kagari_types::{scalar::BuiltinType, ty::Ty};

use super::{assert_vm_idle, function};
use crate::{
    code::tests::{add_body, emit, empty_product, projection::link_projected, verify},
    heap::GcSlot,
    vm::{
        Fault, Returned, RuntimeLimits, Value, Vm,
        call::{Reply, ScriptCall},
        roots::RootSite,
        tests::compile,
    },
};

#[test]
fn native_group_requires_complete_publication_before_changing_pc_or_caller() {
    // The third payload of a triple can also be a valid pair marker.
    // Neither a missing trailer nor a longer reply may partially commit.
    check_reply(&[-1, 37], [u64::MAX, 37, 2, 0], [u64::MAX, 37, 2, 3]);
    check_reply(&[-1, 37, 2], [u64::MAX, 37, 2, 3], [u64::MAX, 37, 2, 0]);
}

fn check_reply(values: &[i32], valid: [u64; 4], wrong_width: [u64; 4]) {
    let width = values.len();
    let cancel = CancellationToken::default();
    let int = Ty::builtin(BuiltinType::I32);
    let tuple = Ty::tuple(vec![int.clone(); width]);
    let mut program = empty_product("group-return");
    let caller = add_body(&mut program, "caller", int.clone());
    let callee = add_body(&mut program, "callee", tuple.clone());

    let body = &mut program.functions[caller];
    body.refs.push(SlotType::Value(tuple.clone()));
    body.scalars.push(SlotType::Value(int.clone()));
    emit(
        body,
        Opcode::CallDirect,
        Operands::CallDirect {
            ref_base: 0,
            scalar_base: 0,
            result: ResultSlot::Ref(0),
            target: callee as u32,
        },
    );
    emit(
        body,
        Opcode::GetTupleFieldScalar,
        Operands::TupleField {
            receiver: 0,
            field: width as u32 - 1,
            dst: 0,
        },
    );
    emit(body, Opcode::ReturnScalar, Operands::A { a: 0 });

    let body = &mut program.functions[callee];
    body.refs.push(SlotType::Value(tuple));
    body.scalars.push(SlotType::Value(int));
    body.max_out_scalars = width as u16;
    for (offset, &imm) in values.iter().enumerate() {
        emit(body, Opcode::LoadImmI, Operands::Imm { dst: 0, imm });
        emit(
            body,
            Opcode::MoveToOutScalar,
            Operands::Ab {
                a: 1 + offset as u32,
                b: 0,
            },
        );
    }
    emit(
        body,
        Opcode::MakeTuple,
        Operands::MakeTuple {
            ref_base: 0,
            scalar_base: 1,
            dst: 0,
        },
    );
    let return_pc = body.words.len();
    emit(body, Opcode::ReturnRef, Operands::A { a: 0 });

    let staged = link_projected(verify(program), &cancel).unwrap();
    let mut vm = Vm::dedicated(staged.image, RuntimeLimits::default());
    let entry = FunctionRef::new(caller);
    assert!(matches!(
        vm.run(entry, &[], &cancel).unwrap(),
        Value::Scalar(last) if last == valid[width-1]
    ));

    let mut malformed = valid;
    malformed[0] = u64::from(u32::MAX);
    let invalid = [
        (return_pc, [0; 4]),
        (return_pc, wrong_width),
        (return_pc, malformed),
        (return_pc - 1, valid),
        (0, valid),
    ];
    check_scalar_publication(
        &mut vm,
        entry,
        FunctionRef::new(callee),
        return_pc,
        width,
        &invalid,
        valid,
    );
}

#[test]
fn one_word_product_checks_its_marker_and_boolean_before_publication() {
    let cancel = CancellationToken::default();
    let product = compile(include_str!(
        "../../../../tests/fixtures/compact-flag-return.kgr"
    ));
    let (_, read) = function(&product, "read");
    let (wire, flag) = function(&product, "flag");
    let pc = product
        .instructions(wire)
        .unwrap()
        .iter()
        .find(|op| op.opcode == Opcode::ReturnRef)
        .unwrap()
        .start_pc;
    let staged = link_projected(product, &cancel).unwrap();
    let [entry, target] = [read, flag].map(|id| staged.function_ref(&id).unwrap());
    let mut vm = Vm::dedicated(staged.image, RuntimeLimits::default());
    let invalid = [(pc, [1, 0, 0, 0]), (pc, [1, 1, 2, 0]), (pc, [2, 1, 0, 0])];
    check_scalar_publication(&mut vm, entry, target, pc, 1, &invalid, [1, 1, 0, 0]);
}

#[test]
fn residual_reply_rejects_an_impossible_child_even_with_zero_payload() {
    let cancel = CancellationToken::default();
    let product = compile(include_str!(
        "../../../../tests/fixtures/compact-residual-return.kgr"
    ));
    let (_, read) = function(&product, "read");
    let (wire, stop) = function(&product, "stop");
    let pc = product
        .instructions(wire)
        .unwrap()
        .iter()
        .find(|op| op.opcode == Opcode::ReturnRef)
        .unwrap()
        .start_pc;
    let staged = link_projected(product, &cancel).unwrap();
    let [entry, target] = [read, stop].map(|id| staged.function_ref(&id).unwrap());
    let mut vm = Vm::dedicated(staged.image, RuntimeLimits::default());
    assert!(matches!(
        vm.run(entry, &[], &cancel).unwrap(),
        Value::Scalar(u64::MAX)
    ));
    // Next comes first, reversing the Core ordinals. A nonzero middle
    // word is only possible on the Stop branch. Next(!) is impossible.
    let invalid = [(pc, [1, 0, 0, 3]), (pc, [0, 1, 0, 3]), (pc, [2, 1, 0, 3])];
    check_scalar_publication(&mut vm, entry, target, pc, 3, &invalid, [1, 1, 0, 3]);
    check_scalar_publication(&mut vm, entry, target, pc, 3, &[], [0, 0, u64::MAX, 3]);
}

fn check_scalar_publication(
    vm: &mut Vm,
    entry: FunctionRef,
    callee: FunctionRef,
    return_pc: usize,
    width: usize,
    invalid: &[(usize, [u64; 4])],
    valid: [u64; 4],
) {
    let cancel = CancellationToken::default();
    let banks = vm.active.function(entry).unwrap().bank_extents;
    vm.with_execution(banks, &cancel, |execution| {
        execution.enter(entry, &[]).unwrap();
        let parent = execution.image.function(entry).unwrap();
        execution
            .enter_native_window(execution.scratch.frames[0], parent)
            .unwrap();
        let caller = execution.scratch.frames[0];
        let (call, site) = parent.native_site(caller.pc);
        let result = call.direct_result().unwrap();
        let Some(Action::Call {
            result: Some(home), ..
        }) = site
        else {
            panic!("expected a group destination");
        };
        let first = usize::from(home.first);
        execution.scratch.scalars[first..first + width].fill(99);
        let target = ScriptCall::direct(execution.image, callee).unwrap();
        let body = target.body;
        let child = execution
            .admit_script_call(
                execution.call_handoff(caller, [call.a(), call.b()]),
                target,
                result,
                false,
            )
            .unwrap();
        for &(pc, reply) in invalid {
            assert!(matches!(
                execution.return_from_jit(body, pc, reply),
                Err(Fault::InvalidEntry)
            ));
            assert_eq!(execution.scratch.frames.as_slice(), &[caller, child]);
            assert_eq!(
                &execution.scratch.scalars[first..first + width],
                &[99; 3][..width]
            );
        }
        let returned = execution.return_from_jit(body, return_pc, valid).unwrap();
        let completed = *execution.scratch.frames.last().unwrap();
        assert_eq!(body.word_pc(completed.pc), return_pc);
        let Reply::Components(parts) = returned else {
            panic!("expected a complete native result")
        };
        execution.finish_components(completed, parts).unwrap();
        assert_eq!(
            &execution.scratch.scalars[first..first + width],
            &valid[..width]
        );
    });
    assert_vm_idle(vm, 0);
}

#[test]
fn native_mixed_return_checks_tag_and_root_before_committing_either_bank() {
    let cancel = CancellationToken::default();
    let product = compile(include_str!(
        "../../../../tests/fixtures/compact-group-root-return.kgr"
    ));
    let (caller, read) = function(&product, "read");
    let (callee, choose) = function(&product, "choose");
    let site = |body, opcode| {
        product
            .instructions(body)
            .unwrap()
            .iter()
            .find(|op| op.opcode == opcode)
            .unwrap()
            .start_pc
    };
    let call_pc = site(caller, Opcode::CallDirect);
    let return_pc = site(callee, Opcode::ReturnRef);
    let staged = link_projected(product, &cancel).unwrap();
    let [entry, target] = [read, choose].map(|id| staged.function_ref(&id).unwrap());
    let banks = staged.image.function(entry).unwrap().bank_extents;
    let mut vm = Vm::dedicated(staged.image, RuntimeLimits::default());
    assert!(matches!(
        vm.run(entry, &[], &cancel).unwrap(),
        Value::Scalar(37)
    ));
    for (active, managed) in [(true, false), (false, false), (true, true)] {
        vm.with_execution(banks, &cancel, |execution| {
            execution.enter(entry, &[]).unwrap();
            let parent = execution.image.function(entry).unwrap();
            execution
                .enter_native_window(execution.scratch.frames[0], parent)
                .unwrap();
            let caller = execution.publish_pc(parent.exec_pc(call_pc));
            let (call, site) = parent.native_site(caller.pc);
            let result = call.direct_result().unwrap();
            let Some(Action::Call {
                result: Some(home), ..
            }) = site
            else {
                panic!("expected a mixed destination");
            };
            let ResultSlot::Ref(dest) = result else {
                panic!("missing canonical destination")
            };
            let dest = dest as usize;
            let first = usize::from(home.first);
            let epoch = execution.image.epoch();
            // SAFETY: both actors have one integer field and no edges.
            // No collection intervenes before their publication.
            let old = unsafe { execution.heap.alloc_struct(epoch, &[], &[19]) }.unwrap();
            execution.scratch.refs[dest] = old;
            execution.scratch.scalars[first..first + 2].fill(99);
            let target = ScriptCall::direct(execution.image, target).unwrap();
            let body = target.body;
            let child = execution
                .admit_script_call(
                    execution.call_handoff(caller, [call.a(), call.b()]),
                    target,
                    result,
                    false,
                )
                .unwrap();
            let source = child.ref_base as usize + body.instruction(return_pc).a() as usize;
            let new = unsafe { execution.heap.alloc_struct(epoch, &[], &[37]) }.unwrap();
            let wrong = execution.heap.alloc_leaf(0, &[37]).unwrap();
            for (root, reply) in [
                (GcSlot::NULL, [1, 0, 6, 0]),
                (new, [0, 37, 6, 0]),
                (new, [1, 37, 6, 0]),
                (new, [1, 0, 2, 0]),
                (wrong, [1, 0, 6, 0]),
            ] {
                execution.scratch.refs[source] = root;
                assert!(matches!(
                    execution.return_from_jit(body, return_pc, reply),
                    Err(Fault::InvalidEntry)
                ));
                assert_eq!(execution.scratch.frames.as_slice(), &[caller, child]);
                assert_eq!(execution.scratch.refs[dest], old);
                assert_eq!(&execution.scratch.scalars[first..first + 2], &[99; 2]);
            }
            // A retained callee or a declined machine entry can return a
            // managed wrapper instead. Tag 1 requires an edge, not a scalar.
            let invalid = execution.heap.alloc_leaf(1, &[37]).unwrap();
            execution.scratch.refs[source] = invalid;
            assert!(matches!(
                execution.return_to_caller(child, Returned::Ref(invalid)),
                Err(Fault::InvalidAggregateLayout)
            ));
            // SAFETY: the leaf is a live edge with the wrong object kind.
            let invalid = unsafe { execution.heap.alloc_edge(1, wrong) }.unwrap();
            execution.scratch.refs[source] = invalid;
            assert!(matches!(
                execution.return_to_caller(child, Returned::Ref(invalid)),
                Err(Fault::InvalidEntry)
            ));
            assert_eq!(execution.scratch.frames.as_slice(), &[caller, child]);
            assert_eq!(execution.scratch.refs[dest], old);
            assert_eq!(&execution.scratch.scalars[first..first + 2], &[99; 2]);
            let (root, reply) = if active {
                (new, [1, 0, 6, 0])
            } else {
                (GcSlot::NULL, [0, 37, 6, 0])
            };
            if managed {
                // SAFETY: new is live and no poll precedes its publication.
                let wrapper = unsafe { execution.heap.alloc_edge(1, new) }.unwrap();
                execution.scratch.refs[source] = wrapper;
                execution.scratch.frames[0].publish(caller.pc, RootSite::Suspended);
                execution.heap.collect_after_next_allocation();
                execution.heap.alloc_leaf(0, &[0; 512]).unwrap();
                assert!(execution.heap.collection_due());
                execution.poll_tail([0, 0]).unwrap();
                assert!(!execution.heap.collection_due());
                assert_eq!(execution.scratch.refs[dest], old);
                let returned = execution
                    .return_to_caller(child, Returned::Ref(wrapper))
                    .unwrap();
                assert!(matches!(returned, Reply::Components(parts) if parts.root == Some(new)));
            } else {
                execution.scratch.refs[source] = root;
                let returned = execution.return_from_jit(body, return_pc, reply).unwrap();
                let completed = *execution.scratch.frames.last().unwrap();
                let Reply::Components(parts) = returned else {
                    panic!("expected a complete native result")
                };
                execution.finish_components(completed, parts).unwrap();
            }
            assert_eq!(execution.scratch.frames[0].pc, caller.pc.next());
            assert_eq!(execution.scratch.refs[dest], root);
            assert_eq!(&execution.scratch.scalars[first..first + 2], &reply[..2]);
        });
        assert_vm_idle(&vm, 0);
    }
}
