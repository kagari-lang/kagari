//! The generated many(n) programs have 253 or 254 cold i32 captures
//! followed by a two-word Option<i64>. Time their checked initialization
//! and the surviving call on every iteration. The host supplies storage
//! for the closure tail, excluding allocation, publication and collection.
use super::{
    define_control,
    kernels::{counted, on_failure, overflow, private_i32, private_overflow, private_return},
    measure,
};
use cranelift_codegen::ir::{
    InstBuilder, MemFlagsData, Value,
    condcodes::IntCC,
    types::{I32, I64},
};
use cranelift_frontend::FunctionBuilder;
use cranelift_jit::JITModule;
use cranelift_module::{FuncId, Module};
use std::{collections::HashMap, mem};

pub(super) const CASES: [(&str, i32, i32); 2] = [
    ("many253", 10_000, 100_000_000),
    ("many254", 10_000, 100_000_000),
];

struct Layout {
    width: usize,
    once: &'static str,
    sum_pc: usize,
    return_pc: i64,
}

fn layout(name: &str) -> Layout {
    match name {
        "many253" => Layout {
            width: 253,
            once: "once253",
            sum_pc: 904,
            return_pc: 522,
        },
        "many254" => Layout {
            width: 254,
            once: "once254",
            sum_pc: 910,
            return_pc: 526,
        },
        _ => unreachable!(),
    }
}

fn calculate(b: &mut FunctionBuilder, words: Value, i: Value, width: usize, ret_pc: i64) {
    let flags = MemFlagsData::trusted();
    let negative = b.ins().icmp_imm_s(IntCC::SignedLessThan, i, 0);
    let cold = b.create_block();
    let hot = b.create_block();
    b.ins().brif(negative, cold, &[], hot, &[]);
    b.switch_to_block(hot);
    let tag = b.ins().load(I64, flags, words, (width * 8) as i32);
    let bits = b.ins().load(I64, flags, words, (width * 8 + 8) as i32);
    let value = b.ins().ireduce(I32, bits);
    let zero = b.ins().iconst(I32, 0);
    let result = b.ins().select(tag, zero, value);
    private_return(b, result, ret_pc);

    b.switch_to_block(cold);
    let mut total = b.ins().iconst(I32, 0);
    for index in 0..width {
        let value = b.ins().load(I32, flags, words, (index * 8) as i32);
        let (sum, failed) = b.ins().sadd_overflow(total, value);
        private_overflow(b, failed, width + 4 + index);
        total = sum;
    }
    private_return(b, total, ret_pc);
}

fn checked_add(b: &mut FunctionBuilder, x: Value, y: Value, pc: usize) -> Value {
    let (sum, failed) = b.ins().sadd_overflow(x, y);
    on_failure(b, failed, |b| {
        let status = b.ins().iconst(I32, i64::from(overflow(pc)));
        b.ins().return_(&[status]);
    });
    sum
}

fn populate(b: &mut FunctionBuilder, words: Value, n: Value, width: usize) {
    let flags = MemFlagsData::trusted();
    let some = b.ins().iconst(I64, 0);
    let bits = b.ins().sextend(I64, n);
    for index in 0..width {
        // Compact folds immediates through 127 into the addition.
        // In the 254-capture projection the last add sits at PC 388.
        let pc = 8 + index + index.saturating_sub(127) + usize::from(index == 253);
        let delta = b.ins().iconst(I32, index as i64);
        let value = checked_add(b, n, delta, pc);
        let field = b.ins().sextend(I64, value);
        b.ins().store(flags, field, words, (index * 8) as i32);
    }
    b.ins().store(flags, some, words, (width * 8) as i32);
    b.ins().store(flags, bits, words, (width * 8 + 8) as i32);
}

pub(super) fn define<const LATCH: bool>(
    module: &mut impl Module,
    ids: &mut HashMap<&'static str, FuncId>,
) {
    for (name, _, _) in CASES {
        let Layout {
            width,
            once,
            sum_pc,
            return_pc,
        } = layout(name);
        let calc = define_control(
            module,
            &format!("calc{width}"),
            [I64, I64, I64, I32],
            [I64; 2],
            [],
            |b, args, []| calculate(b, args[2], args[3], width, return_pc),
        );
        for target in [name, once] {
            let caller = define_control(
                module,
                target,
                [I32, I64],
                [I32],
                [calc],
                |b, args, [calc]| {
                    let [n, words] = *args else { unreachable!() };
                    let ctx = b.ins().iconst(I64, 0);
                    // With zero root captures both pointers name the same tail.
                    let invoke =
                        |b: &mut FunctionBuilder, i| private_i32(b, calc, &[ctx, words, words, i]);
                    let value = if target == once {
                        invoke(b, n)
                    } else {
                        populate(b, words, n, width);
                        let zero = b.ins().iconst(I32, 0);
                        let [total] = counted::<LATCH, _>(b, n, [zero], |b, i, [sum]| {
                            let term = invoke(b, i);
                            [checked_add(b, sum, term, sum_pc)]
                        });
                        total
                    };
                    b.ins().return_(&[value]);
                },
            );
            ids.insert(target, caller);
        }
    }
}

pub(super) fn run(
    module: &JITModule,
    ids: &HashMap<&'static str, FuncId>,
    case: (&str, i32, i32),
    check: bool,
) {
    let Layout {
        width,
        once,
        sum_pc,
        ..
    } = layout(case.0);
    let [entry, single] = [case.0, once].map(|name| {
        let ptr = module.get_finalized_function(ids[name]);
        // SAFETY: both outer entries have this C signature.
        unsafe { mem::transmute::<*const u8, unsafe extern "C" fn(i32, *mut i64) -> i32>(ptr) }
    });
    let mut words = [0_i64; 256];
    // SAFETY: both entries borrow at most 254 + 2 aligned words
    // synchronously. The leaf reads only this initialized tail.
    unsafe {
        assert_eq!(entry(3, words.as_mut_ptr()), 9);
        let expected = (3..3 + width as i32).sum::<i32>();
        assert_eq!(single(-1, words.as_mut_ptr()), expected);
        words[width] = 1;
        assert_eq!(single(1, words.as_mut_ptr()), 0);
        words[0] = i64::from(i32::MAX);
        assert_eq!(single(-1, words.as_mut_ptr()), overflow(width + 5));
        assert_eq!(entry(i32::MAX, words.as_mut_ptr()), overflow(9));
        assert_eq!(entry(46_341, words.as_mut_ptr()), overflow(sum_pc));
        measure(case, check, |n| entry(n, words.as_mut_ptr()));
    }
}
