use super::*;
use cranelift_codegen::{
    cursor::{Cursor, FuncCursor},
    ir::{
        AbiParam, MemFlagsData,
        Opcode::{
            Band, Iadd, Imul, Isub, Jump, SaddOverflow, SmulOverflow, Srem, SsubOverflow, Urem,
        },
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
    let step_check = c.ins().brif(overflow, error, &[], check, &[]);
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
    let exit_check = c.ins().brif(overflow, error, &[], success, &[]);
    c.insert_block(success);
    c.ins().return_(&[result]);
    c.insert_block(error);
    c.ins().return_(&[limit]);

    simplify(&mut func, &CancellationToken::default()).unwrap();
    verify_function(&func, &settings::Flags::new(settings::builder())).unwrap();
    let op = |v| func.dfg.insts[func.dfg.value_def(v).unwrap_inst()].opcode();
    let test = |branch: Inst| match func.dfg.insts[branch] {
        InstructionData::Brif { arg, blocks, .. } => {
            assert_eq!(blocks[0].block(&func.dfg.value_lists), error);
            op(arg)
        }
        data => data.opcode(),
    };
    [
        op(product),
        op(delta),
        op(updated),
        test(step_check),
        test(exit_check),
    ]
}

#[test]
fn signed_induction_joins_entry_and_back_edge_without_constraining_exit() {
    assert_eq!(loop_ops(I32, 0, 1, 1), [Imul, Isub, Urem, Jump, Band]);
    // The first value of (7 - seed * -3) % 127 is negative. Step two may
    // skip the limit, even when started at zero.
    assert_eq!(loop_ops(I64, 0, 2, -3), [Imul, Isub, Srem, Band, Band]);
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

#[test]
fn unsigned_comparison_needs_the_entire_index_range_and_preserves_edge_values() {
    let mut func = Function::new();
    func.signature.params.push(AbiParam::new(I64));
    func.signature.returns.push(AbiParam::new(I64));
    let [entry, equal, high, signed, done] = std::array::from_fn(|_| func.dfg.make_block());
    let input = func.dfg.append_block_param(entry, I64);
    let index = func.dfg.append_block_param(equal, I64);
    let out = func.dfg.append_block_param(done, I64);
    let mut c = FuncCursor::new(&mut func);
    c.insert_block(entry);
    let masked = c.ins().band_imm_u(input, 255);
    let length = c.ins().iconst(I64, 256);
    let valid = c.ins().icmp(IntCC::UnsignedLessThan, masked, length);
    let safe = c
        .ins()
        .brif(valid, equal, &[masked.into()], done, &[input.into()]);
    c.insert_block(equal);
    let last = c.ins().iconst(I64, 255);
    let valid = c.ins().icmp(IntCC::UnsignedLessThan, index, last);
    let boundary = c.ins().brif(valid, high, &[], done, &[index.into()]);
    c.insert_block(high);
    let big = c.ins().iconst(I64, 1i64 << 32);
    let valid = c.ins().icmp(IntCC::UnsignedLessThan, big, length);
    let wide = c.ins().brif(valid, done, &[big.into()], signed, &[]);
    c.insert_block(signed);
    let negative = c.ins().iconst(I64, -1);
    let valid = c.ins().icmp(IntCC::UnsignedLessThan, negative, length);
    let sign = c
        .ins()
        .brif(valid, done, &[negative.into()], done, &[length.into()]);
    c.insert_block(done);
    c.ins().return_(&[out]);
    simplify(&mut func, &CancellationToken::default()).unwrap();
    verify_function(&func, &settings::Flags::new(settings::builder())).unwrap();
    let InstructionData::Jump { destination, .. } = func.dfg.insts[safe] else {
        panic!("proven access still conditional");
    };
    assert_eq!(destination.block(&func.dfg.value_lists), equal);
    assert_eq!(func.dfg.inst_values(safe).collect::<Vec<_>>(), [masked]);
    for branch in [boundary, wide, sign] {
        assert_eq!(func.dfg.insts[branch].opcode(), Opcode::Brif);
    }
}

#[test]
fn only_a_unique_taken_edge_carries_the_limit_to_a_separate_jump() {
    for both in [true, false] {
        let mut func = Function::new();
        func.signature.params.push(AbiParam::new(I32));
        let [entry, head, check, latch, done] = std::array::from_fn(|_| func.dfg.make_block());
        let limit = func.dfg.append_block_param(entry, I32);
        let index = func.dfg.append_block_param(head, I32);
        let mut c = FuncCursor::new(&mut func);
        c.insert_block(entry);
        let zero = c.ins().iconst(I32, 0);
        c.ins().jump(head, &[zero.into()]);
        c.insert_block(head);
        let one = c.ins().iconst(I32, 1);
        let (next, overflow) = c.ins().sadd_overflow(index, one);
        let test = c.ins().brif(overflow, done, &[], check, &[]);
        c.insert_block(check);
        let again = c.ins().icmp(IntCC::SignedLessThan, next, limit);
        c.ins()
            .brif(again, latch, &[], if both { latch } else { done }, &[]);
        c.insert_block(latch);
        c.ins().jump(head, &[next.into()]);
        c.insert_block(done);
        c.ins().return_(&[]);

        simplify(&mut func, &CancellationToken::default()).unwrap();
        verify_function(&func, &settings::Flags::new(settings::builder())).unwrap();
        let step = func.dfg.insts[func.dfg.value_def(next).unwrap_inst()].opcode();
        assert_eq!(step, Iadd);
        assert_eq!(
            func.dfg.insts[test].opcode(),
            if both { Opcode::Brif } else { Jump }
        );
    }
}

/// Both arms may pass different arguments to one destination. Only
/// branches inside a uniquely reached arm can rely on its direction.
#[test]
fn repeated_condition_preserves_edge_arguments_and_forgets_both_arms_at_a_join() {
    let mut context = Context::new();
    let f = &mut context.func;
    f.signature.params.push(AbiParam::new(I32));
    f.signature.returns.push(AbiParam::new(I32));
    let [entry, yes, no, merge, same, exit] = std::array::from_fn(|_| f.dfg.make_block());
    let x = f.dfg.append_block_param(entry, I32);
    let at_merge = f.dfg.append_block_param(merge, I32);
    let next = f.dfg.append_block_param(same, I32);
    let result = f.dfg.append_block_param(exit, I32);
    let mut c = FuncCursor::new(f);
    c.insert_block(entry);
    let zero = c.ins().iconst(I32, 0);
    let flag = c.ins().icmp(IntCC::SignedLessThan, x, zero);
    c.ins().brif(flag, yes, &[], no, &[]);
    let folded = [yes, no].map(|block| {
        c.insert_block(block);
        c.ins()
            .brif(flag, merge, &[x.into()], merge, &[zero.into()])
    });
    c.insert_block(merge);
    let joined = c
        .ins()
        .brif(flag, same, &[zero.into()], same, &[at_merge.into()]);
    c.insert_block(same);
    let ambiguous = c.ins().brif(flag, exit, &[next.into()], exit, &[x.into()]);
    c.insert_block(exit);
    c.ins().return_(&[result]);

    context.flowgraph();
    fold_proven_edges(&mut context);
    let f = &context.func;
    verify_function(f, &settings::Flags::new(settings::builder())).unwrap();
    for (inst, expected) in folded.into_iter().zip([x, zero]) {
        assert_eq!(f.dfg.insts[inst].opcode(), Opcode::Jump);
        assert_eq!(f.dfg.inst_values(inst).collect::<Vec<_>>(), [expected]);
    }
    for inst in [joined, ambiguous] {
        assert_eq!(f.dfg.insts[inst].opcode(), Opcode::Brif);
    }
}

#[test]
fn a_changing_loop_condition_reaches_the_join_through_both_arms() {
    let mut context = Context::new();
    let f = &mut context.func;
    f.signature.params.push(AbiParam::new(I32));
    let [entry, head, via, join, exit] = std::array::from_fn(|_| f.dfg.make_block());
    let input = f.dfg.append_block_param(entry, I32);
    let flag = f.dfg.append_block_param(head, I32);
    let mut c = FuncCursor::new(f);
    c.insert_block(entry);
    let zero = c.ins().iconst(I32, 0);
    c.ins().jump(head, &[input.into()]);
    c.insert_block(head);
    let first = c.ins().brif(flag, via, &[], join, &[]);
    c.insert_block(via);
    let repeated = c.ins().brif(flag, join, &[], exit, &[]);
    c.insert_block(join);
    // Head dominates this block. Neither of its outgoing edges does.
    // A nonzero input reaches this test first with true, then false.
    let again = c.ins().brif(flag, head, &[zero.into()], exit, &[]);
    c.insert_block(exit);
    c.ins().return_(&[]);

    context.flowgraph();
    fold_proven_edges(&mut context);
    context
        .verify(&settings::Flags::new(settings::builder()))
        .unwrap();
    let insts = &context.func.dfg.insts;
    assert_eq!(insts[first].opcode(), Opcode::Brif);
    assert_eq!(insts[repeated].opcode(), Opcode::Jump);
    assert_eq!(insts[again].opcode(), Opcode::Brif);
}
