//! Matched checked choose → forward → identity calls. Each private edge
//! takes context first and a disjoint caller-owned reply last. Status
//! and the return PC travel separately from the two result words.

use cranelift_codegen::ir::{
    AbiParam, FuncRef, InstBuilder, MemFlagsData, StackSlotData, StackSlotKind, Value,
    condcodes::IntCC,
    types::{I32, I64},
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::{FuncId, Linkage, Module};

pub(super) const CASE: (&str, i32, i32) = ("wide_pairs", 10000, 49_995_000);

pub(super) fn define(module: &mut impl Module) -> FuncId {
    let mut targets = Vec::new();
    for (name, count) in [("choose", 3), ("forward", 4), ("identity", 4)] {
        let mut ctx = module.make_context();
        let sig = &mut ctx.func.signature;
        sig.params.extend(vec![AbiParam::new(I64); count]);
        sig.returns.extend([AbiParam::new(I64); 2]);
        let id = module.declare_function(name, Linkage::Local, sig).unwrap();
        let mut fc = FunctionBuilderContext::new();
        let mut b = FunctionBuilder::new(&mut ctx.func, &mut fc);
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        let args = b.block_params(entry).to_vec();
        let zero = b.ins().iconst(I64, 0);
        let (tag, payload, pc) = if name == "choose" {
            let absent = b.ins().icmp_imm_s(IntCC::SignedLessThan, args[1], 0);
            let ordinal = b.ins().uextend(I64, absent);
            let value = b.ins().select(absent, zero, args[1]);
            (ordinal, value, b.ins().iconst(I64, 9))
        } else {
            (args[1], args[2], zero)
        };
        let out = args[count - 1];
        b.ins().store(MemFlagsData::trusted(), payload, out, 8);
        b.ins().store(MemFlagsData::trusted(), tag, out, 0);
        b.ins().return_(&[zero, pc]);
        b.seal_all_blocks();
        b.finalize(module.target_config());
        ctx.verify(module.isa()).unwrap();
        module.define_function(id, &mut ctx).unwrap();
        targets.push(id);
    }
    let mut ctx = module.make_context();
    let sig = &mut ctx.func.signature;
    sig.params.push(AbiParam::new(I32));
    sig.returns.push(AbiParam::new(I32));
    let id = module
        .declare_function(CASE.0, Linkage::Local, sig)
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
    let head = b.create_block();
    let exit = b.create_block();
    let i = b.append_block_param(head, I32);
    let sum = b.append_block_param(head, I32);
    let result = b.append_block_param(exit, I32);
    let zero = b.ins().iconst(I32, 0);
    let context = b.ins().iconst(I64, 0);
    let stack = b.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 16, 3));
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
    let item = b.ins().sextend(I64, i);
    let mut words = invoke(&mut b, calls[0], &[context, item, reply], reply);
    for &callee in &calls[1..] {
        words = invoke(&mut b, callee, &[context, words[0], words[1], reply], reply);
    }
    let absent = b.ins().icmp_imm_s(IntCC::NotEqual, words[0], 0);
    let value = b.ins().ireduce(I32, words[1]);
    let minus_one = b.ins().iconst(I32, -1);
    let term = b.ins().select(absent, minus_one, value);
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

fn invoke(b: &mut FunctionBuilder, callee: FuncRef, args: &[Value], reply: Value) -> [Value; 2] {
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
    [0, 8].map(|offset| b.ins().load(I64, MemFlagsData::trusted(), reply, offset))
}
