use super::*;
use cranelift_codegen::{
    cursor::{Cursor, FuncCursor},
    ir::{
        AbiParam, MemFlagsData,
        Opcode::{Iadd, Imul, Isub, SaddOverflow, SmulOverflow, Srem, SsubOverflow, Urem},
    },
    settings, verify_function,
};

// The first increment is unconditional. Only a successful back edge has
// next < limit. In particular the exit argument can be the signed maximum.
fn loop_ops(ty: Type, start: i64, step: i64, seed: i64) -> [Opcode; 5] {
    let mut func = Function::new();
    func.signature.params.push(AbiParam::new(ty));
    func.signature.returns.push(AbiParam::new(ty));
    let [entry, head, multiply, subtract, check, done, success, error] =
        std::array::from_fn(|_| func.dfg.make_block());
    let limit = func.dfg.append_block_param(entry, ty);
    let index = func.dfg.append_block_param(head, ty);
    let state = func.dfg.append_block_param(head, ty);
    // The slow-path join forwards an unchanged induction value. It
    // must retain a bound already established on the previous back edge.
    let forwarded = func.dfg.append_block_param(multiply, ty);
    let last = func.dfg.append_block_param(done, ty);
    let mut c = FuncCursor::new(&mut func);
    c.insert_block(entry);
    let start = c.ins().iconst(ty, start);
    let seed = c.ins().iconst(ty, seed);
    c.ins().jump(head, &[start.into(), seed.into()]);

    c.insert_block(head);
    let factor = c.ins().iconst(ty, -3);
    let (product, overflow) = c.ins().smul_overflow(state, factor);
    c.ins()
        .brif(overflow, error, &[], multiply, &[index.into()]);
    c.insert_block(multiply);
    let origin = c.ins().iconst(ty, 7);
    let (delta, overflow) = c.ins().ssub_overflow(origin, product);
    c.ins().brif(overflow, error, &[], subtract, &[]);
    c.insert_block(subtract);
    let modulus = c.ins().iconst(ty, 127);
    let updated = c.ins().srem(delta, modulus);
    let step = c.ins().iconst(ty, step);
    let (next, overflow) = c.ins().sadd_overflow(forwarded, step);
    c.ins().brif(overflow, error, &[], check, &[]);
    c.insert_block(check);
    let again = c.ins().icmp(IntCC::SignedLessThan, next, limit);
    c.ins().brif(
        again,
        head,
        &[next.into(), updated.into()],
        done,
        &[next.into()],
    );
    c.insert_block(done);
    let one = c.ins().iconst(ty, 1);
    let (result, overflow) = c.ins().sadd_overflow(last, one);
    c.ins().brif(overflow, error, &[], success, &[]);
    c.insert_block(success);
    c.ins().return_(&[result]);
    c.insert_block(error);
    c.ins().return_(&[limit]);

    simplify(&mut func, &CancellationToken::default()).unwrap();
    verify_function(&func, &settings::Flags::new(settings::builder())).unwrap();
    [product, delta, updated, next, result]
        .map(|v| func.dfg.insts[func.dfg.value_def(v).unwrap_inst()].opcode())
}

#[test]
fn signed_induction_joins_entry_and_back_edge_without_constraining_exit() {
    assert_eq!(
        loop_ops(I32, 0, 1, 1),
        [Imul, Isub, Urem, Iadd, SaddOverflow]
    );
    // The first value of (7 - seed * -3) % 127 is negative. Step two may
    // skip the limit, even when started at zero.
    assert_eq!(
        loop_ops(I64, 0, 2, -3),
        [Imul, Isub, Srem, SaddOverflow, SaddOverflow]
    );
    // A later small remainder cannot constrain the initial argument.
    assert_eq!(
        loop_ops(I64, i64::MAX, 1, i64::MIN),
        [SmulOverflow, SsubOverflow, Srem, SaddOverflow, SaddOverflow]
    );
}

#[test]
fn signed_remainder_preserves_unknown_divisors_and_reuses_in_range_values() {
    let mut func = Function::new();
    func.signature.params.push(AbiParam::new(I32));
    func.signature.returns.push(AbiParam::new(I32));
    let entry = func.dfg.make_block();
    let input = func.dfg.append_block_param(entry, I32);
    let mut c = FuncCursor::new(&mut func);
    c.insert_block(entry);
    let masked = c.ins().band_imm_u(input, 31);
    let identity = c.ins().srem_imm_s(masked, 32);
    let small = c.ins().srem_imm_s(identity, 8);
    // Nonnegative inputs no longer prove a nonnegative remainder after a
    // potentially wrapping addition, even with a known positive divisor.
    let wrapped = c.ins().iadd_imm_s(small, i64::from(i32::MAX));
    let signed = c.ins().srem_imm_s(wrapped, 5);
    let unknown = c.ins().srem(small, input);
    let result = c.ins().iadd(signed, unknown);
    c.ins().return_(&[result]);

    simplify(&mut func, &CancellationToken::default()).unwrap();
    verify_function(&func, &settings::Flags::new(settings::builder())).unwrap();
    assert_eq!(func.dfg.resolve_aliases(identity), masked);
    let op = |v| func.dfg.insts[func.dfg.value_def(v).unwrap_inst()].opcode();
    assert_eq!(op(small), Opcode::Band);
    assert_eq!(op(signed), Opcode::Srem);
    assert_eq!(op(unknown), Opcode::Srem);
}

#[test]
fn negative_factor_needs_all_incoming_bits_and_a_single_consumer() {
    let mut func = Function::new();
    func.signature.params.push(AbiParam::new(F32));
    func.signature.returns.push(AbiParam::new(F32));
    let entry = func.dfg.make_block();
    let join = func.dfg.make_block();
    let value = func.dfg.append_block_param(entry, F32);
    let factor = func.dfg.append_block_param(join, F32);
    let mixed = func.dfg.append_block_param(join, F32);
    let mut c = FuncCursor::new(&mut func);
    c.insert_block(entry);
    let bits = c.ins().iconst(I32, i64::from((-1.0f32).to_bits() as i32));
    let negative = c.ins().bitcast(F32, MemFlagsData::new(), bits);
    let x = c.ins().bitcast(I32, MemFlagsData::new(), value);
    c.ins().brif(
        x,
        join,
        &[negative.into(), negative.into()],
        join,
        &[negative.into(), value.into()],
    );

    c.insert_block(join);
    let product = c.ins().fmul(factor, value);
    let difference = c.ins().fadd(value, product);
    let unknown = c.ins().fmul(value, mixed);
    let opaque = c.ins().fadd(unknown, difference);
    let shared = c.ins().fmul(value, factor);
    let first = c.ins().fadd(shared, opaque);
    let second = c.ins().fadd(first, shared);
    c.ins().return_(&[second]);
    simplify(&mut func, &CancellationToken::default()).unwrap();
    verify_function(&func, &settings::Flags::new(settings::builder())).unwrap();
    let op = |v| func.dfg.insts[func.dfg.value_def(v).unwrap_inst()].opcode();
    assert_eq!(op(difference), Opcode::Fsub);
    for sum in [opaque, first, second] {
        assert_eq!(op(sum), Opcode::Fadd);
    }
}
