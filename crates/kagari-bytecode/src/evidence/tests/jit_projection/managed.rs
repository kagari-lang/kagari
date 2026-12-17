//! Root-bank effects and transfers across a recursive call.
use super::*;
use kagari_codegen::compact::guards::{ArrayBounds, Guards};
use kagari_exec::{
    heap::ArrayKind,
    jit::{Constructor, ConstructorKind, Transfer},
    layout::storage::ArrayStorage,
};

#[test]
fn jit_projection_preserves_scalar_inputs_and_exact_root_returns() {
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
        Ty::tuple([I32, String, U64].map(Ty::builtin).into()),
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
        // Only the second outgoing position belongs to this array.
        (Opcode::MoveToOutScalar, Operands::Ab { a: 5, b: 0 }),
        (
            Opcode::MakeArrayScalar,
            Operands::MakeArray {
                dst: 2,
                base: 5,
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
        (Opcode::MoveToOutRef, Operands::Ab { a: 6, b: 4 }),
        (Opcode::MoveToOutScalar, Operands::Ab { a: 4, b: 0 }),
        (Opcode::MoveToOutRef, Operands::Ab { a: 7, b: 1 }),
        (Opcode::MoveToOutScalar, Operands::Ab { a: 5, b: 1 }),
        (
            Opcode::CallDirect,
            Operands::CallDirect {
                ref_base: 6,
                scalar_base: 4,
                result: ResultSlot::Ref(4),
                target: 0,
            },
        ),
        (Opcode::ReturnRef, Operands::A { a: 4 }),
        // An interleaved reference does not split the scalar input range.
        (Opcode::MoveToOutScalar, Operands::Ab { a: 5, b: 1 }),
        (Opcode::MoveToOutRef, Operands::Ab { a: 6, b: 0 }),
        (Opcode::MoveToOutScalar, Operands::Ab { a: 4, b: 0 }),
        (
            Opcode::MakeTuple,
            Operands::MakeTuple {
                ref_base: 6,
                scalar_base: 4,
                dst: 5,
            },
        ),
        (Opcode::ReturnRef, Operands::A { a: 0 }),
    ] {
        emit(function, opcode, operands);
    }
    project_evidence(&mut program, &cancel).unwrap();
    let program = VerifiedCompactProgram::new(program, &cancel).unwrap();
    let body = project(&program, FunctionRef::new(0), Canonical, &cancel)
        .unwrap()
        .unwrap();
    assert_eq!((body.param_count, body.ref_count), (2, 2));
    assert_eq!(
        body.refs.as_ref(),
        program.program().functions[0].refs.as_slice()
    );
    let [text, other] = [2, 3];
    assert_eq!((body.refs.len(), body.outgoing_refs), (6, 2));
    assert_eq!(body.outgoing_scalars, 2);
    let [entry, base, recursive] = body.blocks.as_slice() else {
        panic!("expected entry, base case, and recursive block");
    };
    let [
        JitInstruction::Constant { dst: index, .. },
        JitInstruction::CopyRoot { dst: copied, .. },
        JitInstruction::Construct(Constructor { dst: array, .. }),
        _,
        _,
        JitInstruction::ArrayRepeat {
            dst: replacement, ..
        },
        JitInstruction::ArrayRepeat { dst: texts, .. },
        _,
        _,
        JitInstruction::Array {
            transfer: Transfer::ReadRoot(item),
            ..
        },
        _,
    ] = entry.instructions[..]
    else {
        panic!("expected the array and element producers");
    };
    let ScalarTerminator::Branch {
        condition: ScalarCondition::Truthy(comparison),
        yes: 1,
        no: 2,
    } = entry.terminator
    else {
        panic!("expected a branch on the string comparison");
    };
    // Both consumers after the read see its result, while the constructor
    // captures the ingress value before that same local was overwritten.
    let [0, loaded, 1, field, recursive_input, 1, head, tail] = body.ssa.operands[..] else {
        panic!("expected scalar then root operands for each constructor and call");
    };
    assert_eq!(loaded, recursive_input);
    assert_eq!((field, head, tail), (text, item, other));
    let proofs = Guards::derive(&body, &cancel).unwrap();
    assert_eq!(
        [5, 6, 9, 10].map(|pc| proofs.bounds(pc)),
        [
            ArrayBounds::InRange,
            ArrayBounds::InRange,
            ArrayBounds::Dynamic,
            ArrayBounds::Dynamic
        ]
    );
    definitions(&body, [0, 1, index, loaded, comparison], [0, 1, 3, 0, 2]);
    assert_eq!(
        entry.instructions,
        [
            JitInstruction::Constant {
                dst: index,
                bits: 0
            },
            JitInstruction::CopyRoot {
                dst: copied,
                src: text
            },
            JitInstruction::Construct(Constructor {
                pc: 3,
                requires_host_check: true,
                dst: array,
                kind: ConstructorKind::ScalarArray,
                args: CallArgs {
                    deferred: false,
                    ref_base: 0,
                    roots: 0,
                    scalars: ScalarSnapshot {
                        first: 0,
                        base: 5,
                        count: 1
                    }
                },
            }),
            JitInstruction::Array {
                pc: 5,
                storage: ArrayStorage::plain(ArrayKind::I32),
                receiver: array,
                index,
                transfer: Transfer::WriteScalar(0),
            },
            JitInstruction::Array {
                pc: 6,
                storage: ArrayStorage::plain(ArrayKind::I32),
                receiver: array,
                index,
                transfer: Transfer::ReadScalar(loaded),
            },
            JitInstruction::ArrayRepeat {
                storage: ArrayStorage::plain(ArrayKind::I32),
                pc: 7,
                dst: replacement,
                value: JitSlot::Scalar(loaded),
                count: 1,
            },
            JitInstruction::ArrayRepeat {
                storage: ArrayStorage::plain(ArrayKind::Ref),
                pc: 8,
                dst: texts,
                value: JitSlot::Root(copied),
                count: 1,
            },
            // Only r3 has one constructor. Capture its count on success.
            JitInstruction::BindArrayLength {
                root: texts,
                length: ScalarOperand::Slot(1)
            },
            JitInstruction::Array {
                pc: 9,
                storage: ArrayStorage::plain(ArrayKind::Ref),
                receiver: texts,
                index,
                transfer: Transfer::WriteRoot(other),
            },
            JitInstruction::Array {
                pc: 10,
                storage: ArrayStorage::plain(ArrayKind::Ref),
                receiver: texts,
                index,
                transfer: Transfer::ReadRoot(item),
            },
            JitInstruction::Equal {
                pc: 11,
                dst: comparison,
                left: item,
                right: text,
                text: true,
                invert: false,
            },
        ]
    );
    let [JitInstruction::Direct(site)] = recursive.instructions.as_slice() else {
        panic!("expected the exact recursive target and its bank inputs");
    };
    assert_eq!((site.pc, site.target, site.captures), (17, 0, None));
    let JitSlot::Root(result) = site.result else {
        panic!("expected recursive root result");
    };
    assert_eq!(
        site.args,
        CallArgs {
            deferred: true,
            ref_base: 6,
            roots: 2,
            scalars: ScalarSnapshot {
                first: 4,
                base: 4,
                count: 2
            }
        }
    );
    // Interleaved and reversed moves retain declaration order in each bank.
    assert_eq!(site.args.root_values(&body.ssa.operands), [item, other]);
    assert_eq!(site.args.deferred_roots(&body.ssa.operands), [item, other]);
    assert_eq!(
        recursive.terminator,
        ScalarTerminator::Return {
            pc: 19,
            value: JitSlot::Root(result)
        }
    );
    let JitInstruction::Construct(Constructor {
        dst: tuple, args, ..
    }) = base.instructions[0]
    else {
        panic!("expected tuple");
    };
    // r2 and r4 are overwritten. The recursive arguments are captured
    // before the result takes over r4.
    let roots = [
        text,
        other,
        copied,
        array,
        replacement,
        texts,
        item,
        result,
        tuple,
    ];
    assert_eq!(
        roots.map(|id| body.ssa.homes[id as usize]),
        [0, 1, 4, 2, 2, 3, 4, 4, 5].map(Home::Root)
    );
    assert_ne!(array, replacement);
    assert_ne!(copied, item);
    assert_ne!(item, result);
    assert_ne!(copied, result);
    assert_eq!(args.deferred_roots(&body.ssa.operands), [text]);
    assert_eq!(
        base.instructions,
        [JitInstruction::Construct(Constructor {
            pc: 23,
            requires_host_check: true,
            dst: tuple,
            kind: ConstructorKind::Tuple,
            args: CallArgs {
                deferred: true,
                ref_base: 6,
                roots: 1,
                scalars: ScalarSnapshot {
                    first: 1,
                    base: 4,
                    count: 2
                }
            },
        }),]
    );
    assert_eq!(
        base.terminator,
        ScalarTerminator::Return {
            pc: 25,
            value: JitSlot::Root(text)
        }
    );

    let inline = project(&program, FunctionRef::new(0), Inline, &cancel)
        .unwrap()
        .unwrap();
    assert_eq!(inline.ssa, body.ssa);
    assert_eq!(inline.blocks[0].instructions, entry.instructions);
    assert_eq!(inline.blocks[1].instructions, base.instructions);
}
