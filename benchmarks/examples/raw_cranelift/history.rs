//! history() with expansion disabled. Supply two fresh stack objects
//! and pass the same Sample twice to a separately compiled record().
//! Excludes allocation, collection and Runtime fault reporting.
use super::{
    Cell, define_control,
    kernels::{counted, on_failure, overflow, private_i32, private_overflow, private_return},
    measure,
};
use cranelift_codegen::ir::{
    InstBuilder, MemFlagsData,
    types::{I32, I64},
};
use cranelift_module::{FuncId, Module};
use kagari_exec::heap;
use std::mem::offset_of;

pub(super) const CASE: (&str, i32, i32) = ("history", 10_000, 49_995_000);

#[repr(C)]
pub(super) struct Sample {
    header: u64,
    sensor: *const Cell,
    previous: [i64; 2],
    next: [i64; 2],
    value: i64,
}

const SENSOR: i32 = offset_of!(Sample, sensor) as i32;
const PREVIOUS: i32 = offset_of!(Sample, previous) as i32;
const NEXT: i32 = offset_of!(Sample, next) as i32;
const VALUE: i32 = offset_of!(Sample, value) as i32;
const _: () = assert!(SENSOR == heap::HEADER);
const SOME: i64 = 0;
const NONE: i64 = 1;
const BIAS_PC: usize = 8;
const NEGATE_PC: usize = 26;
const SUM_PC: usize = 25;

pub(super) fn define<const LATCH: bool>(module: &mut impl Module) -> FuncId {
    let record = define_control(
        module,
        "record",
        [I64, I64, I64, I32],
        [I64; 2],
        [],
        |b, args, []| {
            let [_ctx, item, alias, i] = *args else {
                unreachable!()
            };
            let mem = MemFlagsData::trusted();
            let tag = b.ins().load(I64, mem, alias, NEXT);
            let bits = b.ins().load(I64, mem, alias, NEXT + 8);
            b.ins().store(mem, tag, item, PREVIOUS);
            b.ins().store(mem, bits, item, PREVIOUS + 8);

            let sensor = b.ins().load(I64, mem, item, SENSOR);
            let bias = b.ins().load(I64, mem, sensor, heap::HEADER);
            let bias = b.ins().ireduce(I32, bias);
            let (reading, failed) = b.ins().sadd_overflow(i, bias);
            private_overflow(b, failed, BIAS_PC);
            let some = b.ins().iconst(I64, SOME);
            let payload = b.ins().sextend(I64, reading);
            b.ins().store(mem, some, alias, NEXT);
            b.ins().store(mem, payload, alias, NEXT + 8);

            // Even if the receivers alias, writing next cannot change
            // previous. Reuse the pair committed before the checked add.
            let missing = b.create_block();
            let done = b.create_block();
            let result = b.append_block_param(done, I32);
            let prior = b.ins().ireduce(I32, bits);
            b.ins().brif(tag, missing, &[], done, &[prior.into()]);
            b.switch_to_block(missing);
            let value = b.ins().load(I64, mem, item, VALUE);
            let value = b.ins().ireduce(I32, value);
            let zero = b.ins().iconst(I32, 0);
            let (fallback, failed) = b.ins().ssub_overflow(zero, value);
            private_overflow(b, failed, NEGATE_PC);
            b.ins().jump(done, &[fallback.into()]);
            b.switch_to_block(done);
            private_return(b, result, 28);
        },
    );
    define_control(
        module,
        CASE.0,
        [I32, I64],
        [I32],
        [record],
        |b, args, [record]| {
            let [n, item] = *args else { unreachable!() };
            let zero = b.ins().iconst(I32, 0);
            let ctx = b.ins().iconst(I64, 0);
            let [total] = counted::<LATCH, _>(b, n, [zero], |b, i, [sum]| {
                let term = private_i32(b, record, &[ctx, item, item, i]);
                let (next, failed) = b.ins().sadd_overflow(sum, term);
                on_failure(b, failed, |b| {
                    let status = b.ins().iconst(I32, i64::from(overflow(SUM_PC)));
                    b.ins().return_(&[status]);
                });
                [next]
            });
            b.ins().return_(&[total]);
        },
    )
}

pub(super) fn run(check: bool, entry: unsafe extern "C" fn(i32, *mut Sample) -> i32) {
    let invoke = |n, bias: i32, next, value: i32| {
        let sensor = Cell {
            header: 1 << 48,
            tail: i64::from(bias),
        };
        let mut item = Sample {
            header: (1 << 32) | (5 << 48),
            sensor: &raw const sensor,
            previous: [NONE, 0],
            next,
            value: i64::from(value),
        };
        // SAFETY: the writable Sample and its read-only sensor stay alive
        // throughout the call and neither pointer escapes.
        let result = unsafe { entry(n, &raw mut item) };
        (result, item.previous, item.next)
    };
    let history = |n| invoke(n, 1, [SOME, 0], 1);
    assert_eq!(history(-1), (0, [NONE, 0], [SOME, 0]));
    assert_eq!(history(3), (3, [SOME, 2], [SOME, 3]));
    let maximum = [SOME, i64::from(i32::MAX)];
    assert_eq!(
        invoke(2, i32::MAX, [SOME, 0], 1),
        (overflow(BIAS_PC), maximum, maximum)
    );
    assert_eq!(
        invoke(1, 1, [NONE, 0], i32::MIN),
        (overflow(NEGATE_PC), [NONE, 0], [SOME, 1])
    );
    assert_eq!(
        history(70_000),
        (overflow(SUM_PC), [SOME, 65_536], [SOME, 65_537])
    );
    measure(CASE, check, |n| history(n).0);
}
