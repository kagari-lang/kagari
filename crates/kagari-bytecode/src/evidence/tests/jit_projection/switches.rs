use super::*;
use crate::program::{SwitchCase, SwitchTable};
use crate::{edit::rewrite, word::decode_at};
use kagari_codegen::compact::guards::{ArrayBounds, Guards};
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
    let program = VerifiedCompactProgram::new(program, &cancel).unwrap();
    for (id, expected) in expected.into_iter().enumerate() {
        let body = project(&program, FunctionRef::new(id), &cancel).unwrap();
        let [entry, default, case] = body.blocks.as_slice() else {
            panic!("expected entry and two distinct destinations");
        };
        let [JitInstruction::Constant { dst: key, .. }] = entry.instructions[..] else {
            panic!("expected one selector");
        };
        assert!(matches!(&entry.terminator,
            ScalarTerminator::Switch { slot, cases, default: 1 } if *slot == key && cases.as_slice() == expected
        ));
        assert_eq!(default.terminator, ScalarTerminator::Trap { pc: 4 });
        let [
            JitInstruction::Constant {
                dst: output,
                bits: 0x1_f980,
            },
        ] = case.instructions[..]
        else {
            panic!("expected one character result");
        };
        definitions(&body, [key, output], [0, 1]);
        assert_eq!(
            case.terminator,
            ScalarTerminator::Return {
                pc: 3,
                value: JitSlot::Scalar(output)
            }
        );
    }
}

#[test]
fn a_folded_table_releases_space_for_eliminated_blocks() {
    let cancel = CancellationToken::default();
    let n = 512;
    let mut program = program();
    add_body(&mut program, 0, "lookup", I32);
    let body = &mut program.functions[0];
    body.signature.params.push(Ty::builtin(I32));
    body.scalars.push(SlotType::Value(Ty::builtin(I32)));
    body.switches.push(SwitchTable {
        default: 1 + 2 * n,
        cases: (0..n)
            .map(|i| SwitchCase {
                choice: TypedConstant {
                    ty: I32,
                    value: ConstantOperand::I32(i),
                },
                offset: 1 + 2 * i,
            })
            .collect(),
    });
    emit(body, Opcode::Switch, Operands::Index { reg: 0, index: 0 });
    for i in 0..n {
        emit(body, Opcode::LoadImmI, Operands::Imm { dst: 0, imm: i + 1 });
        emit(
            body,
            Opcode::Jump,
            Operands::Jump {
                offset: i64::from(2 * (n - i) - 1),
            },
        );
    }
    emit(body, Opcode::ReturnScalar, Operands::A { a: 0 });
    let program = VerifiedCompactProgram::new(program, &cancel).unwrap();
    let body = project(&program, FunctionRef::new(0), &cancel).unwrap();
    let ScalarTerminator::Select(selection) = &body.blocks[0].terminator else {
        panic!("expected one dense selection");
    };
    assert_eq!(
        selection.values.as_ref(),
        (1..=n).collect::<Vec<_>>().as_slice()
    );
    assert_eq!(body.blocks.len(), 3);
    // Leave allocator rounding unspecified, but no room for the original arms.
    assert!(body.blocks.capacity() < n as usize);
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
    let program = VerifiedCompactProgram::new(program, &cancel).unwrap();
    let body = project(&program, FunctionRef::new(0), &cancel).unwrap();
    let [head, shared, join] = body.blocks.as_slice() else {
        panic!("expected the original default and the common continuation");
    };
    let ScalarTerminator::Select(s) = &head.terminator else {
        panic!("expected a dense selection");
    };
    assert_eq!(s.low, -1);
    assert_eq!((s.target, s.default), (2, 1));
    assert_eq!(s.site, (0, 2));
    assert_eq!(&*s.values, &[7, -9, -9]);
    let [
        JitInstruction::Constant {
            dst: fallback,
            bits,
        },
        JitInstruction::Copy { dst: copy, src },
    ] = shared.instructions[..]
    else {
        panic!("expected the unselected default row");
    };
    assert_eq!((bits, src), ((-9i64) as u64, fallback));
    let [
        JitInstruction::Numeric {
            dst: sum,
            lhs: ScalarOperand::Slot(left),
            rhs: Some(ScalarOperand::Slot(right)),
            ..
        },
    ] = join.instructions[..]
    else {
        panic!("expected the selected pair at the join");
    };
    definitions(
        &body,
        [s.slot, s.dst[0], s.dst[1], fallback, copy, left, right, sum],
        [0, 0, 1, 0, 1, 0, 1, 1],
    );
    let inputs = bindings(&body);
    assert_eq!(inputs.len(), 4);
    for (id, hit, miss) in [(left, s.dst[0], fallback), (right, s.dst[1], copy)] {
        assert!(inputs.contains(&(2, 0, id, hit)));
        assert!(inputs.contains(&(2, 1, id, miss)));
    }
    assert_eq!(
        join.terminator,
        ScalarTerminator::Return {
            pc: 9,
            value: JitSlot::Scalar(sum)
        }
    );
    let gap = project(&program, FunctionRef::new(1), &cancel).unwrap();
    let ScalarTerminator::Select(s) = &gap.blocks[0].terminator else {
        panic!("expected the consecutive keys and the residual switch");
    };
    assert_eq!((s.low, &*s.values), (-1, &[7, -9, -9][..]));
    assert!(matches!(
        &gap.blocks[s.default].terminator,
        ScalarTerminator::Switch { slot, cases, default: 1 } if *slot == s.slot && cases == &[(2, 1)]
    ));
    let incompatible = project(&program, FunctionRef::new(2), &cancel).unwrap();
    assert!(matches!(
        incompatible.blocks[0].terminator,
        ScalarTerminator::Switch { .. }
    ));
    let wide = project(&program, FunctionRef::new(3), &cancel).unwrap();
    assert!(matches!(
        &wide.blocks[0].terminator,
        ScalarTerminator::Switch { slot, cases, .. }
            if wide.ssa.homes[*slot as usize] == Home::Scalar(2) && cases == &[(1 << 32, 1), (0, 2), (u64::MAX, 1)]
    ));
}

#[test]
fn jit_projection_merges_selected_and_unchanged_indices_at_the_same_join() {
    let cancel = CancellationToken::default();
    let mut program = program();
    add_body(&mut program, 0, "lookup", I32);
    let body = &mut program.functions[0];
    body.signature.params.push(Ty::builtin(I32));
    body.refs = vec![SlotType::Value(Ty::array(Box::new(Ty::builtin(I32)))); 2];
    body.scalars = [I32, I32, I32, U64]
        .map(|ty| SlotType::Value(Ty::builtin(ty)))
        .into();
    body.switches.push(SwitchTable {
        default: 6,
        cases: [(7, 1), (8, 4)]
            .into_iter()
            .map(|(key, offset)| SwitchCase {
                choice: TypedConstant {
                    ty: I32,
                    value: ConstantOperand::I32(key),
                },
                offset,
            })
            .collect(),
    });
    // After folding, both paths from the selection enter the reads.
    // Keys 7 and 8 write (0, 0) and (1, 1). A miss retains (0, 2).
    let abc = |a, b, c| Operands::Abc { a, b, c };
    for (opcode, operands) in [
        (Opcode::LoadImmI, Operands::Imm { dst: 3, imm: 2 }),
        (Opcode::ArrayRepeatScalar, abc(0, 0, 3)),
        (Opcode::LoadImmI, Operands::Imm { dst: 3, imm: 1 }),
        (Opcode::ArrayRepeatScalar, abc(1, 0, 3)),
        (Opcode::LoadImmI, Operands::Imm { dst: 1, imm: 0 }),
        (Opcode::LoadImmI, Operands::Imm { dst: 2, imm: 2 }),
        (Opcode::Switch, Operands::Index { reg: 0, index: 0 }),
        (Opcode::LoadImmI, Operands::Imm { dst: 1, imm: 0 }),
        (Opcode::MoveScalar, Operands::Ab { a: 2, b: 1 }),
        (Opcode::Jump, Operands::Jump { offset: 3 }),
        (Opcode::LoadImmI, Operands::Imm { dst: 1, imm: 1 }),
        (Opcode::MoveScalar, Operands::Ab { a: 2, b: 1 }),
        (Opcode::ArrayGetScalar, abc(0, 1, 0)),
        (Opcode::ArrayGetScalar, abc(0, 2, 0)),
        (Opcode::ArrayGetScalar, abc(1, 1, 0)),
        (Opcode::ReturnScalar, Operands::A { a: 0 }),
    ] {
        emit(body, opcode, operands);
    }
    let program = VerifiedCompactProgram::new(program, &cancel).unwrap();
    let body = project(&program, FunctionRef::new(0), &cancel).unwrap();
    let ScalarTerminator::Select(select) = &body.blocks[0].terminator else {
        panic!("expected one folded selection");
    };
    let proofs = Guards::derive(&body, &cancel).unwrap();
    let accesses = body
        .blocks
        .iter()
        .flat_map(|block| &block.instructions)
        .filter_map(|op| match *op {
            JitInstruction::Array {
                receiver,
                index,
                pc,
                ..
            } => Some((body.ssa.homes[receiver as usize], index, proofs.bounds(pc))),
            _ => None,
        })
        .collect::<Vec<_>>();
    // Only a miss can fail the second read. Only key 8 can fail the third.
    let [
        (Home::Root(0), first, ArrayBounds::InRange),
        (Home::Root(0), second, ArrayBounds::Exact(2)),
        (Home::Root(1), last, ArrayBounds::Exact(1)),
    ] = accesses[..]
    else {
        panic!("unexpected array accesses {accesses:?}");
    };
    assert_eq!(last, first);
    definitions(
        &body,
        [select.dst[0], select.dst[1], first, second],
        [1, 2, 1, 2],
    );
}

#[test]
fn editing_between_shared_switch_targets_splits_only_the_changed_offsets() {
    let cancel = CancellationToken::default();
    let mut program = program();
    add_body(&mut program, 0, "switches", I32);
    let body = program.functions.last_mut().unwrap();
    body.switches.push(SwitchTable {
        default: 2,
        cases: vec![SwitchCase {
            choice: TypedConstant {
                ty: I32,
                value: ConstantOperand::I32(1),
            },
            offset: 1,
        }],
    });
    for _ in 0..2 {
        emit(body, Opcode::Switch, Operands::Index { reg: 0, index: 0 });
        emit(body, Opcode::Trap, Operands::None);
    }
    emit(body, Opcode::ReturnScalar, Operands::A { a: 0 });
    rewrite(body, &cancel, |op| {
        let item = (op.opcode, op.operands);
        if op.start_pc == 1 {
            vec![item, item]
        } else {
            vec![item]
        }
    })
    .unwrap();
    assert_eq!(body.switches.len(), 2);
    for (pc, index) in [(0, 0), (3, 1)] {
        let op = decode_at(&body.words, pc).unwrap();
        assert_eq!(op.opcode, Opcode::Switch);
        assert_eq!(op.operands, Operands::Index { reg: 0, index });
    }
    assert_eq!(body.switches[0].default, 3);
    assert_eq!(body.switches[1].default, 2);
    for table in &body.switches {
        assert_eq!(table.cases[0].offset, 1);
    }
}
