use super::*;
use crate::program::{SwitchCase, SwitchTable};
use kagari_types::scalar::BuiltinType::Char;

#[test]
fn jit_projection_preserves_dense_and_sparse_switch_carriers() {
    let cancel = CancellationToken::default();
    let mut program = program();
    let dense = [
        ConstantOperand::I32(-1),
        ConstantOperand::I32(-3),
        ConstantOperand::I32(-2),
    ];
    let sparse = [
        ConstantOperand::U64(u64::MAX),
        ConstantOperand::U64(7),
        ConstantOperand::U64(1 << 63),
    ];
    let mut expected = Vec::new();
    for (name, ty, keys, bits) in [
        ("dense", I16, dense, [u64::MAX, u64::MAX - 2, u64::MAX - 1]),
        ("sparse", U64, sparse, [u64::MAX, 7, 1 << 63]),
    ] {
        add_body(&mut program, 0, name, Char);
        let selector = program.modules[0].constants.len() as u32;
        program.modules[0].constants.push(TypedConstant {
            ty,
            value: keys[0].clone(),
        });
        let output = program.modules[0].constants.len() as u32;
        program.modules[0].constants.push(TypedConstant {
            ty: Char,
            value: ConstantOperand::Char('🦀'),
        });
        let body = program.functions.last_mut().unwrap();
        body.scalars = [ty, Char].map(|ty| SlotType::Value(Ty::builtin(ty))).into();
        body.switches.push(SwitchTable {
            default: 3,
            cases: keys
                .into_iter()
                .zip([1, 3, 1])
                .map(|(value, offset)| SwitchCase {
                    choice: TypedConstant { ty, value },
                    offset,
                })
                .collect(),
        });
        emit(
            body,
            Opcode::LoadConst,
            Operands::Index {
                reg: 0,
                index: selector,
            },
        );
        emit(body, Opcode::Switch, Operands::Index { reg: 0, index: 0 });
        emit(
            body,
            Opcode::LoadConst,
            Operands::Index {
                reg: 1,
                index: output,
            },
        );
        emit(body, Opcode::ReturnScalar, Operands::A { a: 1 });
        emit(body, Opcode::Trap, Operands::None);
        expected.push([(bits[0], 2), (bits[1], 1), (bits[2], 2)]);
    }
    project_evidence(&mut program, &cancel).unwrap();
    let program = VerifiedCompactProgram::new(program, &cancel).unwrap();
    for (id, expected) in expected.into_iter().enumerate() {
        let body = project(&program, FunctionRef::new(id), Canonical, &cancel)
            .unwrap()
            .unwrap();
        let [entry, default, case] = body.blocks.as_slice() else {
            panic!("expected entry and two distinct destinations");
        };
        assert!(
            matches!(&entry.terminator, ScalarTerminator::Switch { slot: 0, cases, default: 1 } if cases.as_slice() == expected)
        );
        assert!(matches!(
            default.terminator,
            ScalarTerminator::Trap { pc: 4 }
        ));
        assert!(matches!(
            case.instructions.as_slice(),
            [JitInstruction::Constant {
                dst: 1,
                bits: 0x1_f980
            }]
        ));
        assert!(matches!(
            case.terminator,
            ScalarTerminator::Return {
                pc: 3,
                value: JitSlot::Scalar(1)
            }
        ));
    }
}

#[test]
fn a_dense_selection_preserves_both_writes_and_a_shared_default_arm() {
    let cancel = CancellationToken::default();
    let mut program = program();
    for (name, key, src) in [
        ("both", Some(1), 0),
        ("gap", Some(2), 0),
        ("other", Some(1), 2),
        ("wide", None, 0),
    ] {
        add_body(&mut program, 0, name, I32);
        // The two wide keys with identical low bits take different arms.
        let (ty, reg, keys) = match key {
            Some(key) => (I32, 0, [key, -1, 0].map(ConstantOperand::I32)),
            None => (U64, 2, [1 << 32, 0, u64::MAX].map(ConstantOperand::U64)),
        };
        let body = program.functions.last_mut().unwrap();
        body.scalars = [I32, I32, ty]
            .map(|t| SlotType::Value(Ty::builtin(t)))
            .into();
        body.switches.push(SwitchTable {
            default: 1,
            cases: keys
                .into_iter()
                .zip([1, 4, 1])
                .map(|(value, offset)| SwitchCase {
                    choice: TypedConstant { ty, value },
                    offset,
                })
                .collect(),
        });
        for (opcode, operands) in [
            (Opcode::LoadImmI, Operands::Imm { dst: 2, imm: 11 }),
            (Opcode::LoadImmI, Operands::Imm { dst: 0, imm: -1 }),
            (Opcode::Switch, Operands::Index { reg, index: 0 }),
            (Opcode::LoadImmI, Operands::Imm { dst: 0, imm: -9 }),
            (Opcode::MoveScalar, Operands::Ab { a: 1, b: 0 }),
            (Opcode::Jump, Operands::Jump { offset: 3 }),
            (Opcode::LoadImmI, Operands::Imm { dst: 0, imm: 7 }),
            (Opcode::MoveScalar, Operands::Ab { a: 1, b: src }),
            (Opcode::AddI32, Operands::Abc { a: 1, b: 0, c: 1 }),
            (Opcode::ReturnScalar, Operands::A { a: 1 }),
        ] {
            emit(body, opcode, operands);
        }
    }
    project_evidence(&mut program, &cancel).unwrap();
    let program = VerifiedCompactProgram::new(program, &cancel).unwrap();
    let body = project(&program, FunctionRef::new(0), Canonical, &cancel)
        .unwrap()
        .unwrap();
    let [head, shared, join] = body.blocks.as_slice() else {
        panic!("expected the original default and the common continuation");
    };
    let ScalarTerminator::Select(s) = &head.terminator else {
        panic!("expected a dense selection");
    };
    assert_eq!((s.slot, s.low, s.dst), (0, -1, [0, 1]));
    assert_eq!((s.target, s.default), (2, 1));
    assert_eq!(s.site, (0, 2));
    assert_eq!(&*s.values, &[7, -9, -9]);
    assert!(matches!(
        shared.instructions.as_slice(),
        [JitInstruction::Constant { dst: 0, bits }, JitInstruction::Copy { dst: 1, src: 0 }]
            if *bits == (-9i64 as u64)
    ));
    assert!(matches!(
        join.terminator,
        ScalarTerminator::Return { pc: 9, .. }
    ));
    let gap = project(&program, FunctionRef::new(1), Inline, &cancel)
        .unwrap()
        .unwrap();
    let ScalarTerminator::Select(s) = &gap.blocks[0].terminator else {
        panic!("expected the consecutive keys and the residual switch");
    };
    assert_eq!((s.low, &*s.values), (-1, &[7, -9, -9][..]));
    assert!(matches!(
        &gap.blocks[s.default].terminator,
        ScalarTerminator::Switch { slot: 0, cases, default: 1 } if cases == &[(2, 1)]
    ));
    let incompatible = project(&program, FunctionRef::new(2), Inline, &cancel)
        .unwrap()
        .unwrap();
    assert!(matches!(
        incompatible.blocks[0].terminator,
        ScalarTerminator::Switch { .. }
    ));
    let wide = project(&program, FunctionRef::new(3), Inline, &cancel)
        .unwrap()
        .unwrap();
    assert!(matches!(
        &wide.blocks[0].terminator,
        ScalarTerminator::Switch { slot: 2, cases, .. }
            if cases == &[(1 << 32, 1), (0, 2), (u64::MAX, 1)]
    ));
}
