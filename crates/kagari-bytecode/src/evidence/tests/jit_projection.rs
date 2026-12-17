mod managed;
mod switches;

use super::{add_body, emit, module, program};
use crate::{
    evidence::project_evidence,
    native::{
        jit::{
            CallPolicy::{Canonical, Inline},
            project,
        },
        scalar::ProjectionError,
    },
    program::{CompactProgram, ConstantOperand, ModuleRef, Origin, PcOrigin, TypedConstant},
    verify::VerifiedCompactProgram,
    word::{
        Opcode, Operands, ResultSlot, encode,
        hashing::HashInput,
        numeric::{NumericBinaryOp, NumericOp},
    },
};
use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
use kagari_exec::{
    abi::{
        native_call::EXECUTION_CANCELLATION,
        representation::{SlotType, ValueType},
    },
    declarations::{FnDecl, TraitDef, callable::CallableImplementation},
    exec_types::{GeneratedEntry, PublicItem, bridges::ProtocolHelper, named::NamedContract},
    ids::FunctionRef,
    jit::{
        CallArgs, CallSite, CallTarget, Home, JitBody, JitInstruction, JitSlot, JumpKind,
        ScalarCondition, ScalarOperand, ScalarSnapshot, ScalarTerminator,
    },
    numeric_exec::{
        NumericConversion,
        payload::operation::{FloatType, ScalarOperation, ShiftKind},
    },
    operations::LoopPredicate,
    protocol_exec::hashing::ScalarHash,
    updates::BodyClassification,
};
use kagari_types::{
    arithmetic::IntegerBinaryOp,
    declaration::{FnSignatureCore, Param},
    language::Protocol,
    scalar::{
        BuiltinType::{Bool, F32, F64, I16, I32, I64, Never, String, U8, U32, U64, Unit},
        IntegerType,
    },
    ty::Ty,
};

// Different definitions may share a recovery slot, never an SSA identity.
fn definitions<const N: usize>(body: &JitBody, mut ids: [u32; N], homes: [u16; N]) {
    assert_eq!(
        ids.map(|id| body.ssa.homes[id as usize]),
        homes.map(Home::Scalar)
    );
    ids.sort_unstable();
    assert!(ids.windows(2).all(|pair| pair[0] != pair[1]), "{ids:?}");
}

// Observe the ordered bindings on every projected edge, independently
// of how a block stores or shares its parameter and argument lists.
fn bindings(body: &JitBody) -> Vec<(usize, u32, u32, u32)> {
    let mut result = Vec::new();
    for (to, block) in body.blocks.iter().enumerate() {
        let Some(join) = block.parameters.get(&body.ssa.joins) else {
            continue;
        };
        for &from in join.predecessors() {
            let mut params = join.parameters();
            for (id, value) in join.inputs(from).expect("incoming arguments") {
                assert_eq!(params.next(), Some(id));
                result.push((to, from, id, value));
            }
            assert_eq!(params.next(), None);
        }
    }
    result
}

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
    let body = project(&program, id, Canonical, &cancel).unwrap().unwrap();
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
    let [
        JitInstruction::Constant {
            dst: wide,
            bits: I64_BITS,
        },
        JitInstruction::Numeric {
            fits: false,
            pc: 2,
            op:
                ScalarOperation::Integer {
                    domain: IntegerType::I64,
                    op: IntegerBinaryOp::Add,
                },
            dst: sum,
            lhs: ScalarOperand::Slot(1),
            rhs: Some(ScalarOperand::Slot(addend)),
        },
        JitInstruction::Constant {
            dst: negative,
            bits: 0xffff_ffff_ffff_fff9,
        },
        JitInstruction::Numeric {
            fits: false,
            pc: 4,
            op:
                ScalarOperation::Integer {
                    domain: IntegerType::I32,
                    op: IntegerBinaryOp::Sub,
                },
            dst: difference,
            lhs: ScalarOperand::Slot(4),
            rhs: Some(ScalarOperand::Immediate(-3)),
        },
        JitInstruction::Constant {
            dst: nan,
            bits: NAN_BITS,
        },
        JitInstruction::Numeric {
            fits: false,
            pc: 6,
            op: ScalarOperation::FloatMul(FloatType::F64),
            dst: product,
            lhs: ScalarOperand::Slot(3),
            rhs: Some(ScalarOperand::Slot(factor)),
        },
        JitInstruction::Copy { dst: result, src },
    ] = block.instructions[..]
    else {
        panic!("expected the original carriers, bits and arithmetic sites");
    };
    definitions(
        &body,
        [
            0, 1, 2, 3, 4, wide, sum, negative, difference, nan, product, result,
        ],
        [0, 1, 2, 3, 4, 5, 5, 6, 6, 7, 7, 3],
    );
    assert_eq!((addend, factor, src), (wide, nan, product));
    assert_eq!(
        block.terminator,
        ScalarTerminator::Return {
            pc: 9,
            value: JitSlot::Scalar(result)
        }
    );
    let caller = project(&program, FunctionRef::new(1), Canonical, &cancel)
        .unwrap()
        .unwrap();
    assert_eq!(caller.outgoing_scalars, 0);
    let [call] = caller.blocks.as_slice() else {
        panic!("expected one call and return block");
    };
    assert!(matches!(
        call.instructions.as_slice(),
        [JitInstruction::Direct(site)]
        if site.pc == 0 && site.target == 2 && site.captures.is_none()
            && site.result == JitSlot::Empty
            && site.args == (CallArgs{deferred:false,ref_base:0,roots:0,scalars:ScalarSnapshot{first:0,base:0,count:0}})
    ));
    assert!(matches!(
        call.terminator,
        ScalarTerminator::Return {
            pc: 2,
            value: JitSlot::Empty
        }
    ));
    let unit = project(&program, FunctionRef::new(2), Canonical, &cancel)
        .unwrap()
        .unwrap();
    assert_eq!(unit.param_count, 0);
    let [block] = unit.blocks.as_slice() else {
        panic!("expected one unit return block");
    };
    assert!(matches!(
        block.terminator,
        ScalarTerminator::Return {
            pc: 0,
            value: JitSlot::Empty
        }
    ));
    assert!(block.instructions.is_empty());

    let unknown = FunctionRef::new(3);
    assert!(
        matches!(project(&program, unknown, Canonical, &cancel), Err(ProjectionError::Function(actual)) if actual == unknown)
    );
    cancel.cancel();
    assert!(matches!(
        project(&program, id, Canonical, &cancel),
        Err(ProjectionError::Cancelled)
    ));
}

#[test]
fn jit_projection_shares_scalar_operands_across_scalar_and_managed_helpers() {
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
    let body = project(&program, FunctionRef::new(0), Canonical, &cancel)
        .unwrap()
        .unwrap();
    assert_eq!(body.outgoing_scalars, 2);
    let [argument] = body.ssa.operands[..] else {
        panic!("expected the direct call result as the only helper argument");
    };
    let ScalarTerminator::Return {
        pc: 7,
        value: JitSlot::Scalar(result),
    } = body.blocks[0].terminator
    else {
        panic!("expected the scalar helper result");
    };
    definitions(&body, [argument, result], [0, 1]);
    let [block] = body.blocks.as_slice() else {
        panic!("expected one straight-line block");
    };
    assert!(matches!(
        block.instructions.as_slice(),
        [
            JitInstruction::Direct(site),
            JitInstruction::Call(CallSite {
                pc: 4,
                target: CallTarget::Helper(2),
                args: CallArgs{deferred:false,ref_base:0,roots:0,scalars:ScalarSnapshot{first:0,base:258,count:1}},
                self_tail:false,
                result: JitSlot::Scalar(hash_result)
            }),
        ]
        if *hash_result == result && site.pc == 0 && site.target == 1 && site.captures.is_none()
            && site.result == JitSlot::Scalar(argument)
            && site.args == (CallArgs{deferred:false,ref_base:0,roots:0,scalars:ScalarSnapshot{first:0,base:257,count:0}})
    ));
    let mixed = project(&program, FunctionRef::new(1), Canonical, &cancel)
        .unwrap()
        .unwrap();
    let [argument] = mixed.ssa.operands[..] else {
        panic!("expected the same single scalar operand alongside the live root");
    };
    let [
        JitInstruction::Literal {
            pc: 0,
            owner: 0,
            dst: text,
            index: 0,
        },
        JitInstruction::Constant {
            dst: source,
            bits: 7,
        },
        JitInstruction::Call(CallSite {
            pc: 3,
            target: CallTarget::Helper(2),
            args:
                CallArgs {
                    deferred: false,
                    ref_base: 0,
                    roots: 0,
                    scalars:
                        ScalarSnapshot {
                            first: 0,
                            base: 2,
                            count: 1,
                        },
                },
            self_tail: false,
            result: JitSlot::Scalar(hash_result),
        }),
    ] = mixed.blocks[0].instructions[..]
    else {
        panic!("expected the managed helper call");
    };
    assert_eq!(mixed.ssa.homes[text as usize], Home::Root(0));
    assert_eq!(argument, source);
    definitions(&mixed, [source, hash_result], [0, 1]);
    assert!(
        matches!(mixed.blocks[0].terminator, ScalarTerminator::Return { value: JitSlot::Scalar(id), .. } if id == source)
    );
    let hash = project(&program, FunctionRef::new(2), Canonical, &cancel)
        .unwrap()
        .unwrap();
    let optimized = project(&program, FunctionRef::new(2), Inline, &cancel)
        .unwrap()
        .unwrap();
    assert_eq!(optimized, hash);
    if EXECUTION_CANCELLATION {
        assert_eq!(
            hash.blocks[0].instructions,
            [JitInstruction::Effect {
                pc: 0,
                inputs: [JitSlot::Scalar(0), JitSlot::Empty, JitSlot::Empty],
                output: JitSlot::Scalar(1)
            }]
        );
    } else {
        assert_eq!(
            optimized.blocks[0].instructions,
            [JitInstruction::Hash {
                dst: 1,
                src: 0,
                kind: ScalarHash::I32,
            }]
        );
    }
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
    let body = project(&sealed, id, Canonical, &cancel).unwrap().unwrap();
    let [_, _, recursive] = body.blocks.as_slice() else {
        panic!("expected entry, base case, and recursive block");
    };
    let ScalarTerminator::Return {
        pc: 5,
        value: JitSlot::Scalar(result),
    } = recursive.terminator
    else {
        panic!("expected the fallback return");
    };
    definitions(&body, [0, 1, result], [0, 1, 1]);
    assert_eq!(body.ssa.operands[..], [0, 1]);
    assert_eq!(
        recursive.instructions,
        [JitInstruction::Call(CallSite {
            pc: 3,
            target: CallTarget::Current(0),
            args: CallArgs {
                deferred: false,
                ref_base: 0,
                roots: 0,
                scalars: ScalarSnapshot {
                    first: 0,
                    base: 2,
                    count: 2
                }
            },
            self_tail: true,
            result: JitSlot::Scalar(result)
        })]
    );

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
    let body = project(&sealed, id, Canonical, &cancel).unwrap().unwrap();
    let [_, ret, recursive] = body.blocks.as_slice() else {
        panic!("expected entry, shared return, and recursive block");
    };
    let [JitInstruction::Direct(site)] = recursive.instructions.as_slice() else {
        panic!("expected the non-tail direct call");
    };
    let JitSlot::Scalar(result) = site.result else {
        panic!("expected a scalar result")
    };
    assert_eq!((site.pc, site.target, site.captures), (3, 0, None));
    assert!(!site.args.deferred);
    assert!(site.args.deferred_roots(&body.ssa.operands).is_empty());
    assert_eq!(
        site.args,
        CallArgs {
            deferred: false,
            ref_base: 0,
            roots: 0,
            scalars: ScalarSnapshot {
                first: 0,
                base: 2,
                count: 2
            }
        }
    );
    assert_eq!(body.ssa.operands[..], [0, 1]);
    assert!(matches!(
        recursive.terminator,
        ScalarTerminator::Jump {
            target: 1,
            kind: JumpKind::Fallthrough
        }
    ));
    let ScalarTerminator::Return {
        pc: 5,
        value: JitSlot::Scalar(merged),
    } = ret.terminator
    else {
        panic!("expected the shared return");
    };
    definitions(&body, [0, 1, result, merged], [0, 1, 1, 1]);
    assert_eq!(bindings(&body), [(1, 0, merged, 1), (1, 2, merged, result)]);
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
    let body = project(&program, FunctionRef::new(0), Canonical, &cancel)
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
    let [
        JitInstruction::Constant {
            dst: byte,
            bits: 240,
        },
        JitInstruction::Constant {
            dst: count,
            bits: 4,
        },
        JitInstruction::Constant {
            dst: float,
            bits: 0x8000_0000,
        },
        JitInstruction::Numeric {
            fits: false,
            pc: 3,
            dst: xor,
            op: ScalarOperation::BitXor(IntegerType::U8),
            lhs: ScalarOperand::Slot(x),
            rhs: Some(ScalarOperand::Slot(y)),
        },
        JitInstruction::Numeric {
            fits: false,
            pc: 5,
            dst: shift,
            op:
                ScalarOperation::Shift {
                    kind: ShiftKind::Right(IntegerType::U8),
                    count_domain: IntegerType::U32,
                },
            lhs: ScalarOperand::Slot(shifted),
            rhs: Some(ScalarOperand::Slot(amount)),
        },
        JitInstruction::Numeric {
            fits: false,
            pc: 7,
            dst: converted,
            op:
                ScalarOperation::FloatToInteger {
                    source: FloatType::F32,
                    target: IntegerType::I16,
                },
            lhs: ScalarOperand::Slot(source),
            rhs: None,
        },
        JitInstruction::Numeric {
            fits: false,
            pc: 9,
            dst: negated,
            op: ScalarOperation::IntegerNeg(IntegerType::I16),
            lhs: ScalarOperand::Slot(negand),
            rhs: None,
        },
        JitInstruction::Constant { dst: negative, .. },
        JitInstruction::Numeric {
            fits: false,
            pc: 12,
            dst: remainder,
            op:
                ScalarOperation::Integer {
                    domain: IntegerType::I32,
                    op: IntegerBinaryOp::Rem,
                },
            lhs: ScalarOperand::Slot(dividend),
            rhs: Some(ScalarOperand::Immediate(3)),
        },
    ] = block.instructions[..]
    else {
        panic!("expected the verified domains, constants and arithmetic sites");
    };
    definitions(
        &body,
        [
            byte, count, float, xor, shift, converted, negated, negative, remainder,
        ],
        [0, 1, 2, 0, 0, 3, 3, 4, 4],
    );
    assert_eq!((x, y, shifted, amount), (byte, byte, xor, count));
    assert_eq!((source, negand, dividend), (float, converted, negative));
    assert!(
        matches!(block.terminator, ScalarTerminator::Return {value: JitSlot::Scalar(id), ..} if id == negated)
    );
}

#[test]
fn jit_projection_compacts_raw_branches_and_skips_an_unreachable_effect() {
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
        (2, Opcode::JumpLong, Operands::Jump { offset: 3 }),
        (
            4,
            Opcode::HashValue,
            Operands::Abc {
                a: 3,
                b: 0,
                c: HashInput::Scalar(I32).encode().unwrap(),
            },
        ),
        (5, Opcode::LtI32, Operands::Abc { a: 2, b: 0, c: 1 }),
        (
            6,
            Opcode::JumpIfFalseLong,
            Operands::Branch {
                condition: 2,
                offset: 10,
            },
        ),
        (
            8,
            Opcode::JumpIfLtI32,
            Operands::CompareBranch {
                lhs: 0,
                rhs: 1,
                invert: true,
                offset: 8,
            },
        ),
        (
            10,
            Opcode::JumpIfLtI32Imm,
            Operands::CompareBranchImm {
                lhs: 0,
                imm: -3,
                invert: false,
                offset: 4,
            },
        ),
        (
            12,
            Opcode::ForLoopI32,
            Operands::ForLoop {
                index: 0,
                limit: 1,
                step: -2,
                offset: -7,
            },
        ),
        (14, Opcode::JumpBackLong, Operands::Jump { offset: -9 }),
        (16, Opcode::ReturnScalar, Operands::A { a: 0 }),
    ] {
        assert_eq!(body.words.len(), pc);
        emit(body, opcode, operands);
        if opcode == Opcode::ForLoopI32 {
            body.debug.origins.push(PcOrigin {
                pc: 13,
                origin: Origin::Synthetic,
            });
        }
    }
    project_evidence(&mut program, &cancel).unwrap();
    let program = VerifiedCompactProgram::new(program, &cancel).unwrap();
    let body = project(&program, FunctionRef::new(0), Canonical, &cancel)
        .unwrap()
        .unwrap();
    let [entry, header, ret, compare, immediate, back, step] = body.blocks.as_slice() else {
        panic!("expected only the seven reachable blocks");
    };
    let [
        JitInstruction::Constant {
            dst: initial,
            bits: 0,
        },
        JitInstruction::Constant {
            dst: limit,
            bits: 10,
        },
    ] = entry.instructions[..]
    else {
        panic!("expected the initial index and limit");
    };
    assert_eq!(
        entry.terminator,
        ScalarTerminator::Jump {
            target: 1,
            kind: JumpKind::Forward
        }
    );
    let [
        JitInstruction::Numeric {
            pc: 5,
            dst: condition,
            lhs: ScalarOperand::Slot(index),
            rhs: Some(ScalarOperand::Slot(bound)),
            ..
        },
    ] = header.instructions[..]
    else {
        panic!("expected the loop comparison");
    };
    assert_eq!(bound, limit);
    assert_eq!(
        header.terminator,
        ScalarTerminator::Branch {
            condition: ScalarCondition::Truthy(condition),
            yes: 3,
            no: 2
        }
    );
    assert_eq!(
        ret.terminator,
        ScalarTerminator::Return {
            pc: 16,
            value: JitSlot::Scalar(index)
        }
    );
    assert_eq!(
        compare.terminator,
        ScalarTerminator::Branch {
            condition: ScalarCondition::LessI32 {
                lhs: index,
                rhs: ScalarOperand::Slot(limit)
            },
            yes: 4,
            no: 2
        }
    );
    assert_eq!(
        immediate.terminator,
        ScalarTerminator::Branch {
            condition: ScalarCondition::LessI32 {
                lhs: index,
                rhs: ScalarOperand::Immediate(-3)
            },
            yes: 5,
            no: 6
        }
    );
    assert!(matches!(
        back.terminator,
        ScalarTerminator::Jump {
            target: 1,
            kind: JumpKind::BackEdge(14)
        }
    ));
    let ScalarTerminator::ForLoop {
        predicate: LoopPredicate::Less,
        pc: 12,
        index: prior,
        next,
        limit: bound,
        step: -2,
        back: 1,
        exit: 5,
    } = step.terminator
    else {
        panic!("expected the fused step");
    };
    assert_eq!((prior, bound), (index, limit));
    // The poll block merges the unmodified index with the step's exit.
    let carried = back
        .parameters
        .get(&body.ssa.joins)
        .expect("loop latch")
        .parameters()
        .next()
        .unwrap();
    definitions(
        &body,
        [initial, limit, condition, index, next, carried],
        [0, 1, 2, 0, 0, 0],
    );
    assert_eq!(
        bindings(&body),
        [
            (1, 0, index, initial),
            (1, 5, index, carried),
            (1, 6, index, next),
            (5, 4, carried, index),
            (5, 6, carried, next),
        ]
    );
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
        pc: 5,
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
    let body = project(&program, id, Canonical, &cancel).unwrap().unwrap();
    let [entry, loop_body, exit] = body.blocks.as_slice() else {
        panic!("expected the loop target to split entry");
    };
    let [
        JitInstruction::Constant {
            dst: initial,
            bits: 7,
        },
    ] = entry.instructions[..]
    else {
        panic!("expected a wide index definition");
    };
    assert_eq!(
        entry.terminator,
        ScalarTerminator::Jump {
            target: 1,
            kind: JumpKind::Fallthrough
        }
    );
    let [
        JitInstruction::Constant {
            dst: bound,
            bits: 7,
        },
    ] = loop_body.instructions[..]
    else {
        panic!("expected the limit in the loop body");
    };
    let ScalarTerminator::ForLoop {
        predicate: LoopPredicate::Less,
        pc: 3,
        index,
        next,
        limit,
        step: 3,
        back: 1,
        exit: 2,
    } = loop_body.terminator
    else {
        panic!("expected the wide fused step");
    };
    assert_eq!(bound, limit);
    definitions(&body, [initial, limit, index, next], [256, 0, 256, 256]);
    assert_eq!(
        bindings(&body),
        [(1, 0, index, initial), (1, 1, index, next)]
    );
    assert!(matches!(
        exit.instructions.as_slice(),
        [JitInstruction::Direct(site)]
        if site.pc == 6 && site.target == 1 && site.captures.is_none()
            && site.result == JitSlot::Empty
            && site.args == (CallArgs{deferred:false,ref_base:0,roots:0,scalars:ScalarSnapshot{first:0,base:257,count:0}})
    ));
    assert!(matches!(exit.terminator, ScalarTerminator::Trap { pc: 8 }));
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
