//! Matched checked three-call loops from jit-calls.kgr. Private calls
//! pass context first, typed scalars next and a disjoint reply address
//! last. Status and the return PC travel separately from the group.
//! These functions have no bytecode, so their PCs are local labels.

use cranelift_codegen::ir::{
    AbiParam, FuncRef, InstBuilder, MemFlagsData, StackSlotData, StackSlotKind, Type, Value,
    condcodes::IntCC,
    types::{I8, I32, I64},
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::{FuncId, Linkage, Module};
use std::array;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Workload {
    Pairs,
    Tuples,
}

impl Workload {
    pub(super) fn case(self) -> (&'static str, i32, i32) {
        match self {
            Self::Pairs => ("wide_pairs", 10_000, 49_995_000),
            Self::Tuples => ("wide_tuples", 10_000, 50_005_000),
        }
    }
}

const PAIR: [Type; 2] = [I64, I64];
const COORDINATES: [Type; 3] = [I32, I32, I8];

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
    let mut ctx = module.make_context();
    let sig = &mut ctx.func.signature;
    sig.params.push(AbiParam::new(I64));
    sig.params.extend(params.iter().copied().map(AbiParam::new));
    sig.params.push(AbiParam::new(I64));
    sig.returns.extend([AbiParam::new(I64); 2]);
    let id = module.declare_function(name, Linkage::Local, sig).unwrap();
    let mut fc = FunctionBuilderContext::new();
    let mut b = FunctionBuilder::new(&mut ctx.func, &mut fc);
    let entry = b.create_block();
    b.append_block_params_for_function_params(entry);
    b.switch_to_block(entry);
    let args = b.block_params(entry).to_vec();
    let end = 1 + params.len();
    let pc = emit(&mut b, &args[1..end], args[end]);
    let bits = b.ins().iconst(I64, 0);
    let control = b.ins().iconst(I64, pc);
    b.ins().return_(&[bits, control]);
    b.seal_all_blocks();
    b.finalize(module.target_config());
    ctx.verify(module.isa()).unwrap();
    module.define_function(id, &mut ctx).unwrap();
    id
}

pub(super) fn define(module: &mut impl Module, workload: Workload) -> FuncId {
    let (targets, width) = match workload {
        Workload::Pairs => (
            [
                leaf(module, "choose", &[I64], choose),
                leaf(module, "forward", &PAIR, identity),
                leaf(module, "identity", &PAIR, identity),
            ],
            PAIR.len(),
        ),
        Workload::Tuples => (
            [
                leaf(module, "coordinates", &[I32], coordinates),
                leaf(module, "identity", &COORDINATES, identity),
                leaf(module, "translate", &COORDINATES, translate),
            ],
            COORDINATES.len(),
        ),
    };
    let mut ctx = module.make_context();
    let sig = &mut ctx.func.signature;
    sig.params.push(AbiParam::new(I32));
    sig.returns.push(AbiParam::new(I32));
    let id = module
        .declare_function(workload.case().0, Linkage::Local, sig)
        .unwrap();
    let calls = targets.map(|id| module.declare_func_in_func(id, &mut ctx.func));
    let mut fc = FunctionBuilderContext::new();
    let mut b = FunctionBuilder::new(&mut ctx.func, &mut fc);
    let entry = b.create_block();
    b.append_block_params_for_function_params(entry);
    b.switch_to_block(entry);
    let n = b.block_params(entry)[0];
    let head = b.create_block();
    let exit = b.create_block();
    let i = b.append_block_param(head, I32);
    let sum = b.append_block_param(head, I32);
    let result = b.append_block_param(exit, I32);
    let zero = b.ins().iconst(I32, 0);
    let context = b.ins().iconst(I64, 0);
    let stack = b.create_sized_stack_slot(StackSlotData::new(
        StackSlotKind::ExplicitSlot,
        (width * 8) as u32,
        3,
    ));
    let reply = b.ins().stack_addr(I64, stack, 0);
    let empty = b.ins().icmp_imm_s(IntCC::SignedLessThanOrEqual, n, 0);
    b.ins().brif(
        empty,
        exit,
        &[zero.into()],
        head,
        &[zero.into(), zero.into()],
    );
    b.switch_to_block(head);
    let term = match workload {
        Workload::Pairs => {
            let item = b.ins().sextend(I64, i);
            let mut words = invoke(&mut b, calls[0], &[context, item, reply], PAIR);
            for &callee in &calls[1..] {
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
    };
    let (total, overflow) = b.ins().sadd_overflow(sum, term);
    let step = b.create_block();
    let fault = b.ins().iconst(I32, -24);
    b.ins().brif(overflow, exit, &[fault.into()], step, &[]);
    b.switch_to_block(step);
    // i < n <= i32::MAX proves the increment.
    let next = b.ins().iadd_imm_s(i, 1);
    let more = b.ins().icmp(IntCC::SignedLessThan, next, n);
    b.ins().brif(
        more,
        head,
        &[next.into(), total.into()],
        exit,
        &[total.into()],
    );
    b.switch_to_block(exit);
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
    let reply = *args.last().expect("private reply address");
    let call = b.ins().call(callee, args);
    let control = b.inst_results(call)[1];
    let error = b.ins().icmp_imm_s(IntCC::SignedLessThan, control, 0);
    let failed = b.create_block();
    let ok = b.create_block();
    b.ins().brif(error, failed, &[], ok, &[]);
    b.switch_to_block(failed);
    let status = b.ins().ushr_imm_u(control, 32);
    let status = b.ins().ireduce(I32, status);
    b.ins().return_(&[status]);
    b.switch_to_block(ok);
    array::from_fn(|index| {
        let word = b
            .ins()
            .load(I64, MemFlagsData::trusted(), reply, (index * 8) as i32);
        match result[index] {
            I64 => word,
            ty => b.ins().ireduce(ty, word),
        }
    })
}
