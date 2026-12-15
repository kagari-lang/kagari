use super::source::{function_index, mir_with_level, replace};
use crate::bytecode::compact_emit::{emit, emit_with_level};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    program::CompactProgram,
    verify::{VerifiedCompactProgram, VerifyError},
    wire,
    word::{DecodedInstruction, Opcode, Operands, ResultSlot, encode},
};
use kagari_exec::{
    abi::representation::SlotType,
    builtin_bridges::RuntimePrimitive,
    ids::FunctionRef,
    updates::{CallRequirement, UnknownReason},
};
use kagari_mir::{
    instruction::{CallTarget, Constant, Instruction, OperationResult},
    passes::OptLevel,
    program::{
        VerifiedMirProgram,
        updates::{EvidenceInputs, build},
        verify_program,
    },
};
use kagari_types::{scalar::BuiltinType, ty::Ty};

const ARRAYS: &str = include_str!("../../../../tests/fixtures/compact-arrays.kgr");

#[test]
fn source_arrays_index_both_banks_and_keep_utf8_literals() {
    let cancel = CancellationToken::default();
    let mir = mir_with_level(ARRAYS, OptLevel::None);
    for level in [OptLevel::None, OptLevel::Release] {
        let product = emit_with_level(&mir, level, &cancel).unwrap();
        let verified = roundtrip(&product, &cancel);
        for (name, ty, make, get, set) in [
            (
                "numbers",
                BuiltinType::I32,
                Opcode::MakeArrayScalar,
                Opcode::ArrayGetScalar,
                Opcode::ArraySetScalar,
            ),
            (
                "words",
                BuiltinType::String,
                Opcode::MakeArrayRef,
                Opcode::ArrayGetRef,
                Opcode::ArraySetRef,
            ),
        ] {
            let id = function_id(verified.program(), name);
            let body = verified.function(id).unwrap();
            let code = verified.instructions(id).unwrap();
            let create = instruction(code, make);
            let Operands::MakeArray { dst, base, count } = create.operands else {
                unreachable!()
            };
            assert_eq!(count, 2);
            let ty = Ty::builtin(ty);
            assert_eq!(
                body.refs[dst as usize],
                SlotType::Value(Ty::array(Box::new(ty)))
            );
            let (locals, stage) = if name == "words" {
                let literals = code
                    .iter()
                    .filter_map(|op| match (op.opcode, op.operands) {
                        (Opcode::LoadString, Operands::Index { index, .. }) => {
                            verified.string_literal(id, index)
                        }
                        _ => None,
                    })
                    .collect::<Vec<_>>();
                assert_eq!(literals, ["first", "ä\n🦀", "after"]);
                (body.refs.len(), Opcode::MoveToOutRef)
            } else {
                assert!(instruction(code, Opcode::CallDirect).start_pc < create.start_pc);
                (body.scalars.len(), Opcode::MoveToOutScalar)
            };

            let site = code
                .iter()
                .position(|op| op.start_pc == create.start_pc)
                .unwrap();
            if name == "words" && level == OptLevel::Release {
                assert_eq!(body.max_out_refs, 0);
                assert!(!code.iter().any(|op| op.opcode == stage));
                for (offset, load) in code[site - 2..site].iter().enumerate() {
                    assert_eq!(load.opcode, Opcode::LoadString);
                    assert!(
                        matches!(load.operands, Operands::Index { reg, .. } if reg == base + offset as u32)
                    );
                }
            } else {
                assert_eq!(base as usize, locals);
                for (offset, copy) in code[site - 2..site].iter().enumerate() {
                    assert_eq!(copy.opcode, stage);
                    assert!(
                        matches!(copy.operands, Operands::Ab { a, .. } if a == base + offset as u32)
                    );
                }
            }
            assert!(create.start_pc < instruction(code, set).start_pc);
            assert!(instruction(code, set).start_pc < instruction(code, get).start_pc);
        }
        let id = function_id(verified.program(), "empty");
        let empty = instruction(verified.instructions(id).unwrap(), Opcode::MakeArrayScalar);
        assert!(matches!(
            empty.operands,
            Operands::MakeArray {
                base: 0,
                count: 0,
                ..
            }
        ));
    }
}

#[test]
fn array_verification_checks_staged_elements_and_the_exact_index_type() {
    let cancel = CancellationToken::default();
    let product = emit(&mir_with_level(ARRAYS, OptLevel::None), &cancel).unwrap();
    let verified = VerifiedCompactProgram::new(product.clone(), &cancel).unwrap();
    let id = function_id(&product, "numbers");
    let code = verified.instructions(id).unwrap();
    let create = instruction(code, Opcode::MakeArrayScalar);
    let Operands::MakeArray { dst, base, count } = create.operands else {
        unreachable!()
    };
    let mut wrong_count = product.clone();
    let body = &mut wrong_count.functions[id.index()];
    body.max_out_scalars = (count + 1) as u16;
    replace(
        body,
        create,
        Operands::MakeArray {
            dst,
            base,
            count: count + 1,
        },
    );
    assert_eq!(
        VerifiedCompactProgram::new(wrong_count, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("uninitialized or mistyped array element")
    );

    let store = instruction(code, Opcode::ArraySetScalar);
    let Operands::Abc { a, c, .. } = store.operands else {
        unreachable!()
    };
    let mut wrong_index = product;
    // Incoming scalar register 3 is the initialized bool parameter.
    replace(
        &mut wrong_index.functions[id.index()],
        store,
        Operands::Abc { a, b: 3, c },
    );
    assert_eq!(
        VerifiedCompactProgram::new(wrong_index, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("array index must be an integer value")
    );
}

#[test]
fn source_array_repeat_uses_evaluated_elements_and_exact_u64_count() {
    let cancel = CancellationToken::default();
    let mir = mir_with_level(ARRAYS, OptLevel::None);
    for level in [OptLevel::None, OptLevel::Release] {
        let verified = roundtrip(&emit_with_level(&mir, level, &cancel).unwrap(), &cancel);
        for (name, ty, opcode) in [
            (
                "repeat_numbers",
                BuiltinType::I32,
                Opcode::ArrayRepeatScalar,
            ),
            ("repeat_words", BuiltinType::String, Opcode::ArrayRepeatRef),
        ] {
            let id = function_id(verified.program(), name);
            let code = verified.instructions(id).unwrap();
            let repeat = instruction(code, opcode);
            let Operands::Abc {
                a: dst,
                b: value,
                c: count,
            } = repeat.operands
            else {
                unreachable!()
            };
            assert_eq!(
                verified.function(id).unwrap().refs[dst as usize],
                SlotType::Value(Ty::array(Box::new(Ty::builtin(ty))))
            );
            let calls = code
                .iter()
                .filter(|op| op.opcode == Opcode::CallDirect)
                .collect::<Vec<_>>();
            let (value_site, count_call) = if ty == BuiltinType::I32 {
                let [value_call, count_call] = calls.as_slice() else {
                    panic!("expected exactly one evaluation of each operand");
                };
                assert!(
                    matches!(value_call.operands, Operands::CallDirect { target, result: ResultSlot::Scalar(result), .. }
                    if result == value && target as usize == function_id(verified.program(), "increment").index())
                );
                (value_call.start_pc, *count_call)
            } else {
                let [value_call, count_call] = calls.as_slice() else {
                    panic!("expected exactly one evaluation of each operand, even for zero");
                };
                assert!(
                    matches!(value_call.operands, Operands::CallDirect { target, result: ResultSlot::Unit, .. }
                    if target as usize == function_id(verified.program(), "before_first").index())
                );
                let literal = instruction(code, Opcode::LoadString);
                assert!(value_call.start_pc < literal.start_pc);
                assert!(matches!(literal.operands, Operands::Index { reg, index }
                    if reg == value && verified.string_literal(id, index) == Some("keep")));
                (literal.start_pc, *count_call)
            };
            assert!(
                matches!(count_call.operands, Operands::CallDirect { target, result: ResultSlot::Scalar(result), .. }
                if result == count && target as usize == function_id(verified.program(), "repeat_count").index())
            );
            assert!(value_site < count_call.start_pc && count_call.start_pc < repeat.start_pc);
        }
    }
}

#[test]
fn array_repeat_verifier_rejects_wrong_types_and_nonrepeatable_shared_objects() {
    let cancel = CancellationToken::default();
    let product = emit(&mir_with_level(ARRAYS, OptLevel::None), &cancel).unwrap();
    let verified = VerifiedCompactProgram::new(product.clone(), &cancel).unwrap();
    let id = function_id(&product, "repeat_numbers");
    let repeat = instruction(
        verified.instructions(id).unwrap(),
        Opcode::ArrayRepeatScalar,
    );
    let Operands::Abc { a, b, c } = repeat.operands else {
        unreachable!()
    };
    // Scalar parameter 2 is initialized but has exact type u32, not i32 or u64.
    for operands in [Operands::Abc { a, b: 2, c }, Operands::Abc { a, b, c: 2 }] {
        let mut draft = product.clone();
        replace(&mut draft.functions[id.index()], repeat, operands);
        assert_eq!(
            VerifiedCompactProgram::new(draft, &cancel).unwrap_err(),
            VerifyError::InvalidProduct("local operand exact type")
        );
    }

    // Exact and initialized operands don't make a shared array repeatable,
    // even when the element is itself a value-like tuple.
    for name in ["set_nested", "set_wrapped"] {
        let mut nested = product.clone();
        let id = function_id(&nested, name);
        let store = instruction(verified.instructions(id).unwrap(), Opcode::ArraySetRef);
        let Operands::Abc {
            a,
            b: index,
            c: value,
        } = store.operands
        else {
            unreachable!()
        };
        let forged = encode(
            Opcode::ArrayRepeatRef,
            Operands::Abc {
                a,
                b: value,
                c: index,
            },
        )
        .unwrap();
        nested.functions[id.index()].words[store.start_pc..store.next_pc]
            .copy_from_slice(forged.as_words());
        assert_eq!(
            VerifiedCompactProgram::new(nested, &cancel).unwrap_err(),
            VerifyError::InvalidProduct(
                "array repeat requires an inhabited builtin or repeatable tuple element"
            )
        );
    }
}

#[test]
fn join_keeps_order_and_does_not_grant_arbitrary_native_reentry_evidence() {
    let cancel = CancellationToken::default();
    let mir = with_join_intrinsic(&cancel);
    let product = emit(&mir, &cancel).unwrap();
    let verified = roundtrip(&product, &cancel);
    let id = function_id(&product, "parts");
    let code = verified.instructions(id).unwrap();
    let mut order = Vec::new();
    let mut fragment_regs = Vec::new();
    for op in code {
        match (op.opcode, op.operands) {
            (
                _,
                Operands::CallDirect {
                    target,
                    result: ResultSlot::Unit,
                    ..
                },
            ) => {
                let body = verified
                    .function(FunctionRef::new(target as usize))
                    .unwrap();
                order.push(body.identity.declaration.name().unwrap());
            }
            (Opcode::LoadString, Operands::Index { reg, index }) => {
                let literal = verified.string_literal(id, index).unwrap();
                if literal != "·" {
                    order.push(literal);
                    fragment_regs.push(reg);
                }
            }
            _ => {}
        }
    }
    assert_eq!(order, ["before_first", "first", "before_second", "second"]);
    let site = code
        .iter()
        .position(|op| op.opcode == Opcode::MakeArrayRef)
        .unwrap();
    let Operands::MakeArray {
        dst,
        base,
        count: 2,
    } = code[site].operands
    else {
        unreachable!()
    };
    for (offset, result) in fragment_regs.into_iter().enumerate() {
        let copy = &code[site - 2 + offset];
        assert_eq!(copy.opcode, Opcode::MoveToOutRef);
        assert_eq!(
            copy.operands,
            Operands::Ab {
                a: base + offset as u32,
                b: result
            }
        );
    }
    let join = instruction(code, Opcode::StringPartsJoin);
    assert!(code[site].start_pc < join.start_pc);
    let Operands::Abc { a, b, c } = join.operands else {
        unreachable!()
    };
    assert_eq!(b, dst);
    let Operands::Index { reg, index } = instruction(code, Opcode::LoadString).operands else {
        unreachable!()
    };
    assert_eq!(reg, c);
    assert_eq!(verified.string_literal(id, index), Some("·"));
    let mut wrong_separator = product.clone();
    replace(
        &mut wrong_separator.functions[id.index()],
        join,
        Operands::Abc { a, b, c: b },
    );
    assert_eq!(
        VerifiedCompactProgram::new(wrong_separator, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("local operand exact type")
    );

    let record_for = |candidate: &CompactProgram, id: FunctionRef| {
        candidate
            .update_evidence
            .bodies
            .iter()
            .position(|body| body.requirement.origin == candidate.functions[id.index()].identity)
            .unwrap()
    };
    let mut forged = product;
    let bad = record_for(&forged, function_id(&forged, "words"));
    let reentry = CallRequirement::Unknown(UnknownReason::NativeReentry);
    let actual = record_for(&forged, id);
    assert!(
        forged.update_evidence.bodies[actual]
            .requirement
            .calls
            .contains(&reentry)
    );
    forged.update_evidence.bodies[bad]
        .requirement
        .calls
        .push(reentry);
    assert_eq!(
        VerifiedCompactProgram::new(forged, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("missing checked String Display authority")
    );
}

fn with_join_intrinsic(cancel: &CancellationToken) -> VerifiedMirProgram {
    // Source interpolation also selects a formatter. Start from a checked
    // source array expression and exercise just the intrinsic at its MIR boundary.
    let mut draft = mir_with_level(ARRAYS, OptLevel::None).into_unverified();
    let body = draft
        .modules
        .iter_mut()
        .flat_map(|module| &mut module.functions)
        .find(|body| body.instance.declaration.name() == Some("parts"))
        .unwrap();
    let separator = body
        .blocks
        .iter()
        .flat_map(|block| &block.instructions)
        .find_map(|op| match op {
            Instruction::LoadConst {
                dst,
                constant: Constant::Str(text),
            } if text == "·" => Some(*dst),
            _ => None,
        })
        .unwrap();
    let read = body
        .blocks
        .iter_mut()
        .flat_map(|block| &mut block.instructions)
        .find(|op| matches!(op, Instruction::ReadAggregateIndex { .. }))
        .unwrap();
    let Instruction::ReadAggregateIndex { dst, base, .. } = *read else {
        unreachable!()
    };
    *read = Instruction::Call {
        dst: OperationResult::Value(dst),
        callee: CallTarget::RuntimePrimitive(RuntimePrimitive::StringPartsJoin),
        args: [base, separator].into_iter().collect(),
    };
    let previous = draft.update_evidence;
    draft.update_evidence = build(
        &draft.modules,
        EvidenceInputs {
            sources: previous.sources,
            initializers: previous.initializers,
            selections: previous.selections,
            classifications: previous
                .bodies
                .into_iter()
                .map(|body| (body.requirement.origin, body.classification))
                .collect(),
        },
        cancel,
    )
    .unwrap();
    verify_program(draft, cancel).unwrap()
}

fn roundtrip(product: &CompactProgram, cancel: &CancellationToken) -> VerifiedCompactProgram {
    let bytes = wire::encode(product, cancel).unwrap();
    VerifiedCompactProgram::new(wire::decode(&bytes, cancel).unwrap(), cancel).unwrap()
}

fn function_id(product: &CompactProgram, name: &str) -> FunctionRef {
    FunctionRef::new(function_index(&product.functions, name))
}

fn instruction(code: &[DecodedInstruction], opcode: Opcode) -> &DecodedInstruction {
    code.iter().find(|op| op.opcode == opcode).unwrap()
}
