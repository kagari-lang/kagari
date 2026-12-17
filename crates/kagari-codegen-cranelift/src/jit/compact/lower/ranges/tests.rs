use super::*;
use cranelift_codegen::{
    cursor::{Cursor, FuncCursor},
    ir::{
        AbiParam, MemFlagsData,
        Opcode::{Band, Iadd, Icmp, Imul, Isub, Jump, SmulOverflow, Srem, SsubOverflow, Urem},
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
            if let InstructionData::Binary {
                opcode: Band,
                args: [sum, sign],
            } = func.dfg.insts[func.dfg.value_def(arg).unwrap_inst()]
            {
                assert_eq!(op(sum), Iadd);
                let mask = func.dfg.insts[func.dfg.value_def(sign).unwrap_inst()];
                let InstructionData::UnaryImm {
                    opcode: Opcode::Iconst,
                    imm,
                } = mask
                else {
                    panic!("expected the sign bit");
                };
                assert_eq!(imm.bits(), 1i64 << (ty.bits() - 1));
            } else if let Some((cc, [base, bound])) = comparison(&func.dfg, func.dfg.insts[branch])
            {
                assert_eq!(
                    (op(result), cc, base),
                    (Iadd, IntCC::SignedGreaterThan, last)
                );
                let InstructionData::UnaryImm {
                    opcode: Opcode::Iconst,
                    imm,
                } = func.dfg.insts[func.dfg.value_def(bound).unwrap_inst()]
                else {
                    panic!("expected the last safe input");
                };
                assert_eq!(imm.bits(), i64::MAX - 1);
            }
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
        [SmulOverflow, SsubOverflow, Srem, Band, Icmp]
    );
    // With an in-range product the first increment itself must fail.
    assert_eq!(
        loop_ops(I64, i64::MAX, 1, 1),
        [Imul, Isub, Urem, Band, Icmp]
    );
}

#[test]
fn signed_difference_preserves_the_success_edge_for_zero_and_both_wrap_directions() {
    // MIN - 1 wraps positive, MAX - (-1) wraps negative. Equality can
    // take the second arm and must succeed for either operand order.
    for (ty, reverse) in [(I32, false), (I64, true)] {
        let mut f = Function::new();
        f.signature.params.extend([AbiParam::new(ty); 2]);
        f.signature.returns.push(AbiParam::new(ty));
        let [entry, smaller, other, done] = std::array::from_fn(|_| f.dfg.make_block());
        let [x, y] = std::array::from_fn(|_| f.dfg.append_block_param(entry, ty));
        let out = f.dfg.append_block_param(done, ty);
        let mut c = FuncCursor::new(&mut f);
        c.insert_block(entry);
        let lt = c.ins().icmp(IntCC::SignedLessThan, x, y);
        c.ins().brif(lt, smaller, &[], other, &[]);
        let edges = [smaller, other].map(|block| {
            c.insert_block(block);
            let (a, b) = if reverse { (y, x) } else { (x, y) };
            let (value, overflow) = c.ins().ssub_overflow(a, b);
            let branch = c
                .ins()
                .brif(overflow, done, &[x.into()], done, &[value.into()]);
            (value, overflow, branch)
        });
        c.insert_block(done);
        c.ins().return_(&[out]);
        assert!(simplify(&mut f, &CancellationToken::default()).unwrap());
        verify_function(&f, &settings::Flags::new(settings::builder())).unwrap();
        let op = |v| f.dfg.insts[f.dfg.value_def(v).unwrap_inst()].opcode();
        for (arm, (value, overflow, branch)) in edges.into_iter().enumerate() {
            let InstructionData::Brif { arg, blocks, .. } = f.dfg.insts[branch] else {
                panic!("the difference can overflow");
            };
            let values = blocks.map(|b| {
                b.args(&f.dfg.value_lists)
                    .next()
                    .unwrap()
                    .as_value()
                    .unwrap()
            });
            if reverse && arm == 1 {
                // y <= x cannot distinguish zero from an underflow by sign.
                assert_eq!((op(value), arg), (SsubOverflow, overflow));
                assert_eq!(values, [x, value]);
            } else {
                assert_eq!((op(value), op(arg)), (Isub, Band));
                let negative = !reverse && arm == 0;
                assert_eq!(values, if negative { [value, x] } else { [x, value] });
            }
        }
    }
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
    // Only the predicate may use the modular product. An actual
    // remainder returned by the other arm still needs its original value.
    let private = c.ins().srem_imm_s(masked, 7);
    let multiple = c.ins().icmp_imm_s(IntCC::Equal, private, 0);
    let shared = c.ins().urem_imm_u(input, 5);
    let nonzero = c.ins().icmp_imm_s(IntCC::NotEqual, shared, 0);
    let other = c.ins().select(nonzero, shared, input);
    // Forwarding the second remainder creates a single-use alias. Its
    // producer still supplies the real remainder on the nonzero arm.
    let original = c.ins().srem_imm_s(masked, 5);
    let alias = c.ins().srem_imm_s(original, 8);
    let zero = c.ins().icmp_imm_s(IntCC::Equal, alias, 0);
    let other = c.ins().select(zero, other, original);
    let result = c.ins().select(multiple, result, other);
    c.ins().return_(&[result]);

    simplify(&mut func, &CancellationToken::default()).unwrap();
    verify_function(&func, &settings::Flags::new(settings::builder())).unwrap();
    assert_eq!(func.dfg.resolve_aliases(identity), masked);
    let op = |v| func.dfg.insts[func.dfg.value_def(v).unwrap_inst()].opcode();
    assert_eq!(op(small), Opcode::Band);
    assert_eq!(op(signed), Opcode::Srem);
    assert_eq!(op(unknown), Opcode::Srem);
    assert_eq!(op(private), Imul);
    assert_eq!(op(shared), Urem);
    assert_eq!(func.dfg.resolve_aliases(alias), original);
    assert_eq!(op(original), Urem);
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
    let [entry, check, work, equal, high, signed, done] =
        std::array::from_fn(|_| func.dfg.make_block());
    let input = func.dfg.append_block_param(entry, I64);
    let index = func.dfg.append_block_param(equal, I64);
    let out = func.dfg.append_block_param(done, I64);
    let mut c = FuncCursor::new(&mut func);
    c.insert_block(entry);
    let byte = c.ins().ireduce(I8, input);
    let lane = c.ins().uextend(I32, byte);
    let valid = c.ins().icmp_imm_u(IntCC::UnsignedLessThan, lane, 256);
    let all = c.ins().brif(valid, check, &[], done, &[input.into()]);
    c.insert_block(check);
    let valid = c.ins().icmp_imm_u(IntCC::UnsignedLessThan, lane, 255);
    let last_byte = c.ins().brif(valid, work, &[], done, &[input.into()]);
    c.insert_block(work);
    // Combining two values can exceed either upper bound, up to 255.
    let low = c.ins().band_imm_u(input, 127);
    let high_bit = c.ins().iconst(I64, 128);
    let bank = c.ins().bor(low, high_bit);
    let flip = c.ins().iconst(I64, 64);
    let masked = c.ins().bxor(bank, flip);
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
    let InstructionData::Jump { destination, .. } = func.dfg.insts[all] else {
        panic!("zero-extended byte still conditional");
    };
    assert_eq!(destination.block(&func.dfg.value_lists), check);
    for branch in [last_byte, boundary, wide, sign] {
        assert_eq!(func.dfg.insts[branch].opcode(), Opcode::Brif);
    }
}

#[test]
fn only_a_unique_taken_edge_carries_the_limit_to_a_separate_jump() {
    enum Shape {
        Duplicate,
        Single,
        Store,
        Shared,
    }

    for shape in [Shape::Duplicate, Shape::Single, Shape::Store, Shape::Shared] {
        let both = matches!(shape, Shape::Duplicate);
        let shared = matches!(shape, Shape::Shared);
        let store = matches!(shape, Shape::Store);
        let mut func = Function::new();
        func.signature.params.push(AbiParam::new(I32));
        func.signature.params.push(AbiParam::new(I64));
        let [entry, head, check, latch, done] = std::array::from_fn(|_| func.dfg.make_block());
        let via = shared.then(|| func.dfg.make_block());
        let limit = func.dfg.append_block_param(entry, I32);
        let address = func.dfg.append_block_param(entry, I64);
        let index = func.dfg.append_block_param(head, I32);
        let previous = func.dfg.append_block_param(head, I32);
        let mut c = FuncCursor::new(&mut func);
        c.insert_block(entry);
        let zero = c.ins().iconst(I32, 0);
        c.ins().jump(head, &[zero.into(), limit.into()]);
        c.insert_block(head);
        let one = c.ins().iconst(I32, 1);
        let (next, overflow) = c.ins().sadd_overflow(index, one);
        let test = c.ins().brif(overflow, done, &[], check, &[]);
        c.insert_block(check);
        let again = c.ins().icmp(IntCC::SignedLessThan, next, limit);
        let exit = if both { latch } else { via.unwrap_or(done) };
        let branch = c.ins().brif(again, latch, &[], exit, &[]);
        if let Some(via) = via {
            // At limit == MAX the second predecessor can still pass MAX
            // to the header. Its next increment must retain the error edge.
            c.insert_block(via);
            c.ins().brif(limit, latch, &[], done, &[]);
        }
        c.insert_block(latch);
        if store {
            c.ins().store(MemFlagsData::new(), previous, address, 0);
        }
        c.ins().jump(head, &[next.into(), index.into()]);
        c.insert_block(done);
        c.ins().return_(&[]);

        simplify(&mut func, &CancellationToken::default()).unwrap();
        verify_function(&func, &settings::Flags::new(settings::builder())).unwrap();
        let step = func.dfg.insts[func.dfg.value_def(next).unwrap_inst()].opcode();
        assert_eq!(step, Iadd);
        assert_eq!(
            func.dfg.insts[test].opcode(),
            if both || shared { Opcode::Brif } else { Jump }
        );

        let dfg = &func.dfg;
        let InstructionData::Brif { blocks, .. } = dfg.insts[branch] else {
            panic!("lost the loop exit");
        };
        assert_eq!(blocks[1].block(&dfg.value_lists), exit);
        if both || store || shared {
            assert_eq!(blocks[0].block(&dfg.value_lists), latch);
        } else {
            assert_eq!(blocks[0].block(&dfg.value_lists), head);
            let args: Vec<_> = blocks[0]
                .args(&dfg.value_lists)
                .map(|v| v.as_value())
                .collect();
            assert_eq!(args, [Some(next), Some(index)]);
        }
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
    let [entry, head, via, join, latch, exit] = std::array::from_fn(|_| f.dfg.make_block());
    let input = f.dfg.append_block_param(entry, I32);
    let n = f.dfg.append_block_param(head, I32);
    let next = f.dfg.append_block_param(latch, I32);
    let done = f.dfg.append_block_param(exit, I32);
    f.signature.returns.push(AbiParam::new(I32));
    let mut c = FuncCursor::new(f);
    c.insert_block(entry);
    let zero = c.ins().iconst(I32, 0);
    c.ins().jump(head, &[input.into()]);
    c.insert_block(head);
    let flag = c.ins().icmp(IntCC::NotEqual, n, zero);
    let first = c.ins().brif(flag, via, &[], join, &[]);
    c.insert_block(via);
    let empty = c.ins().icmp(IntCC::Equal, n, zero);
    let repeated = c.ins().brif(empty, exit, &[input.into()], join, &[]);
    c.insert_block(join);
    // Head dominates this block. Neither of its outgoing edges does.
    // A nonzero input reaches this test first with true, then false.
    let again = c.ins().brif(flag, latch, &[zero.into()], exit, &[n.into()]);
    c.insert_block(latch);
    c.ins().jump(head, &[next.into()]);
    c.insert_block(exit);
    c.ins().return_(&[done]);

    context.flowgraph();
    context.compute_loop_analysis();
    order_exits(&mut context);
    fold_proven_edges(&mut context);
    context
        .verify(&settings::Flags::new(settings::builder()))
        .unwrap();
    let insts = &context.func.dfg.insts;
    let dfg = &context.func.dfg;
    for (inst, cc) in [(first, IntCC::NotEqual), (again, IntCC::Equal)] {
        assert_eq!(comparison(dfg, insts[inst]), Some((cc, [n, zero])));
    }
    let InstructionData::Jump { destination, .. } = insts[repeated] else {
        panic!("the opposite comparison is known on the nonzero arm");
    };
    assert_eq!(destination.block(&dfg.value_lists), join);
    let InstructionData::Brif { blocks, .. } = insts[again] else {
        unreachable!();
    };
    for (edge, (target, value)) in blocks.into_iter().zip([(exit, n), (latch, zero)]) {
        assert_eq!(edge.block(&dfg.value_lists), target);
        assert_eq!(
            edge.args(&dfg.value_lists).next().unwrap().as_value(),
            Some(value)
        );
    }
}

// The counted path has three body visits and two successful back edges.
#[derive(Clone, Copy)]
enum Path {
    Counted,
    Fallback,
    Wrapping,
    ResetCounter,
    LateEntry,
}

fn finite_updates(second: i64, total: i64, path: Path) -> [Opcode; 2] {
    let mut func = Function::new();
    func.signature.params.push(AbiParam::new(I32));
    let [entry, head, choose, alternate, join] = std::array::from_fn(|_| func.dfg.make_block());
    let [increment, test, done, error] = std::array::from_fn(|_| func.dfg.make_block());
    let late = matches!(path, Path::LateEntry).then(|| func.dfg.make_block());
    let input = func.dfg.append_block_param(entry, I32);
    let [i, a, b, sum] = std::array::from_fn(|_| func.dfg.append_block_param(head, I32));
    let score = func.dfg.append_block_param(join, I32);
    let old = func.dfg.append_block_param(join, I32);
    let base = func.dfg.append_block_param(join, I32);
    let mut c = FuncCursor::new(&mut func);
    c.insert_block(entry);
    let max = i64::from(i32::MAX);
    let wrapping = matches!(path, Path::Wrapping);
    let start = c.ins().iconst(I32, if wrapping { 1 } else { 8 });
    let stride = c.ins().iconst(I32, if wrapping { max } else { 2 });
    let limit = c.ins().iconst(I32, if wrapping { max } else { 13 });
    let first = c.ins().iconst(I32, max - 3);
    let second = c.ins().iconst(I32, second);
    let total = c.ins().iconst(I32, total);
    let seed = [start.into(), first.into(), second.into(), total.into()];
    if let Some(late) = late {
        c.ins().brif(input, head, &seed, late, &[]);
    } else {
        c.ins().jump(head, &seed);
    }
    c.insert_block(head);
    let one = c.ins().iconst(I32, 1);
    let (updated, overflow) = c.ins().sadd_overflow(a, one);
    let rotation = c.ins().brif(overflow, error, &[], choose, &[]);
    c.insert_block(choose);
    let low = c.ins().band_imm_u(input, 1);
    c.ins().brif(
        low,
        join,
        &[one.into(), sum.into(), i.into()],
        alternate,
        &[],
    );
    c.insert_block(alternate);
    let three = c.ins().iconst(I32, 3);
    let five = c.ins().iconst(I32, 5);
    let last = if matches!(path, Path::Fallback) {
        input
    } else {
        sum
    };
    let counter = if matches!(path, Path::ResetCounter) {
        start
    } else {
        i
    };
    let high = c.ins().band_imm_u(input, 2);
    c.ins().brif(
        high,
        join,
        &[three.into(), sum.into(), i.into()],
        join,
        &[five.into(), last.into(), counter.into()],
    );
    c.insert_block(join);
    let (new_sum, overflow) = c.ins().sadd_overflow(old, score);
    let reduction = c.ins().brif(overflow, error, &[], increment, &[]);
    c.insert_block(increment);
    let next = if wrapping {
        let next = c.ins().iadd(base, stride);
        c.ins().jump(test, &[]);
        next
    } else {
        let (next, overflow) = c.ins().sadd_overflow(base, stride);
        c.ins().brif(overflow, error, &[], test, &[]);
        next
    };
    c.insert_block(test);
    let more = c.ins().icmp(IntCC::SignedLessThan, next, limit);
    c.ins().brif(
        more,
        head,
        &[next.into(), b.into(), updated.into(), new_sum.into()],
        done,
        &[],
    );
    if let Some(late) = late {
        // A third predecessor appears after both the entry and the back edge.
        c.insert_block(late);
        let max = c.ins().iconst(I32, max);
        c.ins().jump(
            head,
            &[start.into(), first.into(), second.into(), max.into()],
        );
    }
    c.insert_block(done);
    c.ins().return_(&[]);
    c.insert_block(error);
    c.ins().return_(&[]);

    assert!(simplify(&mut func, &CancellationToken::default()).unwrap());
    verify_function(&func, &settings::Flags::new(settings::builder())).unwrap();
    [(rotation, choose), (reduction, increment)].map(|(branch, success)| {
        let data = func.dfg.insts[branch];
        let edges = data.branch_destination(&func.dfg.jump_tables, &func.dfg.exception_tables);
        assert_eq!(edges.last().unwrap().block(&func.dfg.value_lists), success);
        if edges.len() == 2 {
            assert_eq!(edges[0].block(&func.dfg.value_lists), error);
        }
        data.opcode()
    })
}

#[test]
fn finite_updates_preserve_unknown_edges_and_the_last_possible_overflow() {
    let max = i64::from(i32::MAX);
    assert_eq!(
        finite_updates(max - 3, max - 15, Path::Counted),
        [Jump, Jump]
    );
    // The second rotation input and the last term each matter.
    assert_eq!(
        finite_updates(max, max - 15, Path::Counted),
        [Opcode::Brif, Jump]
    );
    assert_eq!(
        finite_updates(max - 3, max - 14, Path::Counted),
        [Jump, Opcode::Brif]
    );
    assert_eq!(
        finite_updates(max - 3, max - 15, Path::Fallback),
        [Jump, Opcode::Brif]
    );
    // Input zero resets the counter to eight before every step. The
    // fourth addition of five fails, even though 10 stays below 13.
    assert_eq!(
        finite_updates(max - 3, max - 15, Path::ResetCounter)[1],
        Opcode::Brif
    );
    // The alternate initial sum is MAX. Even the first update can fail.
    assert_eq!(
        finite_updates(max - 3, max - 15, Path::LateEntry)[1],
        Opcode::Brif
    );
    // 1 + MAX wraps to MIN. A fourth update is reachable even though
    // the signed domain spans only two strides of size MAX.
    assert_eq!(
        finite_updates(max - 3, max - 15, Path::Wrapping),
        [Opcode::Brif; 2]
    );
}

#[test]
fn a_scalar_choice_preserves_shared_words_and_refuses_conditional_effects() {
    enum Arm {
        Plain,
        Predicate,
        Byte,
        Pair,
        Extra,
        Division,
        Snapshot,
        GuardedLoad,
        MutableLoad,
        Store,
        Shared,
    }
    for arm in [
        Arm::Plain,
        Arm::Predicate,
        Arm::Byte,
        Arm::Pair,
        Arm::Extra,
        Arm::Division,
        Arm::Snapshot,
        Arm::GuardedLoad,
        Arm::MutableLoad,
        Arm::Store,
        Arm::Shared,
    ] {
        let boolean = matches!(arm, Arm::Predicate | Arm::Byte);
        let ty = if boolean { I8 } else { I64 };
        let mut context = Context::new();
        let f = &mut context.func;
        f.signature.params.push(AbiParam::new(I64));
        f.signature.returns.push(AbiParam::new(I64));
        let [entry, test, yes, no, join] = std::array::from_fn(|_| f.dfg.make_block());
        let input = f.dfg.append_block_param(entry, I64);
        let tag = f.dfg.append_block_param(join, ty);
        let value = f.dfg.append_block_param(join, I64);
        let mut c = FuncCursor::new(f);
        c.insert_block(entry);
        if matches!(arm, Arm::Plain) {
            // Exhausting the repeated interval scan budget must still
            // allow this independent, linear CFG simplification.
            for n in 0..MAX_ENTITIES {
                c.ins().iconst(I64, n as i64);
            }
        }
        if matches!(arm, Arm::Shared) {
            c.ins().brif(input, test, &[], no, &[]);
        } else {
            c.ins().jump(test, &[]);
        }
        c.insert_block(test);
        let flag = if matches!(arm, Arm::Byte) {
            c.ins().ireduce(I8, input)
        } else {
            c.ins().icmp_imm_s(IntCC::NotEqual, input, 7)
        };
        let branch = c.ins().brif(flag, yes, &[], no, &[]);
        let [on_true, on_false] =
            [(yes, i64::from(boolean)), (no, i64::from(!boolean))].map(|(block, bits)| {
                c.insert_block(block);
                let mut ordinal = c.ins().iconst(ty, bits);
                if matches!(arm, Arm::Pair | Arm::Extra) {
                    ordinal = c.ins().iadd(input, ordinal);
                    if block == no && matches!(arm, Arm::Extra) {
                        for _ in 0..5 {
                            ordinal = c.ins().band(input, ordinal);
                        }
                    }
                }
                if block == no && matches!(arm, Arm::Division) {
                    ordinal = c.ins().udiv(ordinal, input);
                }
                if block == no {
                    let flags = MemFlagsData::trusted();
                    let load = match arm {
                        Arm::Snapshot => Some(flags.with_readonly().with_can_move()),
                        Arm::GuardedLoad => Some(flags.with_readonly()),
                        Arm::MutableLoad => Some(flags.with_can_move()),
                        _ => None,
                    };
                    if let Some(flags) = load {
                        ordinal = c.ins().load(I64, flags, input, 0);
                    }
                }
                if block == no && matches!(arm, Arm::Store) {
                    c.ins().store(MemFlagsData::new(), ordinal, input, 0);
                }
                c.ins().jump(join, &[ordinal.into(), input.into()]);
                ordinal
            });
        c.insert_block(join);
        let tag = if boolean {
            c.ins().uextend(I64, tag)
        } else {
            tag
        };
        let result = c.ins().iadd(tag, value);
        c.ins().return_(&[result]);

        simplify(f, &CancellationToken::default()).unwrap();
        if matches!(arm, Arm::Pair) {
            assert_eq!(f.dfg.insts[branch].opcode(), Opcode::Brif);
        }
        context.flowgraph();
        fold_proven_edges(&mut context);
        let f = &context.func;
        verify_function(f, &settings::Flags::new(settings::builder())).unwrap();
        if matches!(
            arm,
            Arm::Shared
                | Arm::Store
                | Arm::Division
                | Arm::Extra
                | Arm::GuardedLoad
                | Arm::MutableLoad
        ) {
            assert_eq!(f.dfg.insts[branch].opcode(), Opcode::Brif);
            continue;
        }
        let InstructionData::Jump { destination, .. } = f.dfg.insts[branch] else {
            panic!("expected a single transfer")
        };
        let mut args = destination.args(&f.dfg.value_lists);
        let selected = args.next().unwrap().as_value().unwrap();
        if matches!(arm, Arm::Predicate) {
            assert_eq!(selected, flag);
        } else {
            let inst = f.dfg.value_def(selected).unwrap_inst();
            assert_eq!(f.dfg.insts[inst].opcode(), Opcode::Select);
            assert_eq!(f.dfg.inst_args(inst), &[flag, on_true, on_false]);
        }
        assert_eq!(args.next().unwrap().as_value(), Some(input));
        assert_eq!(destination.block(&f.dfg.value_lists), join);
    }
}

#[test]
fn a_tested_bit_can_extend_only_a_disjoint_projection_of_its_own_word() {
    // For x = 8 the two offsets are 11 and 19. Testing several bits,
    // counting bit 8 twice, or selecting an offset from another input
    // cannot be replaced with the same mask.
    for (test_mask, common, other_input, high, folds) in [
        (8, 5, false, 19, true),
        (10, 5, false, 21, false),
        (8, 9, false, 19, false),
        (8, 5, true, 19, false),
        (8, 5, false, 18, false),
    ] {
        let mut context = Context::new();
        let f = &mut context.func;
        f.signature.params.extend([AbiParam::new(I32); 2]);
        f.signature.returns.push(AbiParam::new(I64));
        let [entry, yes, no, join] = std::array::from_fn(|_| f.dfg.make_block());
        let x = f.dfg.append_block_param(entry, I32);
        let y = f.dfg.append_block_param(entry, I32);
        let result = f.dfg.append_block_param(join, I64);
        let mut c = FuncCursor::new(f);
        c.insert_block(entry);
        let bits = c.ins().band_imm_u(x, test_mask);
        let set = c.ins().icmp_imm_u(IntCC::NotEqual, bits, 0);
        let branch = c.ins().brif(set, yes, &[], no, &[]);
        for (block, input, base) in [(yes, if other_input { y } else { x }, high), (no, x, 11)] {
            c.insert_block(block);
            let mask = c.ins().band_imm_u(input, common);
            let field = c.ins().uextend(I64, mask);
            let code = c.ins().iadd_imm_s(field, base);
            c.ins().jump(join, &[code.into()]);
        }
        c.insert_block(join);
        c.ins().return_(&[result]);
        context.flowgraph();
        fold_proven_edges(&mut context);
        let f = &context.func;
        verify_function(f, &settings::Flags::new(settings::builder())).unwrap();
        let InstructionData::Jump { destination, .. } = f.dfg.insts[branch] else {
            panic!("both arms contain only nontrapping scalar work")
        };
        let value = destination
            .args(&f.dfg.value_lists)
            .next()
            .unwrap()
            .as_value()
            .unwrap();
        let data = |v| f.dfg.insts[f.dfg.value_def(v).unwrap_inst()];
        if !folds {
            assert_eq!(data(value).opcode(), Opcode::Select);
            continue;
        }
        let InstructionData::Binary {
            opcode: Iadd,
            args: [wide, base],
        } = data(value)
        else {
            panic!("expected one masked offset")
        };
        let InstructionData::Unary {
            opcode: Opcode::Uextend,
            arg,
        } = data(wide)
        else {
            panic!("mask in the input width before widening")
        };
        let InstructionData::Binary {
            opcode: Band,
            args: [source, mask],
        } = data(arg)
        else {
            panic!("expected one combined mask")
        };
        assert_eq!(source, x);
        for (v, expected) in [(mask, 13), (base, 11)] {
            assert!(
                matches!(data(v), InstructionData::UnaryImm { opcode: Opcode::Iconst, imm } if imm.bits() == expected)
            );
        }
    }
}
