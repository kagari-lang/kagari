use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::word::{Opcode, Operands, ResultSlot};
use kagari_exec::{abi::representation::SlotType, ids::FunctionRef};
use kagari_types::{scalar::BuiltinType, ty::Ty};

use super::assert_vm_idle;
use crate::{
    code::{
        StagedProgram,
        tests::{add_body, emit, empty_product, verify},
    },
    vm::{Fault, RuntimeLimits, Value, Vm, call::ScriptCall},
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

    let staged = StagedProgram::link(verify(program), &cancel).unwrap();
    let mut vm = Vm::dedicated(staged.image, RuntimeLimits::default());
    let entry = FunctionRef::new(caller);
    assert!(matches!(
        vm.run(entry, &[], &cancel).unwrap(),
        Value::Scalar(last) if last == valid[width-1]
    ));
    vm.with_execution([1, 4], &cancel, |execution| {
        execution.enter(entry, &[]).unwrap();
        let caller = execution.scratch.frames[0];
        let call = *execution.body(caller).record(caller.pc);
        let result = call.direct_result().unwrap();
        let ResultSlot::Scalar(first) = result else {
            panic!("expected a group destination");
        };
        let first = first as usize;
        execution.scratch.scalars[first..first + width].fill(99);
        let target = ScriptCall::direct(execution.image, FunctionRef::new(callee), false).unwrap();
        let body = target.body;
        let child = execution
            .admit_script_call(
                execution.call_handoff(caller, [call.a(), call.b()]),
                target,
                result,
                false,
            )
            .unwrap();
        let mut malformed = valid;
        malformed[0] = u64::from(u32::MAX);
        for (pc, reply) in [
            (return_pc, [0; 4]),
            (return_pc, wrong_width),
            (return_pc, malformed),
            (return_pc - 1, valid),
            (0, valid),
        ] {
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
        execution.return_to_caller(completed, returned).unwrap();
        assert_eq!(
            &execution.scratch.scalars[first..first + width],
            &valid[..width]
        );
    });
    assert_vm_idle(&vm, 0);
}
