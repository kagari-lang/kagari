use super::{emit, fixture, with_origin};
use crate::{
    program::{DebugLocal, LocalKind},
    verify::{VerifiedCompactProgram, VerifyError},
    word::{Opcode, Operands, encode},
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    abi::representation::{SlotBank, SlotType},
    ids::FunctionRef,
};
use kagari_types::{scalar::BuiltinType, ty::Ty};
use std::assert_matches;

#[test]
fn parallel_branch_arms_share_the_window_but_keep_both_incoming_edges() {
    let cancel = CancellationToken::default();
    let mut program = fixture(&[BuiltinType::Bool], &[], BuiltinType::Unit);
    let body = &mut program.functions[0];
    body.max_out_scalars = 4096;
    // Keep one live slot per window page. Forking this state at every
    // branch would exhaust the body allowance despite a single path.
    for i in 0..256 {
        emit(
            body,
            Opcode::MoveToOutScalar,
            Operands::Ab {
                a: 1 + 16 * i,
                b: 0,
            },
        );
    }
    for _ in 0..120 {
        emit(
            body,
            Opcode::JumpIfTrue,
            Operands::Branch {
                condition: 0,
                offset: 1,
            },
        );
    }
    with_origin(body, Opcode::ReturnUnit, Operands::None);
    assert_eq!(body.words.len(), 617);
    let admitted = VerifiedCompactProgram::new(program, &cancel).unwrap();
    let flow = admitted.flow(FunctionRef::new(0));
    assert_eq!(flow.successors(0), &[1, 1]);
    let incoming = flow.incoming(&cancel).unwrap();
    assert_eq!(incoming[0], 1);
    assert_eq!(incoming[1..], [2; 120]);
}

#[test]
fn a_local_initialized_on_only_one_branch_is_not_readable_at_the_join() {
    let mut program = fixture(&[BuiltinType::Bool], &[BuiltinType::I32], BuiltinType::I32);
    let body = &mut program.functions[0];
    emit(
        body,
        Opcode::JumpIfTrue,
        Operands::Branch {
            condition: 0,
            offset: 2,
        },
    );
    emit(body, Opcode::LoadImmI, Operands::Imm { dst: 1, imm: 7 });
    let ret = with_origin(body, Opcode::ReturnScalar, Operands::A { a: 1 });
    body.debug.locals.push(DebugLocal {
        name: "joined".into(),
        bank: SlotBank::Scalar,
        slot: 1,
        pcs: ret..ret + 1,
        kind: LocalKind::Local,
        mutable: false,
        depth: 1,
    });
    // Optional checks cannot mask an invalid executable read at that point.
    assert_matches!(
        VerifiedCompactProgram::new(program.clone(), &CancellationToken::default()),
        Err(VerifyError::InvalidProduct {
            reason: "read of uninitialized local",
            ..
        })
    );

    // Replace the explicit read with a watch on the same join.
    let body = &mut program.functions[0];
    body.signature.result = Ty::builtin(BuiltinType::Unit);
    body.words[ret as usize] = encode(Opcode::ReturnUnit, Operands::None)
        .unwrap()
        .as_words()[0];
    let admitted =
        VerifiedCompactProgram::new(program.clone(), &CancellationToken::default()).unwrap();
    assert!(admitted.program().functions[0].debug.locals.is_empty());
    assert_eq!(
        admitted.program().functions[0].debug.origins,
        program.functions[0].debug.origins
    );
    // With both edges reaching the load, the watch is definitely assigned.
    program.functions[0].words[0] = encode(
        Opcode::JumpIfTrue,
        Operands::Branch {
            condition: 0,
            offset: 1,
        },
    )
    .unwrap()
    .as_words()[0];
    let cancel = CancellationToken::default();
    let admitted = VerifiedCompactProgram::new(program.clone(), &cancel).unwrap();
    assert_eq!(
        admitted.program().functions[0].debug.locals,
        program.functions[0].debug.locals
    );

    // Even a branch with identical destinations must read a Bool.
    let body = &mut program.functions[0];
    body.signature.params[0] = Ty::builtin(BuiltinType::I32);
    body.scalars[0] = SlotType::Value(Ty::builtin(BuiltinType::I32));
    assert_matches!(
        VerifiedCompactProgram::new(program, &cancel),
        Err(VerifyError::InvalidProduct {
            reason: "local operand exact type",
            ..
        })
    );
}

#[test]
fn each_bank_includes_its_outgoing_window_at_the_encoding_limit() {
    let cancel = CancellationToken::default();
    let mut program = fixture(&[], &[], BuiltinType::Unit);
    let body = &mut program.functions[0];
    body.scalars = vec![SlotType::Value(Ty::builtin(BuiltinType::I32)); 65_534];
    body.refs = vec![SlotType::Value(Ty::builtin(BuiltinType::String)); 65_534];
    body.max_out_scalars = 1;
    body.max_out_refs = 1;
    with_origin(body, Opcode::ReturnUnit, Operands::None);
    let admitted = VerifiedCompactProgram::new(program, &cancel).unwrap();
    for bank in [SlotBank::Scalar, SlotBank::Ref] {
        let mut invalid = admitted.program().clone();
        match bank {
            SlotBank::Ref => invalid.functions[0].max_out_refs += 1,
            SlotBank::Scalar => invalid.functions[0].max_out_scalars += 1,
        }
        assert_matches!(
            VerifiedCompactProgram::new(invalid, &cancel),
            Err(VerifyError::Limit("compact slot bank"))
        );
    }
}
