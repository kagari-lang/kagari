use super::{add_body, emit, module, program};
use crate::{
    evidence::project_evidence,
    native::{jit::project, scalar::ProjectionError},
    program::{
        CompactProgram, ConstantOperand, ModuleRef, Origin, PcOrigin, SlotType, SwitchCase,
        SwitchTable, TypedConstant,
    },
    verify::VerifiedCompactProgram,
    word::{
        Opcode, Operands, ResultSlot, encode,
        hashing::HashInput,
        numeric::{NumericBinaryOp, NumericOp},
    },
};
use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
use kagari_exec::{
    abi::representation::ValueType,
    declarations::{FnDecl, TraitDef, callable::CallableImplementation},
    exec_types::{GeneratedEntry, PublicItem, bridges::ProtocolHelper, named::NamedContract},
    ids::FunctionRef,
    jit::{ScalarCondition, ScalarInstruction, ScalarOperand, ScalarTerminator},
    numeric_exec::{
        NumericConversion,
        payload::operation::{FloatOperation, FloatType, ScalarOperation, ShiftKind},
    },
    updates::BodyClassification,
};
use kagari_types::{
    declaration::{FnSignatureCore, Param},
    integer::IntegerOp,
    language::Protocol,
    scalar::{
        BuiltinType::{Bool, Char, F32, F64, I16, I32, I64, Never, String, U8, U32, U64, Unit},
        IntegerType,
    },
    ty::Ty,
};

#[test]
fn jit_projection_retains_verified_bank_order_bits_and_word_pcs() {
    const NAN_BITS: u64 = 0xfff8_0000_0000_0042;
    const I64_BITS: u64 = 0x8000_0000_0000_0007;
    let cancel = CancellationToken::default();
    let mut program = program();
    program.modules[0].dependencies.push(ModuleRef::new(1));
    program.modules.push(module("owner"));
    add_body(&mut program, 1, "scalar", F64);
    add_body(&mut program, 0, "caller", Unit);
    add_body(&mut program, 0, "callee", Unit);
    program.modules[1].constants = vec![
        TypedConstant {
            ty: I64,
            value: ConstantOperand::I64(I64_BITS as i64),
        },
        TypedConstant {
            ty: F64,
            value: ConstantOperand::F64(f64::from_bits(NAN_BITS)),
        },
    ];
    let NamedContract::Function(declaration) =
        &mut program.modules[1].contract.named_declarations[0].contract
    else {
        panic!("function fixture")
    };
    declaration.signature.params = [Bool, I64, Unit, F64, I32]
        .into_iter()
        .enumerate()
        .map(|(index, ty)| Param {
            name: format!("arg{index}"),
            ty: Ty::builtin(ty),
            mutable: false,
        })
        .collect();
    let body = &mut program.functions[0];
    body.signature.params = declaration
        .signature
        .params
        .iter()
        .map(|param| param.ty.clone())
        .collect();
    program.update_evidence.bodies[0].signature = body.signature.clone();
    body.scalars = body
        .signature
        .params
        .iter()
        .cloned()
        .chain([I64, I32, F64].map(Ty::builtin))
        .map(SlotType::Value)
        .collect();
    for (opcode, operands) in [
        (Opcode::Poll, Operands::None),
        (Opcode::LoadConstWide, Operands::Index { reg: 5, index: 0 }),
        (Opcode::AddI64, Operands::Abc { a: 5, b: 1, c: 5 }),
        (Opcode::LoadImmI, Operands::Imm { dst: 6, imm: -7 }),
        (
            Opcode::SubI32Imm,
            Operands::AluImm {
                dst: 6,
                lhs: 4,
                imm: -3,
            },
        ),
        (Opcode::LoadConst, Operands::Index { reg: 7, index: 1 }),
        (
            Opcode::NumericBinary,
            Operands::Numeric {
                dst: 7,
                lhs: 3,
                rhs: Some(7),
                op: NumericOp::Binary {
                    op: NumericBinaryOp::Mul,
                    input: F64,
                    rhs: F64,
                },
            },
        ),
        (Opcode::MoveScalar, Operands::Ab { a: 3, b: 7 }),
        (Opcode::ReturnScalar, Operands::A { a: 3 }),
    ] {
        emit(body, opcode, operands);
    }

    emit(
        &mut program.functions[1],
        Opcode::CallDirect,
        Operands::CallDirect {
            ref_base: 0,
            scalar_base: 0,
            result: ResultSlot::Unit,
            target: 2,
        },
    );
    for body in &mut program.functions[1..] {
        emit(body, Opcode::ReturnUnit, Operands::None);
    }
    project_evidence(&mut program, &cancel).unwrap();
    let program = VerifiedCompactProgram::new(program, &cancel).unwrap();
    let id = FunctionRef::new(0);
    let body = project(&program, id, &cancel).unwrap().unwrap();
    assert_eq!(
        body.slots,
        [
            ValueType::Bool,
            ValueType::I64,
            ValueType::Unit,
            ValueType::F64,
            ValueType::I32,
            ValueType::I64,
            ValueType::I32,
            ValueType::F64
        ]
    );
    assert_eq!(body.param_count, 5);
    let [block] = body.blocks.as_slice() else {
        panic!("expected one straight-line block");
    };
    assert!(matches!(
        block.terminator,
        ScalarTerminator::Return {
            pc: 10,
            value: Some(3)
        }
    ));
    assert!(matches!(
        block.instructions.as_slice(),
        [
            ScalarInstruction::Poll { pc: 0 },
            ScalarInstruction::Constant {
                dst: 5,
                bits: I64_BITS
            },
            ScalarInstruction::Numeric {
                pc: 3,
                op: ScalarOperation::Integer {
                    domain: IntegerType::I64,
                    op: IntegerOp::CheckedAdd
                },
                dst: 5,
                lhs: ScalarOperand::Slot(1),
                rhs: Some(ScalarOperand::Slot(5))
            },
            ScalarInstruction::Constant {
                dst: 6,
                bits: 0xffff_ffff_ffff_fff9
            },
            ScalarInstruction::Numeric {
                pc: 5,
                op: ScalarOperation::Integer {
                    domain: IntegerType::I32,
                    op: IntegerOp::CheckedSub
                },
                dst: 6,
                lhs: ScalarOperand::Slot(4),
                rhs: Some(ScalarOperand::Immediate(-3))
            },
            ScalarInstruction::Constant {
                dst: 7,
                bits: NAN_BITS
            },
            ScalarInstruction::Numeric {
                pc: 7,
                op: ScalarOperation::Float {
                    domain: FloatType::F64,
                    op: FloatOperation::Mul
                },
                dst: 7,
                lhs: ScalarOperand::Slot(3),
                rhs: Some(ScalarOperand::Slot(7))
            },
            ScalarInstruction::Copy { dst: 3, src: 7 },
        ]
    ));
    let caller = project(&program, FunctionRef::new(1), &cancel)
        .unwrap()
        .unwrap();
    assert_eq!(caller.outgoing_scalars, 0);
    let [call] = caller.blocks.as_slice() else {
        panic!("expected one call and return block");
    };
    assert!(matches!(
        call.instructions.as_slice(),
        [ScalarInstruction::Call {
            pc: 0,
            arg_base: 0,
            arg_count: 0,
            result: None,
            self_tail: false,
        }]
    ));
    assert!(matches!(
        call.terminator,
        ScalarTerminator::Return { pc: 2, value: None }
    ));
    let unit = project(&program, FunctionRef::new(2), &cancel)
        .unwrap()
        .unwrap();
    assert_eq!(unit.param_count, 0);
    let [block] = unit.blocks.as_slice() else {
        panic!("expected one unit return block");
    };
    assert!(matches!(
        block.terminator,
        ScalarTerminator::Return { pc: 0, value: None }
    ));
    assert!(block.instructions.is_empty());

    let unknown = FunctionRef::new(3);
    assert!(
        matches!(project(&program, unknown, &cancel), Err(ProjectionError::Function(actual)) if actual == unknown)
    );
    cancel.cancel();
    assert!(matches!(
        project(&program, id, &cancel),
        Err(ProjectionError::Cancelled)
    ));
}

#[test]
fn jit_projection_preserves_scalar_calls_and_stages_managed_helper_calls() {
    let cancel = CancellationToken::default();
    let mut program = program();
    add_hash_contract(&mut program);
    add_body(&mut program, 0, "caller", I64);
    add_body(&mut program, 0, "mixed", I32);
    let mut helper = add_body(&mut program, 0, "hash_helper", I64);
    program.modules[0]
        .contract
        .named_declarations
        .pop()
        .unwrap();
    program.update_evidence.sources.pop().unwrap();
    helper.declaration = DefinitionId::root(program.modules[0].identity.clone()).unwrap();
    helper.generated = Some(
        GeneratedEntry::ProtocolHelper(ProtocolHelper::Closed {
            protocol: Protocol::Hash,
            receiver: Ty::builtin(I32),
            interface: None,
        })
        .into(),
    );

    program.modules[0].constants.push(TypedConstant {
        ty: String,
        value: ConstantOperand::Str("managed".into()),
    });
    let mixed = &mut program.functions[1];
    mixed.refs.push(SlotType::Value(Ty::builtin(String)));
    mixed.scalars = [I32, I64].map(|ty| SlotType::Value(Ty::builtin(ty))).into();
    mixed.max_out_scalars = 1;
    emit(
        mixed,
        Opcode::LoadString,
        Operands::Index { reg: 0, index: 0 },
    );
    emit(mixed, Opcode::LoadImmI, Operands::Imm { dst: 0, imm: 7 });
    emit(mixed, Opcode::MoveToOutScalar, Operands::Ab { a: 2, b: 0 });
    emit(
        mixed,
        Opcode::CallHelper,
        Operands::CallDirect {
            ref_base: 0,
            scalar_base: 2,
            result: ResultSlot::Scalar(1),
            target: 2,
        },
    );
    emit(mixed, Opcode::ReturnScalar, Operands::A { a: 0 });

    let hash = &mut program.functions[2];
    hash.identity = helper.clone();
    hash.signature.params.push(Ty::builtin(I32));
    hash.scalars = [I32, I64].map(|ty| SlotType::Value(Ty::builtin(ty))).into();
    let evidence = &mut program.update_evidence.bodies[2];
    evidence.requirement.origin = helper.clone();
    evidence.classification = BodyClassification::IntrinsicAdapter(helper);
    evidence.signature = hash.signature.clone();
    emit(
        hash,
        Opcode::HashValue,
        Operands::Abc {
            a: 1,
            b: 0,
            c: HashInput::Scalar(I32).encode().unwrap(),
        },
    );
    emit(hash, Opcode::ReturnScalar, Operands::A { a: 1 });

    let caller = &mut program.functions[0];
    caller.scalars = vec![SlotType::Value(Ty::builtin(I32)); 257];
    caller.scalars[1] = SlotType::Value(Ty::builtin(I64));
    caller.max_out_scalars = 2;
    emit(
        caller,
        Opcode::CallDirect,
        Operands::CallDirect {
            ref_base: 0,
            scalar_base: 0,
            result: ResultSlot::Scalar(0),
            target: 1,
        },
    );
    emit(
        caller,
        Opcode::MoveToOutScalar,
        Operands::Ab { a: 258, b: 0 },
    );
    emit(
        caller,
        Opcode::CallHelper,
        Operands::CallDirect {
            ref_base: 0,
            scalar_base: 258,
            result: ResultSlot::Scalar(1),
            target: 2,
        },
    );
    emit(caller, Opcode::ReturnScalar, Operands::A { a: 1 });

    project_evidence(&mut program, &cancel).unwrap();
    let program = VerifiedCompactProgram::new(program, &cancel).unwrap();
    let body = project(&program, FunctionRef::new(0), &cancel)
        .unwrap()
        .unwrap();
    assert_eq!(body.outgoing_scalars, 2);
    let [block] = body.blocks.as_slice() else {
        panic!("expected one straight-line block");
    };
    assert!(matches!(
        block.instructions.as_slice(),
        [
            ScalarInstruction::Call {
                pc: 0,
                arg_base: 0,
                arg_count: 0,
                result: Some(0),
                self_tail: false,
            },
            ScalarInstruction::Stage {
                outgoing: 1,
                src: 0
            },
            ScalarInstruction::Call {
                pc: 4,
                arg_base: 1,
                arg_count: 1,
                result: Some(1),
                self_tail: false,
            },
        ]
    ));
    assert!(matches!(
        block.terminator,
        ScalarTerminator::Return {
            pc: 7,
            value: Some(1)
        }
    ));
    let mixed = project(&program, FunctionRef::new(1), &cancel)
        .unwrap()
        .unwrap();
    assert_eq!(
        mixed.blocks[0].instructions,
        [
            effect(0, [None, None], None),
            ScalarInstruction::Constant { dst: 0, bits: 7 },
            effect(2, [Some(0), None], None),
            ScalarInstruction::CallWithBanks {
                pc: 3,
                scalar_result: Some(1)
            },
        ]
    );
    // HashValue still needs the interpreter; neither call requires a JIT callee.
    assert!(
        project(&program, FunctionRef::new(2), &cancel)
            .unwrap()
            .is_none()
    );
}

#[test]
fn jit_projection_marshals_only_scalar_locals_and_returns_refs_by_pc() {
    let cancel = CancellationToken::default();
    let mut program = program();
    add_body(&mut program, 0, "managed", String);
    let params = [String, I32, String, U64];
    let NamedContract::Function(declaration) =
        &mut program.modules[0].contract.named_declarations[0].contract
    else {
        panic!("function fixture");
    };
    declaration.signature.params = ["text", "value", "other", "count"]
        .into_iter()
        .zip(params)
        .map(|(name, ty)| Param {
            name: name.into(),
            ty: Ty::builtin(ty),
            mutable: false,
        })
        .collect();
    let function = &mut program.functions[0];
    function.signature.params = params.map(Ty::builtin).into();
    program.update_evidence.bodies[0].signature = function.signature.clone();
    function.refs = [
        Ty::builtin(String),
        Ty::builtin(String),
        Ty::array(Box::new(Ty::builtin(I32))),
        Ty::array(Box::new(Ty::builtin(String))),
        Ty::builtin(String),
    ]
    .map(SlotType::Value)
    .into();
    function.scalars = [I32, U64, Bool, I32]
        .map(|ty| SlotType::Value(Ty::builtin(ty)))
        .into();
    function.max_out_refs = 2;
    function.max_out_scalars = 2;
    let abc = |a, b, c| Operands::Abc { a, b, c };
    for (opcode, operands) in [
        (Opcode::LoadImmI, Operands::Imm { dst: 3, imm: 0 }),
        (Opcode::MoveRef, Operands::Ab { a: 4, b: 0 }),
        (Opcode::MoveToOutScalar, Operands::Ab { a: 4, b: 0 }),
        (
            Opcode::MakeArrayScalar,
            Operands::MakeArray {
                dst: 2,
                base: 4,
                count: 1,
            },
        ),
        (Opcode::ArraySetScalar, abc(2, 3, 0)),
        (Opcode::ArrayGetScalar, abc(2, 3, 0)),
        (Opcode::ArrayRepeatScalar, abc(2, 0, 1)),
        (Opcode::ArrayRepeatRef, abc(3, 4, 1)),
        (Opcode::ArraySetRef, abc(3, 3, 1)),
        (Opcode::ArrayGetRef, abc(3, 3, 4)),
        (Opcode::StringEq, abc(2, 4, 0)),
        (
            Opcode::JumpIfTrue,
            Operands::Branch {
                condition: 2,
                offset: 8,
            },
        ),
        (Opcode::MoveToOutRef, Operands::Ab { a: 5, b: 4 }),
        (Opcode::MoveToOutScalar, Operands::Ab { a: 4, b: 0 }),
        (Opcode::MoveToOutRef, Operands::Ab { a: 6, b: 1 }),
        (Opcode::MoveToOutScalar, Operands::Ab { a: 5, b: 1 }),
        (
            Opcode::CallDirect,
            Operands::CallDirect {
                ref_base: 5,
                scalar_base: 4,
                result: ResultSlot::Ref(4),
                target: 0,
            },
        ),
        (Opcode::ReturnRef, Operands::A { a: 4 }),
        (Opcode::ReturnRef, Operands::A { a: 0 }),
    ] {
        emit(function, opcode, operands);
    }
    project_evidence(&mut program, &cancel).unwrap();
    let program = VerifiedCompactProgram::new(program, &cancel).unwrap();
    let body = project(&program, FunctionRef::new(0), &cancel)
        .unwrap()
        .unwrap();
    assert_eq!(body.param_count, 2);
    assert_eq!(body.outgoing_scalars, 2);
    let [entry, base, recursive] = body.blocks.as_slice() else {
        panic!("expected entry, base case, and recursive block");
    };
    assert_eq!(
        entry.instructions,
        [
            ScalarInstruction::Constant { dst: 3, bits: 0 },
            effect(1, [None, None], None),
            effect(2, [Some(0), None], None),
            effect(3, [None, None], None),
            effect(5, [Some(3), Some(0)], None),
            effect(6, [Some(3), None], Some(0)),
            effect(7, [Some(0), Some(1)], None),
            effect(8, [Some(1), None], None),
            effect(9, [Some(3), None], None),
            effect(10, [Some(3), None], None),
            effect(11, [None, None], Some(2)),
        ]
    );
    assert_eq!(
        recursive.instructions,
        [
            effect(13, [None, None], None),
            effect(14, [Some(0), None], None),
            effect(15, [None, None], None),
            effect(16, [Some(1), None], None),
            ScalarInstruction::CallWithBanks {
                pc: 17,
                scalar_result: None
            },
        ]
    );
    assert_eq!(recursive.terminator, ScalarTerminator::ReturnRef { pc: 19 });
    assert_eq!(base.terminator, ScalarTerminator::ReturnRef { pc: 20 });
}

#[test]
fn jit_projection_uses_only_certified_self_tail_sites_and_keeps_the_return() {
    let cancel = CancellationToken::default();
    let mut program = program();
    add_body(&mut program, 0, "recur", I32);
    let NamedContract::Function(declaration) =
        &mut program.modules[0].contract.named_declarations[0].contract
    else {
        panic!("function fixture");
    };
    declaration.signature.params = [("done", Bool), ("value", I32)]
        .map(|(name, ty)| Param {
            name: name.into(),
            ty: Ty::builtin(ty),
            mutable: false,
        })
        .into();
    let body = &mut program.functions[0];
    body.signature.params = [Bool, I32].map(Ty::builtin).into();
    program.update_evidence.bodies[0].signature = body.signature.clone();
    body.scalars = [Bool, I32]
        .map(|ty| SlotType::Value(Ty::builtin(ty)))
        .into();
    body.max_out_scalars = 2;
    emit(
        body,
        Opcode::JumpIfTrue,
        Operands::Branch {
            condition: 0,
            offset: 6,
        },
    );
    emit(body, Opcode::MoveToOutScalar, Operands::Ab { a: 2, b: 0 });
    emit(body, Opcode::MoveToOutScalar, Operands::Ab { a: 3, b: 1 });
    emit(
        body,
        Opcode::CallDirect,
        Operands::CallDirect {
            ref_base: 0,
            scalar_base: 2,
            result: ResultSlot::Scalar(1),
            target: 0,
        },
    );
    emit(body, Opcode::ReturnScalar, Operands::A { a: 1 });
    emit(body, Opcode::ReturnScalar, Operands::A { a: 1 });

    project_evidence(&mut program, &cancel).unwrap();
    let id = FunctionRef::new(0);
    let sealed = VerifiedCompactProgram::new(program.clone(), &cancel).unwrap();
    let body = project(&sealed, id, &cancel).unwrap().unwrap();
    let [_, _, recursive] = body.blocks.as_slice() else {
        panic!("expected entry, base case, and recursive block");
    };
    assert_eq!(
        recursive.instructions,
        [
            ScalarInstruction::Stage {
                outgoing: 0,
                src: 0
            },
            ScalarInstruction::Stage {
                outgoing: 1,
                src: 1
            },
            ScalarInstruction::Call {
                pc: 3,
                arg_base: 0,
                arg_count: 2,
                result: Some(1),
                self_tail: true,
            },
        ]
    );
    assert!(matches!(
        recursive.terminator,
        ScalarTerminator::Return {
            pc: 5,
            value: Some(1)
        }
    ));

    // A branch into the same fallback return revokes tail eligibility even
    // though the direct self-call and adjacent return remain byte-for-byte equal.
    program.functions[0].words[0] = encode(
        Opcode::JumpIfTrue,
        Operands::Branch {
            condition: 0,
            offset: 5,
        },
    )
    .unwrap()
    .as_words()[0];
    project_evidence(&mut program, &cancel).unwrap();
    let sealed = VerifiedCompactProgram::new(program, &cancel).unwrap();
    let body = project(&sealed, id, &cancel).unwrap().unwrap();
    let [_, ret, recursive] = body.blocks.as_slice() else {
        panic!("expected entry, shared return, and recursive block");
    };
    assert!(matches!(
        recursive.instructions.last(),
        Some(ScalarInstruction::Call {
            pc: 3,
            self_tail: false,
            ..
        })
    ));
    assert!(matches!(
        recursive.terminator,
        ScalarTerminator::Jump {
            target: 1,
            poll: None
        }
    ));
    assert!(matches!(
        ret.terminator,
        ScalarTerminator::Return {
            pc: 5,
            value: Some(1)
        }
    ));
}

#[test]
fn jit_projection_uses_shared_numeric_domains_for_narrow_and_specialized_ops() {
    let cancel = CancellationToken::default();
    let mut program = program();
    add_body(&mut program, 0, "numeric", I16);
    program.modules[0].constants = vec![
        TypedConstant {
            ty: U8,
            value: ConstantOperand::I64(240),
        },
        TypedConstant {
            ty: U32,
            value: ConstantOperand::I64(4),
        },
        TypedConstant {
            ty: F32,
            value: ConstantOperand::F32(-0.0),
        },
    ];
    let body = &mut program.functions[0];
    body.scalars = [U8, U32, F32, I16, I32]
        .map(|ty| SlotType::Value(Ty::builtin(ty)))
        .into();
    for (opcode, operands) in [
        (Opcode::LoadConst, Operands::Index { reg: 0, index: 0 }),
        (Opcode::LoadConst, Operands::Index { reg: 1, index: 1 }),
        (Opcode::LoadConst, Operands::Index { reg: 2, index: 2 }),
        (
            Opcode::NumericBinary,
            Operands::Numeric {
                dst: 0,
                lhs: 0,
                rhs: Some(0),
                op: NumericOp::Binary {
                    op: NumericBinaryOp::BitXor,
                    input: U8,
                    rhs: U8,
                },
            },
        ),
        (
            Opcode::NumericBinary,
            Operands::Numeric {
                dst: 0,
                lhs: 0,
                rhs: Some(1),
                op: NumericOp::Binary {
                    op: NumericBinaryOp::Shr,
                    input: U8,
                    rhs: U32,
                },
            },
        ),
        (
            Opcode::NumericConvert,
            Operands::Numeric {
                dst: 3,
                lhs: 2,
                rhs: None,
                op: NumericOp::Convert(NumericConversion {
                    source: F32,
                    target: I16,
                }),
            },
        ),
        (
            Opcode::NumericUnary,
            Operands::Numeric {
                dst: 3,
                lhs: 3,
                rhs: None,
                op: NumericOp::Neg(I16),
            },
        ),
        (Opcode::LoadImmI, Operands::Imm { dst: 4, imm: -7 }),
        (
            Opcode::RemI32Imm,
            Operands::AluImm {
                dst: 4,
                lhs: 4,
                imm: 3,
            },
        ),
        (Opcode::ReturnScalar, Operands::A { a: 3 }),
    ] {
        emit(body, opcode, operands);
    }
    project_evidence(&mut program, &cancel).unwrap();
    let program = VerifiedCompactProgram::new(program, &cancel).unwrap();
    let body = project(&program, FunctionRef::new(0), &cancel)
        .unwrap()
        .unwrap();
    assert_eq!(
        body.slots,
        [
            ValueType::I64,
            ValueType::I64,
            ValueType::F32,
            ValueType::I32,
            ValueType::I32
        ]
    );
    let [block] = body.blocks.as_slice() else {
        panic!("expected one numeric block");
    };
    assert!(matches!(
        block.instructions.as_slice(),
        [
            ScalarInstruction::Constant { dst: 0, bits: 240 },
            ScalarInstruction::Constant { dst: 1, bits: 4 },
            ScalarInstruction::Constant {
                dst: 2,
                bits: 0x8000_0000
            },
            ScalarInstruction::Numeric {
                pc: 3,
                dst: 0,
                op: ScalarOperation::Integer {
                    domain: IntegerType::U8,
                    op: IntegerOp::BitXor
                },
                lhs: ScalarOperand::Slot(0),
                rhs: Some(ScalarOperand::Slot(0)),
            },
            ScalarInstruction::Numeric {
                pc: 5,
                dst: 0,
                op: ScalarOperation::Shift {
                    kind: ShiftKind::U8Shr,
                    count_domain: IntegerType::U32
                },
                lhs: ScalarOperand::Slot(0),
                rhs: Some(ScalarOperand::Slot(1)),
            },
            ScalarInstruction::Numeric {
                pc: 7,
                dst: 3,
                op: ScalarOperation::FloatToInteger {
                    source: FloatType::F32,
                    target: IntegerType::I16
                },
                lhs: ScalarOperand::Slot(2),
                rhs: None,
            },
            ScalarInstruction::Numeric {
                pc: 9,
                dst: 3,
                op: ScalarOperation::Integer {
                    domain: IntegerType::I16,
                    op: IntegerOp::CheckedSub
                },
                lhs: ScalarOperand::Immediate(0),
                rhs: Some(ScalarOperand::Slot(3)),
            },
            ScalarInstruction::Constant { dst: 4, .. },
            ScalarInstruction::Numeric {
                pc: 12,
                dst: 4,
                op: ScalarOperation::Integer {
                    domain: IntegerType::I32,
                    op: IntegerOp::CheckedRem
                },
                lhs: ScalarOperand::Slot(4),
                rhs: Some(ScalarOperand::Immediate(3)),
            },
        ]
    ));
}

#[test]
fn jit_projection_compacts_raw_branches_and_skips_a_dead_unsupported_op() {
    let cancel = CancellationToken::default();
    let mut program = program();
    add_hash_contract(&mut program);
    add_body(&mut program, 0, "loop", I32);
    let body = &mut program.functions[0];
    body.scalars = [I32, I32, Bool, I64]
        .map(|ty| SlotType::Value(Ty::builtin(ty)))
        .into();
    for (pc, opcode, operands) in [
        (0, Opcode::LoadImmI, Operands::Imm { dst: 0, imm: 0 }),
        (1, Opcode::LoadImmI, Operands::Imm { dst: 1, imm: 10 }),
        (2, Opcode::JumpLong, Operands::Jump { offset: 4 }),
        (
            4,
            Opcode::HashValue,
            Operands::Abc {
                a: 3,
                b: 0,
                c: HashInput::Scalar(I32).encode().unwrap(),
            },
        ),
        (5, Opcode::Poll, Operands::None),
        (6, Opcode::LtI32, Operands::Abc { a: 2, b: 0, c: 1 }),
        (
            7,
            Opcode::JumpIfFalseLong,
            Operands::Branch {
                condition: 2,
                offset: 10,
            },
        ),
        (
            9,
            Opcode::JumpIfLtI32,
            Operands::CompareBranch {
                lhs: 0,
                rhs: 1,
                invert: true,
                offset: 8,
            },
        ),
        (
            11,
            Opcode::JumpIfLtI32Imm,
            Operands::CompareBranchImm {
                lhs: 0,
                imm: -3,
                invert: false,
                offset: 4,
            },
        ),
        (
            13,
            Opcode::ForLoopI32,
            Operands::ForLoop {
                index: 0,
                limit: 1,
                step: -2,
                offset: -7,
            },
        ),
        (15, Opcode::JumpBackLong, Operands::Jump { offset: -9 }),
        (17, Opcode::ReturnScalar, Operands::A { a: 0 }),
    ] {
        assert_eq!(body.words.len(), pc);
        emit(body, opcode, operands);
        if opcode == Opcode::ForLoopI32 {
            body.debug.origins.push(PcOrigin {
                pc: 14,
                origin: Origin::Synthetic,
            });
        }
    }
    project_evidence(&mut program, &cancel).unwrap();
    let program = VerifiedCompactProgram::new(program, &cancel).unwrap();
    let body = project(&program, FunctionRef::new(0), &cancel)
        .unwrap()
        .unwrap();
    let [entry, header, ret, compare, immediate, back, step] = body.blocks.as_slice() else {
        panic!("expected only the seven reachable blocks");
    };
    assert_eq!(entry.instructions.len(), 2);
    assert!(matches!(
        entry.terminator,
        ScalarTerminator::Jump {
            target: 1,
            poll: None
        }
    ));
    assert!(matches!(
        header.instructions.as_slice(),
        [ScalarInstruction::Numeric { pc: 6, .. }]
    ));
    assert!(matches!(
        header.terminator,
        ScalarTerminator::Branch {
            condition: ScalarCondition::Truthy(2),
            yes: 3,
            no: 2
        }
    ));
    assert!(matches!(
        ret.terminator,
        ScalarTerminator::Return {
            pc: 17,
            value: Some(0)
        }
    ));
    assert!(matches!(
        compare.terminator,
        ScalarTerminator::Branch {
            condition: ScalarCondition::LessI32 {
                lhs: 0,
                rhs: ScalarOperand::Slot(1)
            },
            yes: 4,
            no: 2,
        }
    ));
    assert!(matches!(
        immediate.terminator,
        ScalarTerminator::Branch {
            condition: ScalarCondition::LessI32 {
                lhs: 0,
                rhs: ScalarOperand::Immediate(-3)
            },
            yes: 5,
            no: 6,
        }
    ));
    assert!(matches!(
        back.terminator,
        ScalarTerminator::Jump {
            target: 1,
            poll: Some(15)
        }
    ));
    assert!(matches!(
        step.terminator,
        ScalarTerminator::ForLoop {
            pc: 13,
            index: 0,
            limit: 1,
            step: -2,
            back: 1,
            exit: 5
        }
    ));
}

#[test]
fn jit_projection_keeps_wide_loop_step_pc_and_splits_an_implicit_fallthrough() {
    let cancel = CancellationToken::default();
    let mut program = program();
    add_body(&mut program, 0, "never_returns", Never);
    add_body(&mut program, 0, "trap", Never);
    emit(&mut program.functions[1], Opcode::Trap, Operands::None);
    program.modules[0].constants.push(TypedConstant {
        ty: I64,
        value: ConstantOperand::I64(7),
    });
    let body = &mut program.functions[0];
    body.scalars = vec![SlotType::Value(Ty::builtin(I64)); 257];
    emit(
        body,
        Opcode::LoadConst,
        Operands::Index { reg: 256, index: 0 },
    );
    emit(
        body,
        Opcode::LoadConst,
        Operands::Index { reg: 0, index: 0 },
    );
    emit(body, Opcode::Poll, Operands::None);
    emit(
        body,
        Opcode::ForLoopI64,
        Operands::ForLoop {
            index: 256,
            limit: 0,
            step: 3,
            offset: -1,
        },
    );
    body.debug.origins.push(PcOrigin {
        pc: 6,
        origin: Origin::Synthetic,
    });
    emit(
        body,
        Opcode::CallDirect,
        Operands::CallDirect {
            ref_base: 0,
            scalar_base: 0,
            result: ResultSlot::Unit,
            target: 1,
        },
    );
    emit(body, Opcode::Trap, Operands::None);
    project_evidence(&mut program, &cancel).unwrap();
    let program = VerifiedCompactProgram::new(program, &cancel).unwrap();
    let id = FunctionRef::new(0);
    let body = project(&program, id, &cancel).unwrap().unwrap();
    let [entry, loop_body, exit] = body.blocks.as_slice() else {
        panic!("expected the loop target to split entry");
    };
    assert_eq!(entry.instructions.len(), 2);
    assert!(matches!(
        entry.terminator,
        ScalarTerminator::Jump {
            target: 1,
            poll: None
        }
    ));
    assert!(matches!(
        loop_body.instructions.as_slice(),
        [ScalarInstruction::Poll { pc: 3 }]
    ));
    assert!(matches!(
        loop_body.terminator,
        ScalarTerminator::ForLoop {
            pc: 4,
            index: 256,
            limit: 0,
            step: 3,
            back: 1,
            exit: 2
        }
    ));
    assert!(matches!(
        exit.instructions.as_slice(),
        [ScalarInstruction::Call {
            pc: 7,
            arg_base: 0,
            arg_count: 0,
            result: None,
            self_tail: false,
        }]
    ));
    assert!(matches!(exit.terminator, ScalarTerminator::Trap { pc: 9 }));
}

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
        let body = project(&program, FunctionRef::new(id), &cancel)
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
            [ScalarInstruction::Constant {
                dst: 1,
                bits: 0x1_f980
            }]
        ));
        assert!(matches!(
            case.terminator,
            ScalarTerminator::Return {
                pc: 3,
                value: Some(1)
            }
        ));
    }
}

fn effect(pc: usize, inputs: [Option<u32>; 2], output: Option<u32>) -> ScalarInstruction {
    ScalarInstruction::Effect { pc, inputs, output }
}

fn add_hash_contract(program: &mut CompactProgram) {
    let protocol = Protocol::Hash;
    let mut owner = module("hash");
    owner.identity = protocol.module();
    owner
        .contract
        .public_items
        .push(PublicItem::Trait(TraitDef {
            name: protocol.name().into(),
            associated_consts: vec![],
            associated_types: vec![],
            supertraits: vec![],
            generic_params: vec![],
            bounds: vec![],
            methods: vec![FnDecl {
                signature: FnSignatureCore {
                    name: "hash".into(),
                    generic_params: vec![],
                    bounds: vec![],
                    params: vec![Param {
                        name: "self".into(),
                        ty: Ty::self_type(protocol.definition()),
                        mutable: false,
                    }],
                    return_type: Ty::builtin(I64),
                },
                implementation: CallableImplementation::Required,
                host_policy: None,
                method_policy: Default::default(),
            }],
            conversion_adapter: None,
        }));
    let dependency = ModuleRef::new(program.modules.len());
    program.modules[0].dependencies.push(dependency);
    program.modules.push(owner);
}
