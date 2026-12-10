use super::{add_body, emit, module, program};
use crate::{
    evidence::project_evidence,
    native::{jit::project, scalar::ProjectionError},
    program::{ConstantOperand, ModuleRef, SlotType, TypedConstant},
    verify::VerifiedCompactProgram,
    word::{
        Opcode, Operands, ResultSlot,
        numeric::{NumericBinaryOp, NumericOp},
    },
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    abi::representation::ValueType,
    exec_types::named::NamedContract,
    ids::FunctionRef,
    jit::{ScalarInstruction, ScalarOperand},
    operations::BinaryOp,
};
use kagari_types::{
    declaration::Param,
    scalar::BuiltinType::{Bool, F64, I32, I64, Unit},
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
    // A zero-argument call needs no outgoing slots, but still rules out J01.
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
    assert_eq!(
        (body.param_count, body.return_pc, body.result),
        (5, 10, Some(3))
    );
    assert!(matches!(
        body.instructions.as_slice(),
        [
            ScalarInstruction::Poll { pc: 0 },
            ScalarInstruction::Constant {
                dst: 5,
                bits: I64_BITS
            },
            ScalarInstruction::Binary {
                pc: 3,
                op: BinaryOp::Add,
                dst: 5,
                lhs: 1,
                rhs: ScalarOperand::Slot(5)
            },
            ScalarInstruction::Constant {
                dst: 6,
                bits: 0xffff_ffff_ffff_fff9
            },
            ScalarInstruction::Binary {
                pc: 5,
                op: BinaryOp::Sub,
                dst: 6,
                lhs: 4,
                rhs: ScalarOperand::Immediate(-3)
            },
            ScalarInstruction::Constant {
                dst: 7,
                bits: NAN_BITS
            },
            ScalarInstruction::Binary {
                pc: 7,
                op: BinaryOp::Mul,
                dst: 7,
                lhs: 3,
                rhs: ScalarOperand::Slot(7)
            },
            ScalarInstruction::Copy { dst: 3, src: 7 },
        ]
    ));
    assert!(
        project(&program, FunctionRef::new(1), &cancel)
            .unwrap()
            .is_none()
    );
    let unit = project(&program, FunctionRef::new(2), &cancel)
        .unwrap()
        .unwrap();
    assert_eq!(
        (unit.param_count, unit.return_pc, unit.result),
        (0, 0, None)
    );
    assert!(unit.instructions.is_empty());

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
