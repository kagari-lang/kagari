use super::{call_fixture, check, check_body, emit, fixture, with_origin};
use crate::compact::{
    program::{DebugLocal, Origin, PcOrigin, SlotBank, SlotType},
    verify::{ParkKind, VerifyError},
    word::{Opcode, Operands, ResultSlot, encode},
};
use kagari_exec::exec_types::named::NamedContract;
use kagari_types::{scalar::BuiltinType, ty::Ty};

#[test]
fn taken_back_edges_require_a_clean_window_at_a_partial_write_join() {
    use BuiltinType::{Bool, I32, I64, Unit};
    use Opcode::{ForLoopI32, ForLoopI64, JumpBack, JumpBackLong};

    for (opcode, index_ty) in [
        (JumpBack, I32),
        (JumpBackLong, I32),
        (ForLoopI32, I32),
        (ForLoopI64, I64),
    ] {
        let mut program = fixture(&[index_ty, index_ty, Bool], &[], Unit);
        let body = &mut program.functions[0];
        body.max_out_scalars = 1;
        with_origin(body, Opcode::Poll, Operands::None);
        let target = emit(
            body,
            Opcode::JumpIfTrue,
            Operands::Branch {
                condition: 2,
                offset: 2,
            },
        );
        let stage = emit(body, Opcode::MoveToOutScalar, Operands::Ab { a: 3, b: 0 });
        let offset = -2;
        let (operands, conditional) = match opcode {
            ForLoopI32 | ForLoopI64 => (
                Operands::ForLoop {
                    index: 0,
                    limit: 1,
                    step: 1,
                    offset,
                },
                true,
            ),
            _ => (Operands::Jump { offset }, false),
        };
        let pc = with_origin(body, opcode, operands);
        if conditional {
            body.debug.origins.push(PcOrigin {
                pc: pc + 1,
                origin: Origin::Synthetic,
            });
        }
        with_origin(body, Opcode::ReturnUnit, Operands::None);
        assert_eq!(
            check(&program),
            Err(VerifyError::InvalidProduct(
                "dirty outgoing window at back edge"
            )),
            "{opcode:?}"
        );

        // Only the dirty predecessor changes; the branch and its origins are identical.
        program.functions[0].words[stage as usize] =
            encode(Opcode::MoveScalar, Operands::Ab { a: 0, b: 0 })
                .unwrap()
                .as_words()[0];
        let parks = check_body(&program, 0).unwrap().park_liveness.unwrap();
        assert_eq!(
            parks
                .iter()
                .map(|park| (park.pc, park.kind))
                .collect::<Vec<_>>(),
            [(0, ParkKind::Before), (target, ParkKind::Before)]
        );
    }
}

#[test]
fn sync_call_continuation_excludes_transferred_input_and_overwritten_result() {
    let mut program = call_fixture();
    let text = Ty::builtin(BuiltinType::String);
    let callee = &mut program.functions[1];
    callee.signature.params = vec![text.clone()];
    callee.signature.result = text.clone();
    callee.refs = vec![SlotType::Value(text.clone())];
    callee.scalars.clear();
    callee.words.clear();
    callee.debug.origins.clear();
    with_origin(callee, Opcode::ReturnRef, Operands::A { a: 0 });
    let NamedContract::Function(declaration) =
        &mut program.modules[0].contract.named_declarations[0].contract
    else {
        panic!("call fixture declaration");
    };
    declaration.signature.params[0].ty = text.clone();
    declaration.signature.return_type = text.clone();

    let body = &mut program.functions[0];
    body.signature.params = vec![text.clone(); 5];
    body.signature.result = text.clone();
    body.refs = vec![SlotType::Value(text); 5];
    body.scalars.clear();
    body.max_out_refs = 1;
    body.max_out_scalars = 0;
    emit(body, Opcode::MoveToOutRef, Operands::Ab { a: 5, b: 0 });
    let call = with_origin(
        body,
        Opcode::CallDirect,
        Operands::CallDirect {
            ref_base: 5,
            scalar_base: 0,
            result: ResultSlot::Ref(1),
            target: 1,
        },
    );
    let resume = emit(body, Opcode::MoveRef, Operands::Ab { a: 3, b: 2 });
    let ret = with_origin(body, Opcode::ReturnRef, Operands::A { a: 1 });
    body.debug.locals = [
        ("old_result", 1, call..resume),
        ("also_program_live", 2, resume..ret),
        ("resume_only", 4, resume..ret),
    ]
    .into_iter()
    .map(|(name, slot, pcs)| DebugLocal {
        name: name.into(),
        bank: SlotBank::Ref,
        slot,
        pcs,
    })
    .collect();

    let caller = check_body(&program, 0).unwrap().park_liveness.unwrap();
    assert_eq!(caller.len(), 2);
    assert_eq!((caller[0].pc, caller[0].kind), (0, ParkKind::Before));
    assert_eq!(caller[0].ref_mask(), &[0b00101]);
    assert_eq!(caller[0].watch_mask(), &[0b10010]);
    assert_eq!(
        (caller[1].pc, caller[1].kind),
        (call, ParkKind::Continuation)
    );
    assert_eq!(caller[1].ref_mask(), &[0b00100]);
    assert_eq!(caller[1].watch_mask(), &[0b10010]);

    let callee = check_body(&program, 1).unwrap().park_liveness.unwrap();
    assert_eq!(callee.len(), 1);
    assert_eq!((callee[0].pc, callee[0].kind), (0, ParkKind::Before));
    assert_eq!(callee[0].ref_mask(), &[1]);
    assert_eq!(callee[0].watch_mask(), &[0]);
}
