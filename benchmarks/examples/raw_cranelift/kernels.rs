//! Handwritten CLIF for the matched loops under either integer policy.
//! The private-call controls propagate failures. Other timed integer
//! kernels use bounded inputs and a hardware trap on checked overflow.
mod fields;

use super::{BUCKETS, Cell, Edges, FIELD_HELPERS, Method, PALETTE, READERS, Window, Wrapper};
use cranelift_codegen::ir::{
    AbiParam, BlockArg, FuncRef, Inst, InstBuilder, MemFlagsData, Signature, TrapCode, Value,
    condcodes::IntCC,
    immediates::Ieee64,
    types::{I8, I32, I64},
};
use cranelift_frontend::{FunctionBuilder, Switch};
use kagari_exec::jit::JitTrap;
use std::{iter::once, mem::offset_of};

fn add<const CHECKED: bool>(b: &mut FunctionBuilder, x: Value, y: Value) -> Value {
    if !CHECKED {
        return b.ins().iadd(x, y);
    }
    let (value, overflow) = b.ins().sadd_overflow(x, y);
    b.ins().trapnz(overflow, TrapCode::INTEGER_OVERFLOW);
    value
}

fn mul<const CHECKED: bool>(b: &mut FunctionBuilder, x: Value, k: i64) -> Value {
    let y = b.ins().iconst(I32, k);
    if !CHECKED {
        return b.ins().imul(x, y);
    }
    let (value, overflow) = b.ins().smul_overflow(x, y);
    b.ins().trapnz(overflow, TrapCode::INTEGER_OVERFLOW);
    value
}

fn rem(b: &mut FunctionBuilder, x: Value, k: i64) -> Value {
    let y = b.ins().iconst(I32, k);
    b.ins().srem(x, y)
}

fn nonnegative_rem(b: &mut FunctionBuilder, x: Value, k: i64) -> Value {
    let divisor = b.ins().iconst(I32, k);
    b.ins().urem(x, divisor)
}

fn bounded_mul_add(b: &mut FunctionBuilder, x: Value, factor: i64, bias: i64) -> Value {
    let scaled = b.ins().imul_imm_s(x, factor);
    b.ins().iadd_imm_s(scaled, bias)
}

fn step<const CHECKED: bool>(b: &mut FunctionBuilder, x: Value, small: bool) -> Value {
    let (factor, bias, divisor) = if small { (3, 7, 251) } else { (17, 13, 65521) };
    let scaled = mul::<CHECKED>(b, x, factor);
    let bias = b.ins().iconst(I32, bias);
    let sum = add::<CHECKED>(b, scaled, bias);
    rem(b, sum, divisor)
}

fn call(b: &mut FunctionBuilder, target: FuncRef, n: Value) -> Value {
    let inst = b.ins().call(target, &[n]);
    b.inst_results(inst)[0]
}

fn indirect(b: &mut FunctionBuilder, target: Value, arg: Value) -> Value {
    let mut sig = Signature::new(b.func.signature.call_conv);
    sig.params.push(AbiParam::new(b.func.dfg.value_type(arg)));
    sig.returns.push(AbiParam::new(I32));
    let sig = b.import_signature(sig);
    let inst = b.ins().call_indirect(sig, target, &[arg]);
    b.inst_results(inst)[0]
}

fn field(b: &mut FunctionBuilder, object: Value, offset: i32) -> Value {
    let bits = b.ins().load(I64, MemFlagsData::trusted(), object, offset);
    b.ins().ireduce(I32, bits)
}

// Each loop passes the induction variable followed by its live values.
// The same 0 <= i < n <= i32::MAX proof permits an unchecked increment.
pub(super) fn counted<const LATCH: bool, const N: usize>(
    b: &mut FunctionBuilder,
    n: Value,
    initial: [Value; N],
    step: impl FnOnce(&mut FunctionBuilder, Value, [Value; N]) -> [Value; N],
) -> [Value; N] {
    let head = b.create_block();
    let body = (!LATCH).then(|| b.create_block());
    let exit = b.create_block();
    let i = b.append_block_param(head, I32);
    let mut params = |block| {
        initial.map(|v| {
            let ty = b.func.dfg.value_type(v);
            b.append_block_param(block, ty)
        })
    };
    let state = params(head);
    let out = if LATCH { params(exit) } else { state };
    let advance = |b: &mut FunctionBuilder, index: Value, values: [Value; N]| {
        let done = values.map(BlockArg::from);
        let next = once(BlockArg::from(index)).chain(done).collect::<Vec<_>>();
        if LATCH {
            let more = b.ins().icmp(IntCC::SignedLessThan, index, n);
            b.ins().brif(more, head, &next, exit, &done);
        } else {
            b.ins().jump(head, &next);
        }
    };
    let zero = b.ins().iconst(I32, 0);
    advance(b, zero, initial);
    b.switch_to_block(head);
    if let Some(body) = body {
        let more = b.ins().icmp(IntCC::SignedLessThan, i, n);
        b.ins().brif(more, body, &[], exit, &[]);
        b.switch_to_block(body);
    }
    let updated = step(b, i, state);
    let next = b.ins().iadd_imm_s(i, 1);
    advance(b, next, updated);
    b.switch_to_block(exit);
    out
}

// Compare three distinct machine callees at one dynamic site to a version
// where all methods have been proven to read the same immutable field.
fn rotate<const CHECKED: bool, const LATCH: bool>(
    b: &mut FunctionBuilder,
    n: Value,
    methods: Value,
    specialize: bool,
) -> Value {
    let ptr = b.func.dfg.value_type(methods);
    let receiver = offset_of!(Method, receiver) as i32;
    let mem = MemFlagsData::trusted();
    let initial = [0, 1, 2].map(|i| {
        let slot = b.ins().iadd_imm_s(methods, i * size_of::<Method>() as i64);
        if specialize {
            let object = b.ins().load(ptr, mem, slot, receiver);
            field(b, object, 8)
        } else {
            slot
        }
    });
    let zero = b.ins().iconst(I32, 0);
    let [x, y, z] = initial;
    let [total, ..] = counted::<LATCH, _>(
        b,
        n,
        [zero, x, y, z],
        |b, _, [sum, first, second, third]| {
            let term = if specialize {
                first
            } else {
                let target = b.ins().load(ptr, mem, first, 0);
                let object = b.ins().load(ptr, mem, first, receiver);
                indirect(b, target, object)
            };
            [add::<CHECKED>(b, sum, term), second, third, first]
        },
    );
    total
}

fn float_loop<const LATCH: bool>(b: &mut FunctionBuilder, n: Value) -> Value {
    let init = b.ins().f64const(Ieee64::with_float(2.0));
    let nine = b.ins().f64const(Ieee64::with_float(9.0));
    // State alternates between finite, exactly representable 2 and 7.
    // Multiplication by -1 is exact, so the subtraction rounds identically.
    let [state] = counted::<LATCH, _>(b, n, [init], |b, _, [value]| [b.ins().fsub(nine, value)]);
    b.ins().fcvt_to_sint_sat(I32, state)
}

fn fields<const CHECKED: bool, const LATCH: bool>(
    b: &mut FunctionBuilder,
    n: Value,
    object: Option<Value>,
) -> Value {
    let one = b.ins().iconst(I32, 1);
    // Each field increases by one every other iteration. For n <= i32::MAX
    // neither field can overflow. The final checksum follows the build policy.
    let [left, right] = if let Some(ptr) = object {
        counted::<LATCH, _>(b, n, [], |b, _, []| {
            let left = field(b, ptr, 8);
            let right = field(b, ptr, 16);
            let value = b.ins().iadd(left, one);
            let mem = MemFlagsData::trusted();
            let l = b.ins().sextend(I64, right);
            let r = b.ins().sextend(I64, value);
            b.ins().store(mem, l, ptr, 8);
            b.ins().store(mem, r, ptr, 16);
            []
        });
        [field(b, ptr, 8), field(b, ptr, 16)]
    } else {
        // The receiver cannot escape. Promote both fields to loop parameters.
        let two = b.ins().iconst(I32, 2);
        counted::<LATCH, _>(b, n, [one, two], |b, _, [left, right]| {
            [right, b.ins().iadd(left, one)]
        })
    };
    let twice = mul::<CHECKED>(b, right, 2);
    add::<CHECKED>(b, left, twice)
}

pub(super) fn recursion_depth(name: &str) -> Option<u8> {
    Some(match name {
        "fibonacci" => 1,
        "fib_inline" => 2,
        "fib_depth_3" => 3,
        "fib_depth_4" => 4,
        "fib_depth_5" => 5,
        "fib_depth_6" => 6,
        _ => return None,
    })
}

fn fib<const CHECKED: bool>(
    b: &mut FunctionBuilder,
    target: FuncRef,
    n: Value,
    levels: u8,
) -> Value {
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
    let left = fib::<CHECKED>(b, target, a, levels - 1);
    let a = b.ins().iadd_imm_s(n, -2);
    let right = fib::<CHECKED>(b, target, a, levels - 1);
    let sum = add::<CHECKED>(b, left, right);
    b.ins().jump(done, &[sum.into()]);
    b.switch_to_block(done);
    out
}

fn branch(b: &mut FunctionBuilder, state: Value, name: &str) -> Value {
    let modulo = if name == "branches" {
        rem
    } else {
        nonnegative_rem
    };
    let yes = b.create_block();
    let no = b.create_block();
    let done = b.create_block();
    let out = b.append_block_param(done, I32);
    let zero = if name == "branches_divisible" {
        // 3 * 0xaaaa_aaab = 1 modulo 2^32. Exactly the multiples
        // of 3 map into the quotient interval 0..=u32::MAX / 3.
        let scaled = b.ins().imul_imm_u(state, 0xaaaa_aaab_i64);
        b.ins()
            .icmp_imm_u(IntCC::UnsignedLessThanOrEqual, scaled, 0x5555_5555)
    } else {
        let m = modulo(b, state, 3);
        b.ins().icmp_imm_s(IntCC::Equal, m, 0)
    };
    b.ins().brif(zero, yes, &[], no, &[]);
    for (block, divisor) in [(yes, 97), (no, 31)] {
        b.switch_to_block(block);
        let term = modulo(b, state, divisor);
        b.ins().jump(done, &[term.into()]);
    }
    b.switch_to_block(done);
    out
}

// All indices are proved in range of the live, aligned i32 buffer.
fn address(b: &mut FunctionBuilder, base: Value, index: Value) -> Value {
    let ty = b.func.dfg.value_type(base);
    let index = b.ins().uextend(ty, index);
    let offset = b.ins().ishl_imm_u(index, 2);
    b.ins().iadd(base, offset)
}

fn packed<const CHECKED: bool>(b: &mut FunctionBuilder, ptr: Value, i: Value, one: Value) {
    // The caller supplies 256 aligned i32s. The mask bounds every access.
    let index = b.ins().band_imm_u(i, 255);
    let addr = address(b, ptr, index);
    let mem = MemFlagsData::trusted();
    let old = b.ins().load(I32, mem, addr, 0);
    let value = add::<CHECKED>(b, old, one);
    b.ins().store(mem, value, addr, 0);
}

fn packed_loop<const CHECKED: bool, const LATCH: bool>(
    b: &mut FunctionBuilder,
    n: Value,
    data: Value,
) -> Value {
    let one = b.ins().iconst(I32, 1);
    counted::<LATCH, _>(b, n, [], |b, i, []| {
        packed::<CHECKED>(b, data, i, one);
        []
    });
    checksum::<CHECKED>(b, data)
}

fn checksum<const CHECKED: bool>(b: &mut FunctionBuilder, ptr: Value) -> Value {
    let mem = MemFlagsData::trusted();
    let first = b.ins().load(I32, mem, ptr, 0);
    let mid = b.ins().load(I32, mem, ptr, 127 * 4);
    let mid = mul::<CHECKED>(b, mid, 2);
    let sum = add::<CHECKED>(b, first, mid);
    let last = b.ins().load(I32, mem, ptr, 255 * 4);
    let last = mul::<CHECKED>(b, last, 4);
    add::<CHECKED>(b, sum, last)
}

// The caller bounds n by the capacity of the freshly cleared packed tail.
// After pass one size == n. Neither growth nor a logical bounds miss is possible.
fn vector<const CHECKED: bool, const LATCH: bool>(
    b: &mut FunctionBuilder,
    n: Value,
    data: Value,
) -> Value {
    let mem = MemFlagsData::trusted();
    let zero = b.ins().iconst(I32, 0);
    let one = b.ins().iconst(I32, 1);
    counted::<LATCH, _>(b, n, [], |b, i, []| {
        let slot = address(b, data, i);
        let value = nonnegative_rem(b, i, 97);
        b.ins().store(mem, value, slot, 0);
        []
    });
    counted::<LATCH, _>(b, n, [], |b, i, []| {
        let slot = address(b, data, i);
        let value = b.ins().load(I32, mem, slot, 0);
        let value = mul::<CHECKED>(b, value, 3);
        let value = add::<CHECKED>(b, value, one);
        b.ins().store(mem, value, slot, 0);
        []
    });
    let [sum] = counted::<LATCH, _>(b, n, [zero], |b, i, [sum]| {
        let slot = address(b, data, i);
        let value = b.ins().load(I32, mem, slot, 0);
        [add::<CHECKED>(b, sum, value)]
    });
    sum
}

// Zero marks an empty bucket. Every subscript is masked on entry and
// after advancement. A slot always exists at or below half occupancy.
fn probe(b: &mut FunctionBuilder, keys: Value, key: Value) -> (Value, Value, Value) {
    let scan = b.create_block();
    let advance = b.create_block();
    let done = b.create_block();
    let index = b.append_block_param(scan, I32);
    let mask = (BUCKETS - 1) as i64;
    let first = b.ins().band_imm_u(key, mask);
    b.ins().jump(scan, &[first.into()]);
    b.switch_to_block(scan);
    let slot = address(b, keys, index);
    let occupant = b.ins().load(I32, MemFlagsData::trusted(), slot, 0);
    let empty = b.ins().icmp_imm_s(IntCC::Equal, occupant, 0);
    let hit = b.ins().icmp(IntCC::Equal, occupant, key);
    let stop = b.ins().bor(empty, hit);
    b.ins().brif(stop, done, &[], advance, &[]);
    b.switch_to_block(advance);
    let next = b.ins().iadd_imm_s(index, 1);
    let next = b.ins().band_imm_u(next, mask);
    b.ins().jump(scan, &[next.into()]);
    b.switch_to_block(done);
    (index, slot, hit)
}

fn map<const CHECKED: bool, const LATCH: bool>(b: &mut FunctionBuilder, args: &[Value]) -> Value {
    let [n, stride, keys, values]: [Value; 4] = args.try_into().unwrap();
    let mem = MemFlagsData::trusted();
    let zero = b.ins().iconst(I32, 0);
    let one = b.ins().iconst(I32, 1);
    let missing = b.ins().iconst(I32, -1);
    // n <= 1024 and 1 <= stride <= 2048 prove positive unique i32 keys
    // and i * 2 <= 2047 throughout insertion, so growth is unreachable.
    let key = |b: &mut FunctionBuilder, i| {
        let product = b.ins().imul(i, stride);
        b.ins().iadd(product, one)
    };
    let insert = |b: &mut FunctionBuilder, key, value| {
        let (index, slot, _) = probe(b, keys, key);
        b.ins().store(mem, key, slot, 0);
        let slot = address(b, values, index);
        b.ins().store(mem, value, slot, 0);
    };
    let get = |b: &mut FunctionBuilder, key| {
        let (index, _, hit) = probe(b, keys, key);
        // Vacant buckets also have initialized storage.
        let slot = address(b, values, index);
        let value = b.ins().load(I32, mem, slot, 0);
        b.ins().select(hit, value, missing)
    };
    counted::<LATCH, _>(b, n, [], |b, i, []| {
        let k = key(b, i);
        let value = nonnegative_rem(b, i, 97);
        insert(b, k, value);
        []
    });
    counted::<LATCH, _>(b, n, [], |b, i, []| {
        let k = key(b, i);
        let value = get(b, k);
        let updated = add::<CHECKED>(b, value, one);
        // The expanded script explicitly searches again for replacement.
        insert(b, k, updated);
        []
    });
    let [sum] = counted::<LATCH, _>(b, n, [zero], |b, i, [sum]| {
        let k = key(b, i);
        let value = get(b, k);
        [add::<CHECKED>(b, sum, value)]
    });
    sum
}

fn delta<const CHECKED: bool>(b: &mut FunctionBuilder, sample: Value, previous: Value) -> Value {
    if !CHECKED {
        // Only signed-byte inputs reach this private kernel. The difference
        // is in -255..=255, so abs cannot overflow even at the reset.
        let difference = b.ins().isub(sample, previous);
        return b.ins().iabs(difference);
    }
    let hi = b.ins().smax(sample, previous);
    let lo = b.ins().smin(sample, previous);
    let (value, overflow) = b.ins().ssub_overflow(hi, lo);
    b.ins().trapnz(overflow, TrapCode::INTEGER_OVERFLOW);
    value
}

const SAMPLE: i32 = offset_of!(Cell, tail) as i32;

fn store_sample(b: &mut FunctionBuilder, state: Value, sample: Value) {
    let word = b.ins().sextend(I64, sample);
    b.ins().store(MemFlagsData::trusted(), word, state, SAMPLE);
}

fn delta_step<const CHECKED: bool>(b: &mut FunctionBuilder, sample: Value, state: Value) -> Value {
    let previous = field(b, state, SAMPLE);
    store_sample(b, state, sample);
    delta::<CHECKED>(b, sample, previous)
}

fn rebase(b: &mut FunctionBuilder, i: Value) -> Value {
    let phase = b.ins().band_imm_u(i, 7);
    b.ins().icmp_imm_u(IntCC::Equal, phase, 2)
}

fn sample(b: &mut FunctionBuilder, i: Value) -> Value {
    let byte = b.ins().band_imm_u(i, 255);
    b.ins().iadd_imm_s(byte, -128)
}

const HISTORY: i32 = offset_of!(Window, tail) as i32;

// Private calls only receive indices in 0..8. The read can alias the
// preceding write, including on the first traversal of the ring.
fn window_step<const CHECKED: bool>(b: &mut FunctionBuilder, args: [Value; 4]) -> Value {
    let [history, write, read, current] = args;
    let mem = MemFlagsData::trusted();
    let dst = address(b, history, write);
    b.ins().store(mem, current, dst, HISTORY);
    let src = address(b, history, read);
    let baseline = b.ins().load(I32, mem, src, HISTORY);
    delta::<CHECKED>(b, current, baseline)
}

fn window<const CHECKED: bool, const LATCH: bool>(
    b: &mut FunctionBuilder,
    args: &[Value],
    target: Option<FuncRef>,
) -> Value {
    let n = args[0];
    let zero = b.ins().iconst(I32, 0);
    let [sum, last] = if let Some(&history) = args.get(1) {
        let four = b.ins().iconst(I32, 4);
        let [sum] = counted::<LATCH, _>(b, n, [zero], |b, i, [sum]| {
            let current = sample(b, i);
            let slot = b.ins().band_imm_u(i, 7);
            let lag = b.ins().bxor(slot, four);
            let reset = b.ins().icmp_imm_u(IntCC::Equal, slot, 2);
            let read = b.ins().select(reset, slot, lag);
            let inputs = [history, slot, read, current];
            let distance = match target {
                Some(f) => {
                    let call = b.ins().call(f, &inputs);
                    b.inst_results(call)[0]
                }
                None => window_step::<CHECKED>(b, inputs),
            };
            [add::<CHECKED>(b, sum, distance)]
        });
        let last = b.ins().iadd_imm_s(n, -1);
        let slot = b.ins().band_imm_u(last, 7);
        let src = address(b, history, slot);
        [
            sum,
            b.ins().load(I32, MemFlagsData::trusted(), src, HISTORY),
        ]
    } else {
        // The only demanded prior sample is four positions back. On a
        // rebase the read sees the current value. All four start at zero.
        let [sum, _, _, _, last] =
            counted::<LATCH, _>(b, n, [zero; 5], |b, i, [sum, old, x, y, z]| {
                let current = sample(b, i);
                let reset = rebase(b, i);
                let baseline = b.ins().select(reset, current, old);
                let distance = delta::<CHECKED>(b, current, baseline);
                [add::<CHECKED>(b, sum, distance), x, y, z, current]
            });
        [sum, last]
    };
    add::<CHECKED>(b, sum, last)
}

fn deltas<const CHECKED: bool, const LATCH: bool>(
    b: &mut FunctionBuilder,
    args: &[Value],
    target: Option<FuncRef>,
    paired: bool,
) -> Value {
    let n = args[0];
    let zero = b.ins().iconst(I32, 0);
    let [sum, last] = if let Some(&ptr) = args.get(1) {
        let [sum] = counted::<LATCH, _>(b, n, [zero], |b, i, [sum]| {
            let current = sample(b, i);
            let input = if paired {
                let reset = rebase(b, i);
                let source = b.ins().select(reset, ptr, args[2]);
                store_sample(b, source, current);
                source
            } else {
                current
            };
            let distance = match target {
                Some(f) => {
                    let call = b.ins().call(f, &[input, ptr]);
                    b.inst_results(call)[0]
                }
                // Inline forwarding keeps the just-stored sample but must
                // load the baseline after the potentially aliasing store.
                None => delta_step::<CHECKED>(b, current, ptr),
            };
            [add::<CHECKED>(b, sum, distance)]
        });
        [sum, field(b, ptr, SAMPLE)]
    } else {
        counted::<LATCH, _>(b, n, [zero, zero], |b, i, [sum, previous]| {
            let current = sample(b, i);
            let previous = if paired {
                let reset = rebase(b, i);
                b.ins().select(reset, current, previous)
            } else {
                previous
            };
            let distance = delta::<CHECKED>(b, current, previous);
            [add::<CHECKED>(b, sum, distance), current]
        })
    };
    add::<CHECKED>(b, sum, last)
}

// The sole private caller masks code to 0..=255. The immutable bytes
// outlive the JIT module. Keep the source-shaped switch as a separate
// control to distinguish the cost of selection from that of the call.
fn decode_pixel(b: &mut FunctionBuilder, code: Value, switch: bool) -> Value {
    if !switch {
        let offset = b.ins().uextend(I64, code);
        let address = b
            .ins()
            .iadd_imm_s(offset, PALETTE.as_ptr().expose_provenance() as i64);
        let byte = b
            .ins()
            .load(I8, MemFlagsData::trusted().with_readonly(true), address, 0);
        return b.ins().uextend(I32, byte);
    }
    let mut dispatch = Switch::new();
    let arms = (b'A'..=b'P')
        .map(|c| (b.create_block(), c))
        .collect::<Vec<_>>();
    for (i, &c) in PALETTE.iter().enumerate() {
        dispatch.set_entry(i as u128, arms[usize::from(c - b'A')].0);
    }
    let done = b.create_block();
    let pixel = b.append_block_param(done, I32);
    dispatch.emit(b, code, arms[0].0);
    for (block, c) in arms {
        b.switch_to_block(block);
        let score = b.ins().iconst(I32, i64::from(c));
        b.ins().jump(done, &[score.into()]);
    }
    b.switch_to_block(done);
    pixel
}

// Isolate the dispatch itself from the direct-call protocol.
fn switch_table<const CHECKED: bool>(b: &mut FunctionBuilder, sum: Value, i: Value) -> Value {
    let index = b.ins().band_imm_u(i, 7);
    let mut dispatch = Switch::new();
    let done = b.create_block();
    let value = b.append_block_param(done, I32);
    let arms = [7, 19, 3, 29, 11, 23, 5, 17].map(|k| (b.create_block(), k));
    for (i, (block, _)) in arms.iter().enumerate() {
        dispatch.set_entry(i as u128, *block);
    }
    // The masked index cannot reach the default destination.
    dispatch.emit(b, index, arms[0].0);
    for (block, k) in arms {
        b.switch_to_block(block);
        let score = b.ins().iconst(I32, k);
        b.ins().jump(done, &[score.into()]);
    }
    b.switch_to_block(done);
    add::<CHECKED>(b, sum, value)
}

// The selector is in 0..8. Pack the eight literal arms into one word.
// Both versions execute the same checked sum with the previous result.
fn switch_step<const CHECKED: bool>(b: &mut FunctionBuilder, sum: Value, i: Value) -> Value {
    let arms = i64::from_le_bytes([7, 19, 3, 29, 11, 23, 5, 17]);
    let table = b.ins().iconst(I64, arms);
    let index = b.ins().band_imm_u(i, 7);
    let shift = b.ins().ishl_imm_u(index, 3);
    let bits = b.ins().ushr(table, shift);
    let low = b.ins().ireduce(I32, bits);
    let score = b.ins().band_imm_u(low, 255);
    add::<CHECKED>(b, sum, score)
}

fn references<const CHECKED: bool, const LATCH: bool>(
    b: &mut FunctionBuilder,
    n: Value,
    base: Value,
    init: Value,
) -> Value {
    let mem = MemFlagsData::trusted();
    let ptr = b.func.dfg.value_type(base);
    let first = offset_of!(Edges, tail) as i32;
    let last = first + 7 * ptr.bytes() as i32;
    let [carry] = counted::<LATCH, _>(b, n, [init], |b, i, [carry]| {
        let index = b.ins().band_imm_u(i, 7);
        let index = if ptr == I64 {
            b.ins().uextend(ptr, index)
        } else {
            index
        };
        let offset = b
            .ins()
            .ishl_imm_u(index, ptr.bytes().trailing_zeros() as i64);
        let slot = b.ins().iadd(base, offset);
        let old = b.ins().load(ptr, mem, slot, first);
        b.ins().store(mem, carry, slot, first);
        [old]
    });
    let a = b.ins().load(ptr, mem, base, first);
    let z = b.ins().load(ptr, mem, base, last);
    let x = field(b, a, 8);
    let y = field(b, z, 8);
    let y = mul::<CHECKED>(b, y, 2);
    let total = add::<CHECKED>(b, x, y);
    let z = field(b, carry, 8);
    let z = mul::<CHECKED>(b, z, 4);
    add::<CHECKED>(b, total, z)
}

// Match storage_windows.py --sites last --widths 193. The cold sites
// are expanded on both routes. Only the hot call changes shape.
fn sites<const CHECKED: bool, const LATCH: bool>(
    b: &mut FunctionBuilder,
    marker: Value,
    delta: Value,
    target: Option<FuncRef>,
) -> Value {
    let mut value = b.ins().iconst(I32, 0);
    for i in 1..=192 {
        let take = b.create_block();
        let join = b.create_block();
        let result = b.append_block_param(join, I32);
        let matches = b.ins().icmp_imm_s(IntCC::Equal, marker, -i);
        b.ins().brif(matches, take, &[], join, &[value.into()]);
        b.switch_to_block(take);
        let next = add::<CHECKED>(b, value, delta);
        b.ins().jump(join, &[next.into()]);
        b.switch_to_block(join);
        value = result;
    }
    let n = b.ins().iconst(I32, 15_000);
    let [sum] = counted::<LATCH, _>(b, n, [value], |b, _, [sum]| {
        [if let Some(helper) = target {
            let call = b.ins().call(helper, &[sum, delta]);
            b.inst_results(call)[0]
        } else {
            add::<CHECKED>(b, sum, delta)
        }]
    });
    sum
}

// Keep failure recoverable on the surviving edge. A successful checked sum
// is nonnegative, so the outer entry can distinguish both overflow origins.
fn return_on_overflow(b: &mut FunctionBuilder, overflow: Value, origin: i64) {
    on_failure(b, overflow, |b| {
        let error = b.ins().iconst(I32, origin);
        b.ins().return_(&[error]);
    });
}

pub(super) fn on_failure(
    b: &mut FunctionBuilder,
    failed: Value,
    emit: impl FnOnce(&mut FunctionBuilder),
) {
    let failure = b.create_block();
    let ok = b.create_block();
    b.set_cold_block(failure);
    b.ins().brif(failed, failure, &[], ok, &[]);
    b.switch_to_block(failure);
    emit(b);
    b.switch_to_block(ok);
}

pub(super) fn overflow(pc: usize) -> i32 {
    JitTrap::Overflow.status(pc).unwrap()
}

pub(super) fn private_overflow(b: &mut FunctionBuilder, failed: Value, pc: usize) {
    on_failure(b, failed, |b| {
        let origin = b.ins().iconst(I64, 0);
        let control = b.ins().iconst(I64, i64::from(overflow(pc)) << 32);
        b.ins().return_(&[origin, control]);
    });
}

pub(super) fn private_return(b: &mut FunctionBuilder, value: Value, pc: i64) {
    let bits = b.ins().sextend(I64, value);
    let control = b.ins().iconst(I64, pc);
    b.ins().return_(&[bits, control]);
}

// A private caller forwards both trap words. The outer benchmark
// exposes the status directly, without the Runtime fault machinery.
pub(super) fn private_i32(b: &mut FunctionBuilder, target: FuncRef, args: &[Value]) -> Value {
    let call = b.ins().call(target, args);
    private_result_i32(b, call)
}

pub(super) fn private_result_i32(b: &mut FunctionBuilder, call: Inst) -> Value {
    let [bits, control] = *b.inst_results(call) else {
        unreachable!()
    };
    let failed = b.ins().icmp_imm_s(IntCC::SignedLessThan, control, 0);
    on_failure(b, failed, |b| {
        if b.func.signature.returns.len() == 2 {
            b.ins().return_(&[bits, control]);
        } else {
            let high = b.ins().ushr_imm_u(control, 32);
            let status = b.ins().ireduce(I32, high);
            b.ins().return_(&[status]);
        }
    });
    b.ins().ireduce(I32, bits)
}

// Two independent traversals of 1..=n followed by 0..n. The first sum
// may overflow even though the second traversal subtracts the same terms.
// Keep each checked exit and its origin. With 0 <= i < n, i+1 fits i32.
fn ranges<const CHECKED: bool, const LATCH: bool>(b: &mut FunctionBuilder, n: Value) -> Value {
    let mut total = b.ins().iconst(I32, 0);
    for pass in 0..3 {
        total = counted::<LATCH, _>(b, n, [total], |b, i, [sum]| {
            let term = if pass < 2 {
                b.ins().iadd_imm_s(i, 1)
            } else {
                i
            };
            if !CHECKED {
                return [if pass == 1 {
                    b.ins().isub(sum, term)
                } else {
                    b.ins().iadd(sum, term)
                }];
            }
            let (value, overflow) = if pass == 1 {
                b.ins().ssub_overflow(sum, term)
            } else {
                b.ins().sadd_overflow(sum, term)
            };
            return_on_overflow(b, overflow, -1 - pass);
            [value]
        })[0];
    }
    total
}

pub(super) fn increment<const CHECKED: bool, const LATCH: bool>(
    b: &mut FunctionBuilder,
    n: Value,
    sum_fault: i64,
    step: impl FnOnce(&mut FunctionBuilder, Value) -> Value,
) -> Value {
    let zero = b.ins().iconst(I32, 0);
    counted::<LATCH, _>(b, n, [zero], |b, i, [sum]| {
        let term = step(b, i);
        if !CHECKED {
            return [b.ins().iadd(sum, term)];
        }
        let (total, overflow) = b.ins().sadd_overflow(sum, term);
        return_on_overflow(b, overflow, sum_fault);
        [total]
    })[0]
}

pub(super) fn emit<const CHECKED: bool, const LATCH: bool>(
    b: &mut FunctionBuilder,
    name: &str,
    args: &[Value],
    target: Option<FuncRef>,
) {
    if name == "fields_direct" || FIELD_HELPERS.contains(&name) {
        fields::emit::<CHECKED, LATCH>(b, name, args, target);
    } else if name == "increment_step" && CHECKED {
        let one = b.ins().iconst(I32, 1);
        let (value, overflow) = b.ins().sadd_overflow(args[0], one);
        let status = b.ins().uextend(I32, overflow);
        b.ins().return_(&[value, status]);
    } else {
        let out = kernel_value::<CHECKED, LATCH>(b, name, args, target);
        b.ins().return_(&[out]);
    }
}

fn kernel_value<const CHECKED: bool, const LATCH: bool>(
    b: &mut FunctionBuilder,
    name: &str,
    args: &[Value],
    target: Option<FuncRef>,
) -> Value {
    let n = args[0];
    match name {
        "integer_ranges" => return ranges::<CHECKED, LATCH>(b, n),
        "increment_step" => return b.ins().iadd_imm_s(n, 1),
        "increment_direct" => {
            return increment::<CHECKED, LATCH>(b, n, -2, |b, i| {
                let call = b.ins().call(target.unwrap(), &[i]);
                if CHECKED {
                    let status = b.inst_results(call)[1];
                    return_on_overflow(b, status, -1);
                }
                b.inst_results(call)[0]
            });
        }
        "sites_op" => return add::<CHECKED>(b, n, args[1]),
        "sites_inline" | "sites_direct" => return sites::<CHECKED, LATCH>(b, n, args[1], target),
        "reload_helper" => {
            let two = b.ins().iconst(I32, 2);
            return add::<CHECKED>(b, n, two);
        }
        "reload_inline" | "reload_direct" | "reload_indirect" => {
            // The caller has selected the current helper before entering the old body.
            let zero = b.ins().iconst(I32, 0);
            let [total] = counted::<LATCH, _>(b, n, [zero], |b, i, [sum]| {
                let term = match name {
                    "reload_direct" => call(b, target.unwrap(), i),
                    "reload_indirect" => indirect(b, args[1], i),
                    _ => {
                        let two = b.ins().iconst(I32, 2);
                        add::<CHECKED>(b, i, two)
                    }
                };
                [add::<CHECKED>(b, sum, term)]
            });
            let ten = b.ins().iconst(I32, 10);
            return add::<CHECKED>(b, total, ten);
        }
        _ if READERS.contains(&name) => return field(b, n, 8),
        "interface_poly" | "interface_poly_scalarized" => {
            return rotate::<CHECKED, LATCH>(b, n, args[1], name == "interface_poly_scalarized");
        }
        "float_f64_loop" => return float_loop::<LATCH>(b, n),
        "array_i32_rw" => return packed_loop::<CHECKED, LATCH>(b, n, args[1]),
        // Starting from 256 zeros, even i32::MAX trips add at most
        // 8,388,608 per slot. The weighted checksum fits in 58,720,256.
        "array_i32_rw_proven" => return packed_loop::<false, LATCH>(b, n, args[1]),
        "array_ref_rw" => return references::<CHECKED, LATCH>(b, n, args[1], args[2]),
        "struct_field_rw" => {
            // The wrapper never escapes and its state reference is immutable.
            let ptr = b.func.dfg.value_type(args[1]);
            let pair = b.ins().load(
                ptr,
                MemFlagsData::trusted(),
                args[1],
                offset_of!(Wrapper, tail) as i32,
            );
            return fields::<CHECKED, LATCH>(b, n, Some(pair));
        }
        "delta_step" => return delta_step::<CHECKED>(b, args[0], args[1]),
        "delta_pair_step" => {
            let current = field(b, args[0], SAMPLE);
            return delta_step::<CHECKED>(b, current, args[1]);
        }
        "delta_call" | "delta_flat" | "delta_scalarized" => {
            return deltas::<CHECKED, LATCH>(b, args, target, false);
        }
        "delta_pair" | "delta_pair_flat" | "delta_pair_scalarized" => {
            return deltas::<CHECKED, LATCH>(b, args, target, true);
        }
        "delta_window_step" => return window_step::<CHECKED>(b, args.try_into().unwrap()),
        "delta_window" | "delta_window_flat" | "delta_window_scalarized" => {
            return window::<CHECKED, LATCH>(b, args, target);
        }
        "palette_step" | "palette_step_switch" => {
            return decode_pixel(b, n, name.ends_with("_switch"));
        }
        "palette_call" | "palette_call_switch" | "palette_flat" | "palette_flat_switch" => {
            let zero = b.ins().iconst(I32, 0);
            return counted::<LATCH, _>(b, n, [zero], |b, i, [sum]| {
                let code = b.ins().band_imm_u(i, 255);
                let pixel = match target {
                    Some(f) => call(b, f, code),
                    None => decode_pixel(b, code, name.ends_with("_switch")),
                };
                let value = b.ins().bxor(i, pixel);
                [add::<CHECKED>(b, sum, value)]
            })[0];
        }
        "switch_step" => return switch_step::<CHECKED>(b, args[0], args[1]),
        "switch_step_table" => return switch_table::<CHECKED>(b, args[0], args[1]),
        "switch_dispatch" | "switch_call" | "switch_dispatch_table" | "switch_call_table" => {
            let zero = b.ins().iconst(I32, 0);
            return counted::<LATCH, _>(b, n, [zero], |b, i, [sum]| {
                [match target {
                    Some(f) => {
                        let call = b.ins().call(f, &[sum, i]);
                        b.inst_results(call)[0]
                    }
                    None if name == "switch_dispatch_table" => switch_table::<CHECKED>(b, sum, i),
                    None => switch_step::<CHECKED>(b, sum, i),
                }]
            })[0];
        }
        "nested_loop" => {
            let zero = b.ins().iconst(I32, 0);
            let width = b.ins().iconst(I32, 16);
            return counted::<LATCH, _>(b, n, [zero], |b, i, [sum]| {
                let row = b.ins().band_imm_u(i, 31);
                counted::<LATCH, _>(b, width, [sum], |b, j, [total]| {
                    // Both terms are nonnegative and their sum is at most 46.
                    let term = b.ins().iadd(row, j);
                    [add::<CHECKED>(b, total, term)]
                })
            })[0];
        }
        "vec_expanded_reserved" => return vector::<CHECKED, LATCH>(b, n, args[1]),
        "map_expanded" => return map::<CHECKED, LATCH>(b, args),
        "struct_field_flat_rw" | "struct_field_scalarized" => {
            return fields::<CHECKED, LATCH>(b, n, args.get(1).copied());
        }
        "step" | "mix" => return step::<CHECKED>(b, n, name == "step"),
        _ => {}
    }
    if let Some(depth) = recursion_depth(name) {
        return fib::<CHECKED>(b, target.unwrap(), n, depth);
    }
    let zero = b.ins().iconst(I32, 0);
    let init = b
        .ins()
        .iconst(I32, if name.starts_with("branches") { 7 } else { 1 });
    let [_, total] = counted::<LATCH, _>(b, n, [init, zero], |b, i, [mut state, sum]| {
        let term = match name {
            "arithmetic" => rem(b, i, 97),
            "arithmetic_unsigned" => nonnegative_rem(b, i, 97),
            "branches" => {
                state = step::<CHECKED>(b, state, false);
                branch(b, state, name)
            }
            "branches_specialized" | "branches_divisible" => {
                // The seed and modulus bound the input to 0..=65520.
                let next = bounded_mul_add(b, state, 17, 13);
                state = nonnegative_rem(b, next, 65521);
                branch(b, state, name)
            }
            "forms_direct" | "forms_helper" => {
                state = match target {
                    Some(f) => call(b, f, state),
                    None => step::<CHECKED>(b, state, true),
                };
                state
            }
            "forms_specialized" => {
                // Initial 1 and remainder preserve 0..=250. The largest
                // intermediate is 757, so no overflow test is needed here.
                let value = bounded_mul_add(b, state, 3, 7);
                state = nonnegative_rem(b, value, 251);
                state
            }
            "forms_indirect" => {
                state = indirect(b, args[1], state);
                state
            }
            "calls" | "calls_inline" => {
                let x = rem(b, i, 97);
                match target {
                    Some(f) => call(b, f, x),
                    None => step::<CHECKED>(b, x, false),
                }
            }
            "calls_specialized" => {
                // The largest mix result is 1645. A second modulus by
                // 65521 and both checks inside mix have no effect here.
                let x = nonnegative_rem(b, i, 97);
                bounded_mul_add(b, x, 17, 13)
            }
            _ => unreachable!(),
        };
        [state, add::<CHECKED>(b, sum, term)]
    });
    total
}
