//! Checked group loops, including ControlFlow propagation through `?`. Calls
//! pass context first, typed scalars next and a disjoint reply address
//! last. Status and the return PC travel separately from the group.
//! These functions have no bytecode, so their PCs are local labels.

use super::define_control;
use cranelift_codegen::ir::{
    AbiParam, FuncRef, InstBuilder, MemFlagsData, StackSlotData, StackSlotKind, Type, Value,
    condcodes::IntCC,
    types::{I8, I32, I64},
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::{FuncId, Linkage, Module};
use kagari_exec::jit::JitTrap;
use std::{array, iter::once};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Workload {
    Pairs,
    PairIdentity,
    Filter,
    Tuples,
    NestedOption,
    Flow,
    Mixed,
}

impl Workload {
    pub(super) fn case(self) -> (&'static str, i32, i32) {
        match self {
            Self::Mixed => ("mixed", 10_000, 49_995_000),
            Self::Filter => ("filtered", 10_000, 49_995_000),
            Self::PairIdentity => ("pair_identity", 10_000, 49_995_000),
            Self::Pairs => ("wide_pairs", 10_000, 49_995_000),
            Self::Tuples => ("wide_tuples", 10_000, 50_005_000),
            Self::NestedOption => ("nested_option", 10_000, 49_995_000),
            Self::Flow => ("flow", 10_000, 49_995_000),
        }
    }
}

const PAIR: [Type; 2] = [I64, I64];
const COORDINATES: [Type; 3] = [I32, I32, I8];
const NESTED: [Type; 3] = [I64; 3];

fn choose(b: &mut FunctionBuilder, args: &[Value], out: Value) -> i64 {
    let zero = b.ins().iconst(I64, 0);
    let absent = b.ins().icmp_imm_s(IntCC::SignedLessThan, args[0], 0);
    let ordinal = b.ins().uextend(I64, absent);
    let value = b.ins().select(absent, zero, args[0]);
    store(b, &[ordinal, value], out);
    9
}

fn coordinates(b: &mut FunctionBuilder, args: &[Value], out: Value) -> i64 {
    // This separately compiled callee accepts any i32, unlike the loop
    // increment. A failed add returns a negative status without a reply.
    let i = args[0];
    let one = b.ins().iconst(I32, 1);
    let (next, overflow) = b.ins().sadd_overflow(i, one);
    let failed = b.create_block();
    let ok = b.create_block();
    b.set_cold_block(failed);
    b.ins().brif(overflow, failed, &[], ok, &[]);
    b.switch_to_block(failed);
    let origin = b.ins().iconst(I64, 0);
    let control = b.ins().iconst(I64, i64::MIN);
    b.ins().return_(&[origin, control]);
    b.switch_to_block(ok);
    let flag = b.ins().icmp_imm_s(IntCC::SignedGreaterThanOrEqual, i, 0);
    store(b, &[i, next, flag], out);
    3
}

fn translate(b: &mut FunctionBuilder, args: &[Value], out: Value) -> i64 {
    let first = b.ins().select(args[2], args[1], args[0]);
    let second = b.ins().select(args[2], args[0], args[1]);
    store(b, &[first, second], out);
    4
}

fn identity(b: &mut FunctionBuilder, args: &[Value], out: Value) -> i64 {
    store(b, args, out);
    0
}

fn keep(b: &mut FunctionBuilder, args: &[Value], out: Value) -> i64 {
    let enabled = b.ins().load(I64, MemFlagsData::trusted(), args[0], 8);
    let none = b.ins().iconst(I64, 1);
    let zero = b.ins().iconst(I64, 0);
    let tag = b.ins().select(enabled, args[1], none);
    let value = b.ins().select(enabled, args[2], zero);
    store(b, &[tag, value], out);
    7
}

fn branch(b: &mut FunctionBuilder, args: &[Value], out: Value) -> i64 {
    // Break(Break(bits)) and Continue(bits) share the trailing word.
    // The middle word is either the residual Break tag or padding.
    let zero = b.ins().iconst(I64, 0);
    store(b, &[args[0], zero, args[1]], out);
    1
}

fn from_residual(b: &mut FunctionBuilder, args: &[Value], out: Value) -> i64 {
    // ControlFlow<u64, !> has no inhabited Continue arm.
    let failed = b.create_block();
    let ok = b.create_block();
    b.set_cold_block(failed);
    b.ins().brif(args[0], failed, &[], ok, &[]);
    b.switch_to_block(failed);
    let origin = b.ins().iconst(I64, 0);
    let status = JitTrap::Trap.status(9).unwrap();
    let control = b.ins().iconst(I64, i64::from(status) << 32);
    b.ins().return_(&[origin, control]);
    b.switch_to_block(ok);
    store(b, args, out);
    8
}

fn relay(b: &mut FunctionBuilder, args: &[Value], [branch, residual]: [FuncRef; 2]) {
    let [context, tag, bits, out] = *args else {
        unreachable!()
    };
    let reply = reply_area(b, NESTED.len());
    let [outer, inner, value] = invoke(b, branch, &[context, tag, bits, reply], NESTED);
    let continued = b.create_block();
    let early = b.create_block();
    b.ins().brif(outer, continued, &[], early, &[]);
    b.switch_to_block(early);
    let words = invoke(b, residual, &[context, inner, value, reply], PAIR);
    store(b, &words, out);
    let zero = b.ins().iconst(I64, 0);
    let pc = b.ins().iconst(I64, 3);
    b.ins().return_(&[zero, pc]);
    b.switch_to_block(continued);
    let tag = b.ins().iconst(I64, 1);
    store(b, &[tag, value], out);
    let zero = b.ins().iconst(I64, 0);
    let pc = b.ins().iconst(I64, 5);
    b.ins().return_(&[zero, pc]);
}

// Each private leaf returns the root in the ordinary result register.
// The loop owns one non-moving object for the duration of this sample.
fn snapshot(b: &mut FunctionBuilder, args: &[Value], out: Value) -> (i64, Value) {
    store(b, &args[1..], out);
    (2, args[0])
}

fn outcome(b: &mut FunctionBuilder, args: &[Value], out: Value) -> (i64, Value) {
    let odd = b.ins().band_imm_u(args[1], 1);
    let tag = b.ins().uextend(I64, odd);
    let none = b.ins().iconst(I64, 0);
    let zero = b.ins().iconst(I32, 0);
    let root = b.ins().select(odd, args[0], none);
    let bits = b.ins().select(odd, zero, args[1]);
    store(b, &[tag, bits], out);
    (4, root)
}

fn store(b: &mut FunctionBuilder, fields: &[Value], out: Value) {
    for (index, &field) in fields.iter().enumerate() {
        let word = match b.func.dfg.value_type(field) {
            I32 => b.ins().sextend(I64, field),
            I8 => b.ins().uextend(I64, field),
            I64 => field,
            _ => unreachable!(),
        };
        b.ins()
            .store(MemFlagsData::trusted(), word, out, (index * 8) as i32);
    }
}

fn leaf(
    module: &mut impl Module,
    name: &str,
    params: &[Type],
    emit: fn(&mut FunctionBuilder, &[Value], Value) -> i64,
) -> FuncId {
    define_leaf(module, name, params, |b, args, out| {
        let pc = emit(b, args, out);
        (pc, b.ins().iconst(I64, 0))
    })
}

fn define_leaf(
    module: &mut impl Module,
    name: &str,
    params: &[Type],
    emit: impl FnOnce(&mut FunctionBuilder, &[Value], Value) -> (i64, Value),
) -> FuncId {
    define_private(module, name, params, [], |b, args, []| {
        let end = 1 + params.len();
        let (pc, bits) = emit(b, &args[1..end], args[end]);
        let control = b.ins().iconst(I64, pc);
        b.ins().return_(&[bits, control]);
    })
}

fn define_private<const N: usize>(
    module: &mut impl Module,
    name: &str,
    params: &[Type],
    targets: [FuncId; N],
    emit: impl FnOnce(&mut FunctionBuilder, &[Value], [FuncRef; N]),
) -> FuncId {
    let inputs = once(I64).chain(params.iter().copied()).chain([I64]);
    define_control(module, name, inputs, [I64; 2], targets, emit)
}

fn reply_area(b: &mut FunctionBuilder, width: usize) -> Value {
    let stack = b.create_sized_stack_slot(StackSlotData::new(
        StackSlotKind::ExplicitSlot,
        (width * 8) as u32,
        3,
    ));
    b.ins().stack_addr(I64, stack, 0)
}

pub(super) fn define(module: &mut impl Module, workload: Workload) -> FuncId {
    let (targets, width) = match workload {
        Workload::Flow => {
            let calls = [
                leaf(module, "branch", &PAIR, branch),
                leaf(module, "from_residual", &PAIR, from_residual),
            ];
            let relay = define_private(module, "relay", &PAIR, calls, relay);
            let id = leaf(module, "id", &PAIR, identity);
            (vec![relay, id], PAIR.len())
        }
        Workload::Mixed => (
            vec![
                define_leaf(module, "snapshot", &[I64, I32], snapshot),
                define_leaf(module, "outcome", &[I64, I32], outcome),
                define_leaf(module, "identity", &[I64, I64, I32], snapshot),
            ],
            2,
        ),
        Workload::Filter => (
            vec![leaf(module, "keep", &[I64, I64, I64], keep)],
            PAIR.len(),
        ),
        Workload::PairIdentity => (vec![leaf(module, "identity", &PAIR, identity)], PAIR.len()),
        Workload::Pairs => (
            vec![
                leaf(module, "choose", &[I64], choose),
                leaf(module, "forward", &PAIR, identity),
                leaf(module, "identity", &PAIR, identity),
            ],
            PAIR.len(),
        ),
        Workload::Tuples => (
            vec![
                leaf(module, "coordinates", &[I32], coordinates),
                leaf(module, "identity", &COORDINATES, identity),
                leaf(module, "translate", &COORDINATES, translate),
            ],
            COORDINATES.len(),
        ),
        Workload::NestedOption => (
            vec![leaf(module, "identity", &NESTED, identity)],
            NESTED.len(),
        ),
    };
    let mut ctx = module.make_context();
    let sig = &mut ctx.func.signature;
    sig.params.push(AbiParam::new(I32));
    sig.returns.push(AbiParam::new(I32));
    let id = module
        .declare_function(workload.case().0, Linkage::Local, sig)
        .unwrap();
    let calls = targets
        .into_iter()
        .map(|id| module.declare_func_in_func(id, &mut ctx.func))
        .collect::<Vec<_>>();
    let mut fc = FunctionBuilderContext::new();
    let mut b = FunctionBuilder::new(&mut ctx.func, &mut fc);
    let entry = b.create_block();
    b.append_block_params_for_function_params(entry);
    b.switch_to_block(entry);
    let n = b.block_params(entry)[0];
    // The Option and ControlFlow wrappers cast a signed i32 bound to u64
    // and narrow only after computing the complete unsigned sum.
    let (n, ty, empty_test, less) = match workload {
        Workload::NestedOption | Workload::Flow => (
            b.ins().sextend(I64, n),
            I64,
            IntCC::Equal,
            IntCC::UnsignedLessThan,
        ),
        Workload::Mixed
        | Workload::Filter
        | Workload::Pairs
        | Workload::PairIdentity
        | Workload::Tuples => (n, I32, IntCC::SignedLessThanOrEqual, IntCC::SignedLessThan),
    };
    let head = b.create_block();
    let exit = b.create_block();
    let i = b.append_block_param(head, ty);
    let sum = b.append_block_param(head, ty);
    let result = b.append_block_param(exit, ty);
    let zero = b.ins().iconst(ty, 0);
    let context = b.ins().iconst(I64, 0);
    let reply = reply_area(&mut b, width);
    let owner = matches!(workload, Workload::Mixed | Workload::Filter).then(|| {
        let storage =
            b.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 16, 3));
        let address = b.ins().stack_addr(I64, storage, 0);
        if workload == Workload::Filter {
            let enabled = b.ins().iconst(I64, 1);
            b.ins().store(MemFlagsData::trusted(), enabled, address, 8);
        }
        address
    });
    let empty = b.ins().icmp_imm_s(empty_test, n, 0);
    b.ins().brif(
        empty,
        exit,
        &[zero.into()],
        head,
        &[zero.into(), zero.into()],
    );
    b.switch_to_block(head);
    let term = match workload {
        Workload::Flow => {
            // Even iterations continue, odd iterations break. Both arms
            // of the final match read the same payload at offset one.
            let odd = b.ins().band_imm_u(i, 1);
            let tag = b.ins().bxor_imm_u(odd, 1);
            let [tag, value] = invoke(&mut b, calls[0], &[context, tag, i, reply], PAIR);
            let [_, value] = invoke(&mut b, calls[1], &[context, tag, value, reply], PAIR);
            value
        }
        Workload::Mixed => {
            let owner = owner.unwrap();
            let (root, [value]) =
                invoke_group(&mut b, calls[0], &[context, owner, i, reply], [I32]);
            let (root, [tag, value]) =
                invoke_group(&mut b, calls[1], &[context, root, value, reply], [I64, I32]);
            let (root, [tag, value]) = invoke_group(
                &mut b,
                calls[2],
                &[context, root, tag, value, reply],
                [I64, I32],
            );
            let word = b.ins().sextend(I64, i);
            b.ins().store(MemFlagsData::trusted(), word, owner, 8);
            let err = b.create_block();
            let join = b.create_block();
            let points = b.append_block_param(join, I32);
            b.ins().brif(tag, err, &[], join, &[value.into()]);
            b.switch_to_block(err);
            let field = b.ins().load(I64, MemFlagsData::trusted(), root, 8);
            let value = b.ins().ireduce(I32, field);
            b.ins().jump(join, &[value.into()]);
            b.switch_to_block(join);
            points
        }
        Workload::Pairs | Workload::PairIdentity | Workload::Filter => {
            let item = b.ins().sextend(I64, i);
            let mut targets = calls.iter();
            let mut words = if workload == Workload::Pairs {
                let choose = *targets.next().unwrap();
                invoke(&mut b, choose, &[context, item, reply], PAIR)
            } else if workload == Workload::Filter {
                let keep = *targets.next().unwrap();
                let tag = b.ins().iconst(I64, 0);
                invoke(
                    &mut b,
                    keep,
                    &[context, owner.unwrap(), tag, item, reply],
                    PAIR,
                )
            } else {
                // Projecting both private arrays leaves just Some(i) and
                // its non-inlined identity call before the checked sum.
                [b.ins().iconst(I64, 0), item]
            };
            for &callee in targets {
                words = invoke(&mut b, callee, &[context, words[0], words[1], reply], PAIR);
            }
            let absent = b.ins().icmp_imm_s(IntCC::NotEqual, words[0], 0);
            let value = b.ins().ireduce(I32, words[1]);
            let minus_one = b.ins().iconst(I32, -1);
            b.ins().select(absent, minus_one, value)
        }
        Workload::Tuples => {
            let [x, y, flag] = invoke(&mut b, calls[0], &[context, i, reply], COORDINATES);
            let [x, y, flag] = invoke(&mut b, calls[1], &[context, x, y, flag, reply], COORDINATES);
            let [first, _] = invoke(&mut b, calls[2], &[context, x, y, flag, reply], [I32, I32]);
            first
        }
        Workload::NestedOption => {
            let [outer, inner, payload] =
                invoke(&mut b, calls[0], &[context, zero, zero, i, reply], NESTED);
            // Only Some(Some(_)) has two zero tags.
            let absent = b.ins().bor(outer, inner);
            b.ins().select(absent, zero, payload)
        }
    };
    let (total, overflow) = match workload {
        Workload::NestedOption | Workload::Flow => b.ins().uadd_overflow(sum, term),
        Workload::Mixed
        | Workload::Filter
        | Workload::Pairs
        | Workload::PairIdentity
        | Workload::Tuples => b.ins().sadd_overflow(sum, term),
    };
    let step = b.create_block();
    let fault = b.ins().iconst(ty, -24);
    b.ins().brif(overflow, exit, &[fault.into()], step, &[]);
    b.switch_to_block(step);
    // i < n in the loop domain proves the increment.
    let next = b.ins().iadd_imm_s(i, 1);
    let more = b.ins().icmp(less, next, n);
    b.ins().brif(
        more,
        head,
        &[next.into(), total.into()],
        exit,
        &[total.into()],
    );
    b.switch_to_block(exit);
    let result = match workload {
        Workload::NestedOption | Workload::Flow => b.ins().ireduce(I32, result),
        Workload::Mixed
        | Workload::Filter
        | Workload::Pairs
        | Workload::PairIdentity
        | Workload::Tuples => result,
    };
    b.ins().return_(&[result]);
    b.seal_all_blocks();
    b.finalize(module.target_config());
    ctx.verify(module.isa()).unwrap();
    module.define_function(id, &mut ctx).unwrap();
    id
}

fn invoke<const N: usize>(
    b: &mut FunctionBuilder,
    callee: FuncRef,
    args: &[Value],
    result: [Type; N],
) -> [Value; N] {
    invoke_group(b, callee, args, result).1
}

fn invoke_group<const N: usize>(
    b: &mut FunctionBuilder,
    callee: FuncRef,
    args: &[Value],
    result: [Type; N],
) -> (Value, [Value; N]) {
    let reply = *args.last().expect("private reply address");
    let call = b.ins().call(callee, args);
    let control = b.inst_results(call)[1];
    let error = b.ins().icmp_imm_s(IntCC::SignedLessThan, control, 0);
    let failed = b.create_block();
    let ok = b.create_block();
    b.ins().brif(error, failed, &[], ok, &[]);
    b.switch_to_block(failed);
    if b.func.signature.returns.len() == 2 {
        // A private caller forwards both fault words without reading the
        // uncommitted reply. Only the outer benchmark returns a plain i32.
        let origin = b.inst_results(call)[0];
        b.ins().return_(&[origin, control]);
    } else {
        let status = b.ins().ushr_imm_u(control, 32);
        let status = b.ins().ireduce(I32, status);
        b.ins().return_(&[status]);
    }
    b.switch_to_block(ok);
    (
        b.inst_results(call)[0],
        array::from_fn(|index| {
            let word = b
                .ins()
                .load(I64, MemFlagsData::trusted(), reply, (index * 8) as i32);
            match result[index] {
                I64 => word,
                ty => b.ins().ireduce(ty, word),
            }
        }),
    )
}
