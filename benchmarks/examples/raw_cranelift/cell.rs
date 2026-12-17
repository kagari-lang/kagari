//! One direct private call per running() iteration with expansion disabled.
//! The host supplies a rooted closure and a fresh cell, excluding allocation,
//! GC and installation. The leaf mutates the same captured object on each call.
use super::{
    Pair, Wrapper, define_control,
    kernels::{counted, on_failure, overflow, private_i32, private_return},
    measure,
};
use cranelift_codegen::ir::{
    InstBuilder, MemFlagsData,
    types::{I32, I64},
};
use cranelift_module::{FuncId, Module};
use kagari_exec::heap;

pub(super) const CASE: (&str, i32, i32) = ("running", 10_000, 49_995_000);

// The pair stores Core Option's ordinal and signed payload. There is no vacancy.
const SOME: i64 = 0;
const NONE: i64 = 1;
const SUM_PC: usize = 15;
const TAKE_RETURN_PC: i64 = 18;

pub(super) fn define<const LATCH: bool>(module: &mut impl Module) -> FuncId {
    let mem = MemFlagsData::trusted();
    let take = define_control(
        module,
        "take",
        [I64, I64, I32],
        [I64; 2],
        [],
        |b, args, []| {
            let [_ctx, cell, x] = *args else {
                unreachable!()
            };
            let tag = b.ins().load(I64, mem, cell, heap::HEADER);
            let prior = b.ins().load(I64, mem, cell, heap::HEADER + 8);
            let some = b.ins().iconst(I64, SOME);
            let payload = b.ins().sextend(I64, x);
            b.ins().store(mem, some, cell, heap::HEADER);
            b.ins().store(mem, payload, cell, heap::HEADER + 8);
            let zero = b.ins().iconst(I32, 0);
            let previous = b.ins().ireduce(I32, prior);
            let result = b.ins().select(tag, zero, previous);
            private_return(b, result, TAKE_RETURN_PC);
        },
    );
    define_control(
        module,
        CASE.0,
        [I32, I64],
        [I32],
        [take],
        |b, args, [take]| {
            let [n, root] = *args else { unreachable!() };
            let zero = b.ins().iconst(I32, 0);
            let ctx = b.ins().iconst(I64, 0);
            let [total] = counted::<LATCH, _>(b, n, [zero], |b, i, [sum]| {
                // At PC 11 the loop proves 0 <= i < n <= i32::MAX.
                let x = b.ins().iadd_imm_s(i, 1);
                let closure = b.ins().load(I64, mem, root, 0);
                let cell = b.ins().load(I64, mem, closure, heap::HEADER);
                let term = private_i32(b, take, &[ctx, cell, x]);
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

pub(super) fn run(check: bool, entry: unsafe extern "C" fn(i32, *const *mut Wrapper) -> i32) {
    let invoke = |n| {
        let mut cell = Pair {
            header: 2 << 48,
            tail: [NONE, 0],
        };
        let mut closure = Wrapper {
            header: 1 << 32,
            tail: &raw mut cell,
        };
        let root = &raw mut closure;
        // SAFETY: the root, single capture and writable two-word cell
        // stay live for the call. The generated code retains no pointers.
        let result = unsafe { entry(n, &raw const root) };
        (result, cell.tail)
    };
    assert_eq!(invoke(-1), (0, [NONE, 0]));
    assert_eq!(invoke(3), (3, [SOME, 3]));
    // take commits x = 65537 before the checked caller adds 65536.
    assert_eq!(invoke(70_000), (overflow(SUM_PC), [SOME, 65_537]));
    measure(CASE, check, |n| invoke(n).0);
}
