use super::source::{function_index, mir_with_level, replace, snapshot};
use crate::bytecode::compact_emit::{emit, emit_with_level};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    program::{CompactModule, CompactProgram, contract::BodyRole},
    verify::{VerifiedCompactProgram, VerifyError},
    wire,
    word::{DecodedInstruction, Opcode, Operands, ResultSlot, encode},
};
use kagari_exec::ids::FunctionRef;
use kagari_mir::passes::OptLevel;
use std::assert_matches;

const STATICS: &str = include_str!("../../../../tests/fixtures/compact-statics.kgr");

#[test]
fn static_assignment_preserves_initialization_and_the_post_rhs_operand() {
    let cancel = CancellationToken::default();
    for level in [OptLevel::None, OptLevel::Release] {
        let mir = mir_with_level(STATICS, level);
        let draft = emit_with_level(&mir, level, &cancel).unwrap();
        let bytes = wire::encode(&draft, &cancel).unwrap();
        let verified =
            VerifiedCompactProgram::new(wire::decode(&bytes, &cancel).unwrap(), &cancel).unwrap();
        let program = verified.program();
        for name in ["plain", "compound"] {
            let id = FunctionRef::new(function_index(&program.functions, name));
            let code = verified.instructions(id).unwrap();
            let (load, call, store) = assignment(code);
            assert!(load.start_pc < call.start_pc && call.start_pc < store.start_pc);
            let (_, read_index) = index_operand(load);
            let (written, write_index) = index_operand(store);
            assert_eq!(read_index, write_index);
            let descriptor = verified.static_descriptor(id, read_index).unwrap();
            assert_eq!(descriptor.contract.name, "COUNT");
            assert_ne!(
                &descriptor.contract.supplier,
                verified.function(id).unwrap().identity.module()
            );
            let recipe = verified.function(descriptor.initializer).unwrap();
            assert_eq!(recipe.role, BodyRole::Initializer);
            assert!(recipe.signature.params.is_empty());
            assert_eq!(recipe.signature.result, descriptor.contract.ty);
            let Operands::CallDirect {
                result: ResultSlot::Scalar(rhs),
                target,
                ..
            } = call.operands
            else {
                panic!("expected the RHS call")
            };
            assert_eq!(
                program.functions[target as usize]
                    .identity
                    .declaration
                    .name(),
                Some("rhs")
            );
            let mut rereads = code.iter().filter(|op| {
                op.opcode == Opcode::LoadStaticScalar
                    && call.start_pc < op.start_pc
                    && op.start_pc < store.start_pc
            });
            if name == "plain" {
                assert_eq!(written, rhs);
            } else {
                let current = rereads.next().expect("compound operand");
                let (value, index) = index_operand(current);
                assert_eq!(index, read_index);
                let add = instruction(code, Opcode::AddI32);
                assert!(current.start_pc < add.start_pc && add.start_pc < store.start_pc);
                assert_eq!(
                    add.operands,
                    Operands::Abc {
                        a: written,
                        b: value,
                        c: rhs
                    }
                );
            }
            assert!(rereads.next().is_none());
        }

        assert_recipe_ownership(&verified);

        let exchange = FunctionRef::new(function_index(&program.functions, "exchange"));
        let code = verified.instructions(exchange).unwrap();
        let (previous, index) = index_operand(instruction(code, Opcode::LoadStaticRef));
        let (_, written_index) = index_operand(instruction(code, Opcode::StoreStaticRef));
        assert_eq!(index, written_index);
        let body = verified.function(exchange).unwrap();
        assert_eq!(
            verified
                .static_descriptor(exchange, index)
                .unwrap()
                .contract
                .ty,
            body.signature.result
        );
        assert_ne!(
            previous, 0,
            "a read cannot overwrite the live next-value parameter"
        );
    }
}

#[test]
fn static_admission_checks_access_and_canonicalizes_the_declaration_not_the_slot() {
    let cancel = CancellationToken::default();
    let mir = mir_with_level(STATICS, OptLevel::None);
    let program = emit(&mir, &cancel).unwrap();
    let verified = VerifiedCompactProgram::new(program.clone(), &cancel).unwrap();
    let root = program.root.index();
    let module = &program.modules[root];
    let plain = function_index(&program.functions, "plain");
    let code = verified.instructions(FunctionRef::new(plain)).unwrap();
    let (load, call, store) = assignment(code);
    let (reg, count) = index_operand(store);
    let fixed = static_index(module, "FIXED");
    let other = static_index(module, "OTHER");
    let mut redirected = program.clone();
    replace(
        &mut redirected.functions[plain],
        store,
        Operands::Index { reg, index: other },
    );
    let updated = VerifiedCompactProgram::new(redirected, &cancel).unwrap();
    let id = FunctionRef::new(plain);
    assert_ne!(snapshot(&updated, id), snapshot(&verified, id));
    let admission_error =
        |program: CompactProgram| VerifiedCompactProgram::new(program, &cancel).unwrap_err();

    for (index, error) in [
        (fixed, "store to immutable static"),
        (
            static_index(module, "position"),
            "function-local static access",
        ),
        (module.statics.len() as u32, "static descriptor index"),
    ] {
        let mut corrupt = program.clone();
        replace(
            &mut corrupt.functions[plain],
            store,
            Operands::Index { reg, index },
        );
        assert_matches!(admission_error(corrupt), VerifyError::InvalidProduct { reason: actual, .. } if actual == error);
    }

    let mut wrong_type = program.clone();
    // The scalar register 0 of `plain` is its bool parameter, not an i32.
    replace(
        &mut wrong_type.functions[plain],
        store,
        Operands::Index {
            reg: 0,
            index: count,
        },
    );
    assert_matches!(
        admission_error(wrong_type),
        VerifyError::InvalidProduct {
            reason: "local operand exact type",
            ..
        }
    );

    let mut dirty_window = program.clone();
    let body = &mut dirty_window.functions[plain];
    body.max_out_scalars = 1;
    let stage = encode(
        Opcode::MoveToOutScalar,
        Operands::Ab {
            a: body.scalars.len() as u32,
            b: 0,
        },
    )
    .unwrap();
    assert_eq!(load.start_pc, 0);
    let prefix = stage.as_words();
    body.words.splice(..0, prefix.iter().copied());
    for origin in &mut body.debug.origins {
        origin.pc += prefix.len() as u32;
    }
    for local in &mut body.debug.locals {
        local.pcs.start += prefix.len() as u32;
        local.pcs.end += prefix.len() as u32;
    }
    assert_matches!(
        admission_error(dirty_window),
        VerifyError::InvalidProduct {
            reason: "dirty outgoing window at static access",
            ..
        }
    );

    let mut ordinary_recipe_call = program.clone();
    let Operands::CallDirect {
        ref_base,
        scalar_base,
        result,
        ..
    } = call.operands
    else {
        unreachable!()
    };
    replace(
        &mut ordinary_recipe_call.functions[plain],
        call,
        Operands::CallDirect {
            ref_base,
            scalar_base,
            result,
            target: module.statics[count as usize].initializer.index() as u32,
        },
    );
    assert_matches!(
        admission_error(ordinary_recipe_call),
        VerifyError::InvalidProduct {
            reason: "direct call requires an ordinary body",
            ..
        }
    );

    let mut relocated = program.clone();
    relocated.modules[root]
        .statics
        .swap(count as usize, other as usize);
    for (i, body) in relocated.functions.iter_mut().enumerate() {
        if body.identity.module() != &module.identity {
            continue;
        }
        for op in verified.instructions(FunctionRef::new(i)).unwrap() {
            if !matches!(
                op.opcode,
                Opcode::LoadStaticScalar
                    | Opcode::LoadStaticRef
                    | Opcode::StoreStaticScalar
                    | Opcode::StoreStaticRef
            ) {
                continue;
            }
            let (reg, index) = index_operand(op);
            let index = if index == count {
                other
            } else if index == other {
                count
            } else {
                continue;
            };
            replace(body, op, Operands::Index { reg, index });
        }
    }
    VerifiedCompactProgram::new(relocated, &cancel)
        .expect("local descriptor renumbering should preserve evidence");
}

fn assert_recipe_ownership(verified: &VerifiedCompactProgram) {
    let program = verified.program();
    let module = &program.modules[program.root.index()];
    let descriptor = |name| &module.statics[static_index(module, name) as usize];
    let answer = descriptor("answer");
    let increment = descriptor("increment");
    assert_ne!(answer.initializer, increment.initializer);
    assert!(increment.permitted.as_ref().unwrap().iter().any(|id| {
        let body = verified.function(*id).unwrap();
        body.role == BodyRole::Ordinary && body.identity.declaration.name() == Some("nested")
    }));
    let op = instruction(
        verified.instructions(answer.initializer).unwrap(),
        Opcode::MakeClosure,
    );
    let Operands::MakeClosure { target, .. } = op.operands else {
        unreachable!()
    };
    assert_eq!(program.functions[target as usize].role, BodyRole::Captured);
    for descriptor in [answer, increment] {
        assert!(
            program
                .reload
                .as_ref()
                .unwrap()
                .recipes
                .iter()
                .any(|r| r.cell.owner == program.root
                    && module.statics[r.cell.index as usize].initializer == descriptor.initializer)
        );
    }
}

fn static_index(module: &CompactModule, name: &str) -> u32 {
    module
        .statics
        .iter()
        .position(|slot| slot.contract.name == name)
        .unwrap() as u32
}

fn assignment(
    code: &[DecodedInstruction],
) -> (
    &DecodedInstruction,
    &DecodedInstruction,
    &DecodedInstruction,
) {
    (
        instruction(code, Opcode::LoadStaticScalar),
        instruction(code, Opcode::CallDirect),
        instruction(code, Opcode::StoreStaticScalar),
    )
}

fn instruction(code: &[DecodedInstruction], opcode: Opcode) -> &DecodedInstruction {
    code.iter().find(|op| op.opcode == opcode).unwrap()
}

fn index_operand(instruction: &DecodedInstruction) -> (u32, u32) {
    let Operands::Index { reg, index } = instruction.operands else {
        panic!("expected indexed operand")
    };
    (reg, index)
}
