//! Per-use array bounds across overwrites, joins and full-width indices.

use super::*;
use crate::word::numeric::{NumericBinaryOp, NumericOp};
use kagari_exec::jit::ArrayBounds;
use kagari_types::scalar::BuiltinType::U64;

#[test]
fn jit_projection_tracks_array_values_across_back_edges_and_temporary_writes() {
    let text = Ty::builtin(String);
    let array = Ty::array(Box::new(text.clone()));
    let mut fixture = Fixture::new();
    let mut body = fixture.script(
        1,
        "read",
        vec![
            array.clone(),
            text.clone(),
            Ty::builtin(I32),
            Ty::builtin(Bool),
        ],
        text.clone(),
    );
    body.refs = vec![SlotType::Value(array); 8];
    body.refs[1] = SlotType::Value(text);
    body.scalars = [I32, Bool, U64, U64]
        .map(|ty| SlotType::Value(Ty::builtin(ty)))
        .into();
    fixture.0.modules[1].constants.push(TypedConstant {
        ty: U64,
        value: ConstantOperand::U64(65_537),
    });
    // r0 is an incoming parameter. r6 starts empty before concatenation.
    for (dst, base, count) in [(0, 1, 1), (2, 1, 1), (6, 0, 0), (7, 0, 0)] {
        body.emit(
            Opcode::MakeArrayRef,
            Operands::MakeArray { dst, base, count },
        );
    }
    // Capture the count by value and overwrite its source. The second
    // count has identical low 16 bits but cannot use the narrow proof.
    body.emit(Opcode::LoadImmI, Operands::Imm { dst: 2, imm: 1 });
    body.emit(Opcode::MoveScalar, Operands::Ab { a: 3, b: 2 });
    body.emit(Opcode::LoadConst, Operands::Index { reg: 2, index: 0 });
    body.emit(Opcode::ArrayRepeatRef, Operands::Abc { a: 3, b: 1, c: 3 });
    body.emit(Opcode::ArrayRepeatRef, Operands::Abc { a: 4, b: 1, c: 2 });
    body.emit(Opcode::MoveRef, Operands::Ab { a: 5, b: 4 });
    body.emit(Opcode::ArrayGetRef, Operands::Abc { a: 5, b: 0, c: 1 });
    body.emit(Opcode::MoveRef, Operands::Ab { a: 5, b: 3 });
    // The fused operation overwrites r6 before it produces the string.
    body.emit(
        Opcode::StrConcatN,
        Operands::StrConcatN {
            dst: 1,
            base: 1,
            array: 6,
            count: 1,
        },
    );
    for a in [0, 2, 5, 6, 3, 0] {
        body.emit(Opcode::ArrayGetRef, Operands::Abc { a, b: 0, c: 1 });
    }
    body.emit(
        Opcode::JumpIfTrue,
        Operands::Branch {
            condition: 1,
            offset: 4,
        },
    );
    body.emit(Opcode::MoveRef, Operands::Ab { a: 3, b: 2 });
    body.emit(Opcode::MoveRef, Operands::Ab { a: 0, b: 7 });
    body.emit(Opcode::JumpBack, Operands::Jump { offset: -5 });
    body.emit(Opcode::ReturnRef, Operands::A { a: 1 });
    // A dead write must not disqualify r2.
    body.emit(Opcode::MoveRef, Operands::Ab { a: 2, b: 4 });
    body.emit(Opcode::ReturnRef, Operands::A { a: 1 });
    fixture.body(body, vec![]);
    let cancel = CancellationToken::default();
    let sealed = fixture.seal(&cancel);
    let code = sealed.instructions(FunctionRef::new(0)).unwrap();
    let ordinal = code
        .iter()
        .position(|op| op.opcode == Opcode::StrConcatN)
        .unwrap();
    let op = &sealed.flow(FunctionRef::new(0)).operands.operations[ordinal];
    assert_eq!(op.outgoing, Outgoing::LocalRefs(1..2));
    assert_eq!((op.temporary, op.write), (Some(Root(6)), Some(Root(1))));
    let body = project(&sealed, FunctionRef::new(0), CallPolicy::Inline, &cancel)
        .unwrap()
        .unwrap();
    assert!(matches!(
        body.blocks[0].instructions.first(),
        Some(JitInstruction::Construct(Constructor {
            pc: 0,
            requires_host_check: false,
            dst: 0,
            kind: ConstructorKind::RefArray,
            args: CallArgs {
                ref_base: 1,
                roots: 1,
                scalars: ScalarSnapshot {
                    first: 0,
                    base: 0,
                    count: 0
                }
            },
        }))
    ));
    let concat = code[ordinal].start_pc;
    assert!(
        body.blocks[0]
            .instructions
            .contains(&JitInstruction::Effect {
                pc: concat,
                inputs: [None, None],
                output: None
            })
    );
    let bindings = body
        .blocks
        .iter()
        .flat_map(|b| &b.instructions)
        .filter_map(|op| match op {
            JitInstruction::BindArrayLength { root, length } => Some((*root, *length)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(bindings, [(2, ScalarOperand::Immediate(1))]);
    // r0 is overwritten before its first read. At its second use the
    // back edge can supply an empty array. Both inputs of r3 have one
    // element. r5 changes from the wide to the short copy. r6 takes
    // the temporary made by StrConcatN.
    let uses = body
        .blocks
        .iter()
        .flat_map(|block| &block.instructions)
        .filter_map(|op| match op {
            JitInstruction::Array {
                receiver, bounds, ..
            } => Some((*receiver, *bounds)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        uses,
        [
            (5, ArrayBounds::Dynamic),
            (0, ArrayBounds::Exact(1)),
            (2, ArrayBounds::Exact(1)),
            (5, ArrayBounds::Exact(1)),
            (6, ArrayBounds::Exact(1)),
            (3, ArrayBounds::Exact(1)),
            (0, ArrayBounds::Dynamic)
        ]
    );
    let canonical = project(&sealed, FunctionRef::new(0), CallPolicy::Canonical, &cancel)
        .unwrap()
        .unwrap();
    assert_eq!(canonical, body);
}

#[test]
fn jit_projection_proves_only_indices_below_every_incoming_length() {
    let mut fixture = Fixture::new();
    let ty = Ty::builtin(I32);
    let mut body = fixture.script(0, "lookup", vec![ty.clone(), Ty::builtin(Bool)], ty.clone());
    body.refs = vec![SlotType::Value(Ty::array(Box::new(ty)))];
    body.scalars = [I32, Bool, U64, I32, I32, I32]
        .map(|ty| SlotType::Value(Ty::builtin(ty)))
        .into();
    let mask = NumericOp::Binary {
        op: NumericBinaryOp::BitAnd,
        input: I32,
        rhs: I32,
    };
    let array = Operands::Abc { a: 0, b: 0, c: 2 };
    let read = Operands::Abc { a: 0, b: 4, c: 5 };
    body.emit(Opcode::LoadImmI, Operands::Imm { dst: 2, imm: 9 });
    body.emit(Opcode::LoadImmI, Operands::Imm { dst: 3, imm: 7 });
    body.emit(Opcode::ArrayRepeatScalar, array);
    // Both masks fit the initial allocation. Only 7 & i is safe
    // after replacement. With i = 8, the first read must still trap.
    let head = body.words.len() as i64;
    body.emit(
        Opcode::NumericBinaryImm,
        Operands::NumericImm {
            dst: 4,
            lhs: 0,
            imm: 8,
            op: mask,
        },
    );
    body.emit(Opcode::ArrayGetScalar, read);
    body.emit(
        Opcode::NumericBinary,
        Operands::Numeric {
            dst: 4,
            lhs: 3,
            rhs: Some(0),
            op: mask,
        },
    );
    body.emit(Opcode::ArrayGetScalar, read);
    body.emit(
        Opcode::JumpIfTrue,
        Operands::Branch {
            condition: 1,
            offset: 4,
        },
    );
    body.emit(Opcode::LoadImmI, Operands::Imm { dst: 2, imm: 8 });
    body.emit(Opcode::ArrayRepeatScalar, array);
    body.emit(
        Opcode::JumpBack,
        Operands::Jump {
            offset: head - body.words.len() as i64,
        },
    );
    body.emit(Opcode::ReturnScalar, Operands::A { a: 5 });
    fixture.body(body, vec![]);
    let cancel = CancellationToken::default();
    let sealed = fixture.seal(&cancel);
    let body = project(&sealed, FunctionRef::new(0), CallPolicy::Inline, &cancel)
        .unwrap()
        .unwrap();
    let bounds = body
        .blocks
        .iter()
        .flat_map(|block| &block.instructions)
        .filter_map(|op| match op {
            JitInstruction::Array { bounds, .. } => Some(*bounds),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(bounds, [ArrayBounds::Dynamic, ArrayBounds::InRange]);
}
