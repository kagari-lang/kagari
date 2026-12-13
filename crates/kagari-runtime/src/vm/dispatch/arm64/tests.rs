use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::word::{Opcode, Operands};
use kagari_exec::{abi::native_call::EXECUTION_CANCELLATION, ids::FunctionRef};

use super::advance;
use crate::{
    code::{
        ExecPc, StagedProgram,
        tests::{calling_product, emit, i32_constant, verify},
    },
    heap::GcHeap,
    vm::scratch::Registers,
};

#[test]
fn wide_update_stops_at_the_poll_or_first_uncommitted_record() {
    let mut program = calling_product(i32_constant(i32::MIN + 3), false);
    let helper = &mut program.functions[1];
    helper.words.clear();
    helper.debug.origins.clear();
    helper.scalars.resize(257, helper.scalars[0].clone());
    emit(
        helper,
        Opcode::LoadConstWide,
        Operands::Index { reg: 256, index: 0 },
    );
    let update = helper.words.len();
    emit(
        helper,
        Opcode::AddI32Imm,
        Operands::AluImm {
            dst: 256,
            lhs: 256,
            imm: -2,
        },
    );
    let back = helper.words.len();
    emit(
        helper,
        Opcode::JumpBack,
        Operands::Jump {
            offset: update as i64 - back as i64,
        },
    );

    let image = StagedProgram::link(verify(program), &CancellationToken::default()).unwrap();
    let body = image.image.function(FunctionRef::new(1)).unwrap();
    let mut heap = GcHeap::new();
    let mut registers = Registers {
        scalars: &mut [0; 257],
        refs: &mut [],
    };
    // SAFETY: the verified helper has no inputs or managed values. Its
    // complete bank and selected body stay live for both calls.
    let mut rest = unsafe { advance(body, body.suffix(body.entry_pc), &mut registers, &mut heap) };
    if EXECUTION_CANCELLATION {
        assert_eq!(body.word_pc(body.position(rest)), back);
        assert_eq!(registers.scalars[256], (i32::MIN + 1) as u64);
        // SAFETY: emulate a successful poll and take its exact verified
        // edge. The frame and the loans are unchanged.
        let target = ExecPc::branch(&rest[0]);
        rest = unsafe { advance(body, body.suffix(target), &mut registers, &mut heap) };
    }
    assert_eq!(body.word_pc(body.position(rest)), update);
    assert_eq!(registers.scalars[256], (i32::MIN + 1) as u64);
    assert_eq!(registers.scalars[0], 0);
}
