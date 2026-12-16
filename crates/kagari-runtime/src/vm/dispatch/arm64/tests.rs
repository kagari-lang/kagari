use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    program::{Origin, PcOrigin},
    word::{Opcode, Operands},
};
use kagari_exec::{abi::native_call::EXECUTION_CANCELLATION, ids::FunctionRef};
use kagari_types::arithmetic::OverflowPolicy;

use super::advance;
use crate::{
    code::{
        ExecPc, StagedProgram,
        tests::{calling_product, emit, i32_constant, verify},
    },
    heap::GcHeap,
    vm::{RuntimeLimits, Value, Vm, scratch::Registers},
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

#[test]
fn counted_step_returns_before_a_polling_update_or_overflow() {
    let mut program = calling_product(i32_constant(i32::MIN + 3), false);
    let helper = &mut program.functions[1];
    helper.words.clear();
    helper.debug.origins.clear();
    helper.scalars.resize(3, helper.scalars[0].clone());
    emit(
        helper,
        Opcode::LoadConst,
        Operands::Index { reg: 0, index: 0 },
    );
    emit(helper, Opcode::LoadImmI, Operands::Imm { dst: 1, imm: 0 });
    emit(helper, Opcode::MoveScalar, Operands::Ab { a: 2, b: 0 });
    let update = helper.words.len();
    emit(
        helper,
        Opcode::ForLoopI32,
        Operands::ForLoop {
            index: 0,
            limit: 1,
            step: -2,
            offset: -1,
        },
    );
    helper.debug.origins.push(PcOrigin {
        pc: (helper.words.len() - 1) as u32,
        origin: Origin::Synthetic,
    });
    emit(helper, Opcode::ReturnScalar, Operands::A { a: 0 });

    let cancel = CancellationToken::default();
    let image = StagedProgram::link(verify(program.clone()), &cancel).unwrap();
    let body = image.image.function(FunctionRef::new(1)).unwrap();
    let mut heap = GcHeap::new();
    let mut registers = Registers {
        scalars: &mut [0; 3],
        refs: &mut [],
    };
    // SAFETY: verified, input-free helper with its full scalar window.
    let rest = unsafe { advance(body, body.suffix(body.entry_pc), &mut registers, &mut heap) };
    assert_eq!(body.word_pc(body.position(rest)), update);
    // A taken edge can require a poll after the write. In that build
    // Rust owns the entire update. Otherwise the second update overflows.
    let expected = if EXECUTION_CANCELLATION {
        i32::MIN + 3
    } else {
        i32::MIN + 1
    } as u64;
    assert_eq!(registers.scalars, &[expected, 0, expected]);

    // The same uncommitted record must be retried exactly once in Rust.
    // The second step wraps to MAX and falls through instead of looping.
    program.overflow = OverflowPolicy::Wrapping;
    let image = StagedProgram::link(verify(program), &cancel).unwrap();
    let mut vm = Vm::dedicated(image.image, RuntimeLimits::default());
    assert!(matches!(
        vm.run(FunctionRef::new(1), &[], &cancel),
        Ok(Value::Scalar(bits)) if bits == i32::MAX as u64
    ));
}

#[test]
fn signed_remainder_and_product_stop_before_an_overlapping_overflow() {
    let mut program = calling_product(i32_constant(-65539), false);
    let helper = &mut program.functions[1];
    helper.words.clear();
    helper.debug.origins.clear();
    helper.scalars.resize(2, helper.scalars[0].clone());
    emit(
        helper,
        Opcode::LoadConst,
        Operands::Index { reg: 0, index: 0 },
    );
    emit(
        helper,
        Opcode::RemI32Imm,
        Operands::AluImm {
            dst: 1,
            lhs: 0,
            imm: -65536,
        },
    );
    emit(
        helper,
        Opcode::MulI32Imm,
        Operands::AluImm {
            dst: 1,
            lhs: 1,
            imm: -7,
        },
    );
    emit(helper, Opcode::MulI32, Operands::Abc { a: 0, b: 0, c: 1 });
    let product = helper.words.len();
    emit(helper, Opcode::MulI32, Operands::Abc { a: 0, b: 0, c: 0 });
    emit(helper, Opcode::ReturnScalar, Operands::A { a: 0 });

    let cancel = CancellationToken::default();
    let image = StagedProgram::link(verify(program), &cancel).unwrap();
    let body = image.image.function(FunctionRef::new(1)).unwrap();
    let mut heap = GcHeap::new();
    let mut registers = Registers {
        scalars: &mut [0; 2],
        refs: &mut [],
    };
    // SAFETY: the input-free helper has its entire verified scalar bank.
    let rest = unsafe { advance(body, body.suffix(body.entry_pc), &mut registers, &mut heap) };
    assert_eq!(body.word_pc(body.position(rest)), product);
    assert_eq!(registers.scalars, &[(-65539_i64 * 21) as u64, 21]);
}
