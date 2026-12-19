use super::{check, check_body, emit, fixture, with_origin};
use crate::{
    program::{Origin, PcOrigin},
    verify::VerifyError,
    word::{Opcode, Operands, encode},
};
use kagari_types::scalar::BuiltinType;
use std::assert_matches;

#[test]
fn taken_back_edges_require_a_clean_window_at_a_partial_write_join() {
    use BuiltinType::{Bool, I32, I64, Unit};
    use Opcode::{ForLoopI32, ForLoopI64, JumpBack, JumpBackLong};

    for (opcode, index_ty) in [
        (JumpBack, I32),
        (JumpBackLong, I32),
        (ForLoopI32, I32),
        (ForLoopI64, I64),
    ] {
        let mut program = fixture(&[index_ty, index_ty, Bool], &[], Unit);
        let body = &mut program.functions[0];
        body.max_out_scalars = 1;
        emit(
            body,
            Opcode::JumpIfTrue,
            Operands::Branch {
                condition: 2,
                offset: 2,
            },
        );
        let stage = emit(body, Opcode::MoveToOutScalar, Operands::Ab { a: 3, b: 0 });
        let offset = -2;
        let (operands, conditional) = match opcode {
            ForLoopI32 | ForLoopI64 => (
                Operands::ForLoop {
                    index: 0,
                    limit: 1,
                    step: 1,
                    offset,
                },
                true,
            ),
            _ => (Operands::Jump { offset }, false),
        };
        let pc = with_origin(body, opcode, operands);
        if conditional {
            body.debug.origins.push(PcOrigin {
                pc: pc + 1,
                origin: Origin::Synthetic,
            });
        }
        with_origin(body, Opcode::ReturnUnit, Operands::None);
        assert_matches!(
            check(&program),
            Err(VerifyError::InvalidProduct {
                reason: "dirty outgoing window at back edge",
                ..
            }),
            "{opcode:?}"
        );

        // Only the dirty predecessor changes; the branch and its origins are identical.
        program.functions[0].words[stage as usize] =
            encode(Opcode::MoveScalar, Operands::Ab { a: 0, b: 0 })
                .unwrap()
                .as_words()[0];
        let parks = check_body(&program, 0).unwrap().park_liveness;
        assert!(
            parks.is_empty(),
            "back edges are not continuation savepoints"
        );
    }
}
