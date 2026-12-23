use crate::{
    bytecode::compact_emit::{EmitError, FunctionError, emit_with_level},
    tests::common,
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    verify::{VerifiedCompactProgram, VerifyError},
    wire,
    word::{EncodeError, Opcode, Operands},
};
use kagari_exec::{
    abi::representation::{SlotType, ValueType},
    ids::FunctionRef,
    operations::BinaryOp,
};
use kagari_mir::{
    function::{BasicBlock, MirTemp},
    ids::{BlockId, TempId},
    instruction::{Constant, Instruction, MirValue, Terminator},
    passes::OptLevel,
};
use kagari_types::{scalar::BuiltinType, ty::Ty};
use std::assert_matches;

#[test]
fn release_reuses_local_homes_without_losing_snapshots_or_reversing_edge_values() {
    let cancel = CancellationToken::default();
    let checked = common::bare_program(include_str!(
        "../../../../tests/fixtures/compact-slice2.kgr"
    ));
    let mut module = common::lower_root(&checked, &Default::default())
        .unwrap()
        .into_unverified();
    let function = module
        .functions
        .iter_mut()
        .find(|f| f.name == "loop_slots")
        .unwrap();
    let seen = function
        .debug
        .locals
        .iter()
        .find(|l| l.name == "seen")
        .unwrap()
        .local;
    let scope = function
        .debug
        .lexical_scopes
        .iter()
        .position(|s| s.local == Some(seen))
        .unwrap();
    let ty = Ty::builtin(BuiltinType::I32);
    let [
        first,
        old,
        second,
        now,
        bias,
        diff,
        left,
        right,
        result,
        seed,
        final_value,
    ] = std::array::from_fn(|i| MirValue {
        temp: TempId::new(i),
        ty: ValueType::I32,
    });
    function.temps = vec![MirTemp { ty: ValueType::I32 }; 11];
    function.semantic.registers = (0..11).map(|i| (i, ty.clone())).collect();
    let span = function.debug.source_span;
    let block =
        |parameters, edge_arguments, instructions: Vec<Instruction>, terminator| BasicBlock {
            parameters,
            edge_arguments,
            instruction_spans: vec![span; instructions.len()],
            instruction_scopes: vec![0; instructions.len()],
            instructions,
            terminator: Some(terminator),
            terminator_span: Some(span),
            terminator_scope: Some(0),
        };
    let constant = |dst, n| Instruction::LoadConst {
        dst,
        constant: Constant::I32(n),
    };
    let sub = |dst, lhs, rhs| Instruction::Binary {
        dst,
        op: BinaryOp::Sub,
        lhs,
        rhs,
    };
    function.entry = BlockId::new(0);
    function.blocks = vec![
        block(
            vec![],
            [vec![diff, now], vec![]],
            vec![
                Instruction::LoadLocal {
                    dst: seed,
                    local: function.params[0].local,
                },
                constant(first, 9),
                Instruction::StoreLocal {
                    local: seen,
                    src: first,
                },
                Instruction::LoadLocal {
                    local: seen,
                    dst: old,
                },
                constant(second, 3),
                Instruction::StoreLocal {
                    local: seen,
                    src: second,
                },
                Instruction::LoadLocal {
                    local: seen,
                    dst: now,
                },
                constant(bias, 17),
                sub(diff, bias, old),
            ],
            Terminator::Jump(BlockId::new(1)),
        ),
        block(
            vec![left, right],
            Default::default(),
            vec![sub(result, left, right), sub(final_value, seed, result)],
            Terminator::Return(Some(final_value)),
        ),
    ];
    // The second load of seen escapes the lexical scope of the binding. Its value
    // must still be available until the edge, after the bias and subtraction.
    function.blocks[0].instruction_scopes[3..7].fill(scope);
    let module = common::verify_edited(module).unwrap();
    let mir = common::mir_with_edited_root(&checked, &module);
    let program = emit_with_level(&mir, OptLevel::Release, &cancel).unwrap();
    let bytes = wire::encode(&program, &cancel).unwrap();
    let verified =
        VerifiedCompactProgram::new(wire::decode(&bytes, &cancel).unwrap(), &cancel).unwrap();
    let id = FunctionRef::new(
        verified
            .program()
            .functions
            .iter()
            .position(|f| f.identity.declaration.name() == Some("loop_slots"))
            .unwrap(),
    );
    let body = verified.function(id).unwrap();
    // The seed read crosses the edge without a copy. Only now, old and bias
    // need slots alongside the input. Subtraction reuses a dying input,
    // and the join needs no scratch.
    assert_eq!(body.scalars, vec![SlotType::Value(ty); 4]);
    let mut values = [None; 4];
    values[0] = Some(99);
    let mut snapshot = None;
    let mut returned = None;
    for op in verified.instructions(id).unwrap() {
        match (op.opcode, op.operands) {
            (Opcode::LoadImmI, Operands::Imm { dst, imm }) => values[dst as usize] = Some(imm),
            (Opcode::MoveScalar, Operands::Ab { a, b }) => {
                assert!(snapshot.replace(a).is_none(), "unexpected edge copy");
                assert_eq!(values[b as usize], Some(9));
                assert!(body.debug.locals.is_empty());
                values[a as usize] = values[b as usize];
            }
            (Opcode::SubI32, Operands::Abc { a, b, c }) => {
                values[a as usize] =
                    Some(values[b as usize].unwrap() - values[c as usize].unwrap());
            }
            (Opcode::ReturnScalar, Operands::A { a }) => returned = values[a as usize],
            other => panic!("unexpected transfer or computation: {other:?}"),
        }
    }
    assert_eq!(values[0], Some(99));
    assert_eq!(returned, Some(99 - ((17 - 9) - 3)));

    let snapshot = snapshot.expect("pre-assignment snapshot") as usize;
    let mut mistyped = wire::decode(&bytes, &cancel).unwrap();
    mistyped.functions[id.index()].scalars[snapshot] =
        SlotType::Value(Ty::builtin(BuiltinType::Bool));
    assert_matches!(
        VerifiedCompactProgram::new(mistyped, &cancel).unwrap_err(),
        VerifyError::InvalidProduct {
            reason: "move source and destination exact type",
            ..
        }
    );
}

#[test]
fn dedicated_slots_reject_a_bank_overflow_after_verifying_wide_mir() {
    let cancel = CancellationToken::default();
    let checked = common::bare_program("pub fn main() -> i32 { 42 }");
    let mut module = common::lower_root(&checked, &Default::default())
        .unwrap()
        .into_unverified();
    let function = &mut module.functions[0];
    let block = &mut function.blocks[0];
    let count = usize::from(u16::MAX) + 1;
    let ty = Ty::builtin(BuiltinType::I32);
    function.temps = vec![MirTemp { ty: ValueType::I32 }; count];
    function.semantic.registers = (0..count).map(|index| (index, ty.clone())).collect();
    let value = |index| MirValue {
        temp: TempId::new(index),
        ty: ValueType::I32,
    };
    block.instructions = (0..count)
        .map(|index| Instruction::LoadConst {
            dst: value(index),
            constant: Constant::I32(42),
        })
        .collect();
    block
        .instruction_spans
        .resize(count, function.debug.source_span);
    block.instruction_scopes.resize(count, 0);
    block.terminator = Some(Terminator::Return(Some(value(count - 1))));
    let module = common::verify_edited(module).unwrap();
    let mir = common::mir_with_edited_root(&checked, &module);
    assert_matches!(
        emit_with_level(&mir, OptLevel::None, &cancel),
        Err(EmitError::Function {
            problem: FunctionError::Encoding(EncodeError::CompileLimitExceeded {
                resource: "compact local bank slots",
                limit: 65_535,
                ..
            }),
            ..
        })
    );
    let compact = emit_with_level(&mir, OptLevel::Release, &cancel).unwrap();
    VerifiedCompactProgram::new(compact, &cancel).unwrap();
}
