//! Root-bank effects and transfers across a recursive call.
use super::*;
use kagari_exec::{
    heap::ArrayKind,
    jit::{ArrayBounds, Transfer},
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
    let body = project(&program, FunctionRef::new(0), Canonical, &cancel)
        .unwrap()
        .unwrap();
    assert_eq!(body.param_count, 2);
    assert_eq!((body.local_refs, body.outgoing_refs), (5, 2));
    assert_eq!(body.outgoing_scalars, 2);
    let [entry, base, recursive] = body.blocks.as_slice() else {
        panic!("expected entry, base case, and recursive block");
    };
    assert_eq!(
        entry.instructions,
        [
            JitInstruction::Constant { dst: 3, bits: 0 },
            JitInstruction::CopyRoot { dst: 4, src: 0 },
            JitInstruction::StageBank { dst: 4, src: 0 },
            effect(3, [None, None], None),
            if cfg!(all(target_pointer_width = "64", target_endian = "little")) {
                JitInstruction::Array {
                    bounds: ArrayBounds::InRange,
                    pc: 5,
                    kind: ArrayKind::I32,
                    receiver: 2,
                    index: 3,
                    transfer: Transfer::WriteScalar(0),
                }
            } else {
                effect(5, [Some(3), Some(0)], None)
            },
            if cfg!(all(target_pointer_width = "64", target_endian = "little")) {
                JitInstruction::Array {
                    bounds: ArrayBounds::InRange,
                    pc: 6,
                    kind: ArrayKind::I32,
                    receiver: 2,
                    index: 3,
                    transfer: Transfer::ReadScalar(0),
                }
            } else {
                effect(6, [Some(3), None], Some(0))
            },
            effect(7, [Some(0), Some(1)], None),
            effect(8, [Some(1), None], None),
            // Only r3 has one constructor. Capture its count on success.
            JitInstruction::BindArrayLength {
                root: 3,
                length: ScalarOperand::Slot(1)
            },
            if cfg!(all(target_pointer_width = "64", target_endian = "little")) {
                JitInstruction::Array {
                    bounds: ArrayBounds::Dynamic,
                    pc: 9,
                    kind: ArrayKind::Ref,
                    receiver: 3,
                    index: 3,
                    transfer: Transfer::WriteRoot(1),
                }
            } else {
                effect(9, [Some(3), None], None)
            },
            if cfg!(all(target_pointer_width = "64", target_endian = "little")) {
                JitInstruction::Array {
                    bounds: ArrayBounds::Dynamic,
                    pc: 10,
                    kind: ArrayKind::Ref,
                    receiver: 3,
                    index: 3,
                    transfer: Transfer::ReadRoot(4),
                }
            } else {
                effect(10, [Some(3), None], None)
            },
            if cfg!(all(target_pointer_width = "64", target_endian = "little")) {
                JitInstruction::Equal {
                    pc: 11,
                    dst: 2,
                    left: 4,
                    right: 0,
                    text: true,
                    invert: false,
                }
            } else {
                effect(11, [None, None], Some(2))
            },
        ]
    );
    assert_eq!(
        recursive.instructions,
        [
            JitInstruction::CopyRoot { dst: 5, src: 4 },
            JitInstruction::StageBank { dst: 4, src: 0 },
            JitInstruction::CopyRoot { dst: 6, src: 1 },
            JitInstruction::StageBank { dst: 5, src: 1 },
            JitInstruction::Call(CallSite {
                pc: 17,
                target: CallTarget::Current(0),
                args: CallArgs::Banks {
                    refs: 5,
                    scalars: 4
                },
                result: JitSlot::Root(4)
            }),
        ]
    );
    assert_eq!(
        recursive.terminator,
        ScalarTerminator::Return {
            pc: 19,
            value: JitSlot::Root(4)
        }
    );
    assert_eq!(
        base.terminator,
        ScalarTerminator::Return {
            pc: 20,
            value: JitSlot::Root(0)
        }
    );

    let inline = project(&program, FunctionRef::new(0), Inline, &cancel)
        .unwrap()
        .unwrap();
    assert_eq!(inline.blocks[0].instructions, entry.instructions);
}
