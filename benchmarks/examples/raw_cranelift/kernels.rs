//! Handwritten CLIF for the checked loops in MatchedRunner.java.
//! Only bounded, nonnegative benchmark inputs are executed. An unexpected
//! arithmetic overflow stops the process. There is no Runtime trap adapter.
use cranelift_codegen::ir::{
    FuncRef, InstBuilder, MemFlagsData, TrapCode, Value, condcodes::IntCC, types::I32,
};
use cranelift_frontend::FunctionBuilder;

fn add(b: &mut FunctionBuilder, x: Value, y: Value) -> Value {
    let (value, overflow) = b.ins().sadd_overflow(x, y);
    b.ins().trapnz(overflow, TrapCode::INTEGER_OVERFLOW);
    value
}

fn mul(b: &mut FunctionBuilder, x: Value, k: i64) -> Value {
    let y = b.ins().iconst(I32, k);
    let (value, overflow) = b.ins().smul_overflow(x, y);
    b.ins().trapnz(overflow, TrapCode::INTEGER_OVERFLOW);
    value
}

fn rem(b: &mut FunctionBuilder, x: Value, k: i64) -> Value {
    let y = b.ins().iconst(I32, k);
    b.ins().srem(x, y)
}

fn step(b: &mut FunctionBuilder, x: Value, small: bool) -> Value {
    let (factor, bias, divisor) = if small { (3, 7, 251) } else { (17, 13, 65521) };
    let scaled = mul(b, x, factor);
    let bias = b.ins().iconst(I32, bias);
    let sum = add(b, scaled, bias);
    rem(b, sum, divisor)
}

fn call(b: &mut FunctionBuilder, target: FuncRef, n: Value) -> Value {
    let inst = b.ins().call(target, &[n]);
    b.inst_results(inst)[0]
}

fn fib(b: &mut FunctionBuilder, target: FuncRef, n: Value, levels: u8) -> Value {
    if levels == 0 {
        return call(b, target, n);
    }
    let recurse = b.create_block();
    let done = b.create_block();
    let out = b.append_block_param(done, I32);
    let base = b.ins().icmp_imm_s(IntCC::SignedLessThan, n, 2);
    b.ins().brif(base, done, &[n.into()], recurse, &[]);
    b.switch_to_block(recurse);
    // n >= 2 proves both decrements safe.
    let a = b.ins().iadd_imm_s(n, -1);
    let left = fib(b, target, a, levels - 1);
    let a = b.ins().iadd_imm_s(n, -2);
    let right = fib(b, target, a, levels - 1);
    let sum = add(b, left, right);
    b.ins().jump(done, &[sum.into()]);
    b.switch_to_block(done);
    out
}

fn branch(b: &mut FunctionBuilder, state: Value) -> Value {
    let yes = b.create_block();
    let no = b.create_block();
    let done = b.create_block();
    let out = b.append_block_param(done, I32);
    let m = rem(b, state, 3);
    let zero = b.ins().icmp_imm_s(IntCC::Equal, m, 0);
    b.ins().brif(zero, yes, &[], no, &[]);
    for (block, divisor) in [(yes, 97), (no, 31)] {
        b.switch_to_block(block);
        let term = rem(b, state, divisor);
        b.ins().jump(done, &[term.into()]);
    }
    b.switch_to_block(done);
    out
}

fn packed(b: &mut FunctionBuilder, ptr: Value, i: Value, one: Value) {
    // The caller supplies 256 aligned i32s. The mask bounds every access.
    let index = b.ins().band_imm_u(i, 255);
    let address_type = b.func.dfg.value_type(ptr);
    let index = b.ins().uextend(address_type, index);
    let offset = b.ins().ishl_imm_u(index, 2);
    let addr = b.ins().iadd(ptr, offset);
    let mem = MemFlagsData::trusted();
    let old = b.ins().load(I32, mem, addr, 0);
    let value = add(b, old, one);
    b.ins().store(mem, value, addr, 0);
}

fn checksum(b: &mut FunctionBuilder, ptr: Value) -> Value {
    let mem = MemFlagsData::trusted();
    let first = b.ins().load(I32, mem, ptr, 0);
    let mid = b.ins().load(I32, mem, ptr, 127 * 4);
    let mid = mul(b, mid, 2);
    let sum = add(b, first, mid);
    let last = b.ins().load(I32, mem, ptr, 255 * 4);
    let last = mul(b, last, 4);
    add(b, sum, last)
}

pub(super) fn emit(
    b: &mut FunctionBuilder,
    name: &str,
    args: &[Value],
    target: Option<FuncRef>,
) -> Value {
    let n = args[0];
    match name {
        "step" | "mix" => return step(b, n, name == "step"),
        "fibonacci" => return fib(b, target.unwrap(), n, 1),
        "fib_inline" => return fib(b, target.unwrap(), n, 2),
        _ => {}
    }
    let head = b.create_block();
    let body = b.create_block();
    let exit = b.create_block();
    let i = b.append_block_param(head, I32);
    let mut state = b.append_block_param(head, I32);
    let sum = b.append_block_param(head, I32);
    let zero = b.ins().iconst(I32, 0);
    let one = b.ins().iconst(I32, 1);
    let init = b.ins().iconst(I32, if name == "branches" { 7 } else { 1 });
    b.ins().jump(head, &[zero.into(), init.into(), zero.into()]);
    b.switch_to_block(head);
    let more = b.ins().icmp(IntCC::SignedLessThan, i, n);
    b.ins().brif(more, body, &[], exit, &[]);
    b.switch_to_block(body);
    let total = if let Some(&ptr) = args.get(1) {
        packed(b, ptr, i, one);
        sum
    } else {
        let term = match name {
            "arithmetic" => rem(b, i, 97),
            "branches" => {
                state = step(b, state, false);
                branch(b, state)
            }
            "forms_direct" | "forms_helper" => {
                state = match target {
                    Some(f) => call(b, f, state),
                    None => step(b, state, true),
                };
                state
            }
            "calls" | "calls_inline" => {
                let x = rem(b, i, 97);
                match target {
                    Some(f) => call(b, f, x),
                    None => step(b, x, false),
                }
            }
            _ => unreachable!(),
        };
        add(b, sum, term)
    };
    // 0 <= i < n <= i32::MAX.
    let next = b.ins().iadd(i, one);
    b.ins()
        .jump(head, &[next.into(), state.into(), total.into()]);
    b.switch_to_block(exit);
    match args.get(1) {
        Some(&ptr) => checksum(b, ptr),
        None => sum,
    }
}
