//! The two Player objects in private-components.kgr stay distinct. Only
//! the transient tuple disappears. Each update aliases one original cell.
use super::{
    Cell, define_control,
    kernels::{counted, on_failure, overflow},
    measure,
};
use cranelift_codegen::ir::{
    InstBuilder, MemFlagsData, Value,
    types::{I32, I64},
};
use cranelift_frontend::FunctionBuilder;
use cranelift_module::{FuncId, Module};
use kagari_exec::heap;

pub(super) const CASE: (&str, i32, i32) = ("joined", 50_003, 275_024);

// Compact word PCs for the checked update, scaling and final sum.
const UPDATE: usize = 23;
const DOUBLE: usize = 32;
const SUM: usize = 35;

fn hp(b: &mut FunctionBuilder, player: Value) -> Value {
    let word = b
        .ins()
        .load(I64, MemFlagsData::trusted(), player, heap::HEADER);
    b.ins().ireduce(I32, word)
}

fn checked(b: &mut FunctionBuilder, (value, failed): (Value, Value), pc: usize) -> Value {
    on_failure(b, failed, |b| {
        let status = b.ins().iconst(I32, i64::from(overflow(pc)));
        b.ins().return_(&[status]);
    });
    value
}

pub(super) fn define<const LATCH: bool>(module: &mut impl Module) -> FuncId {
    define_control(module, CASE.0, [I32, I64, I64], [I32], [], |b, args, []| {
        let [n, left, right]: [Value; 3] = args.try_into().unwrap();
        let three = b.ins().iconst(I32, 3);
        let five = b.ins().iconst(I32, 5);
        counted::<LATCH, _>(b, n, [], |b, i, []| {
            let odd = b.ins().band_imm_u(i, 1);
            let selected = b.ins().select(odd, right, left);
            let amount = b.ins().select(odd, five, three);
            let old = hp(b, selected);
            let update = b.ins().sadd_overflow(old, amount);
            let next = checked(b, update, UPDATE);
            let word = b.ins().sextend(I64, next);
            b.ins()
                .store(MemFlagsData::trusted(), word, selected, heap::HEADER);
            []
        });
        let first = hp(b, left);
        let two = b.ins().iconst(I32, 2);
        let product = b.ins().smul_overflow(first, two);
        let twice = checked(b, product, DOUBLE);
        let second = hp(b, right);
        let sum = b.ins().sadd_overflow(twice, second);
        let result = checked(b, sum, SUM);
        b.ins().return_(&[result]);
    })
}

pub(super) fn run(check: bool, entry: unsafe extern "C" fn(i32, *mut Cell, *mut Cell) -> i32) {
    let invoke = |n, initial: [i32; 2]| {
        let [mut left, mut right] = initial.map(|hp| Cell {
            header: u64::from(heap::STRUCT) | (1 << 48),
            tail: i64::from(hp),
        });
        // SAFETY: the two writable receivers outlive the synchronous call.
        let status_or_total = unsafe { entry(n, &raw mut left, &raw mut right) };
        (status_or_total, [left.tail, right.tail])
    };
    assert_eq!(invoke(-1, [2, 3]), (7, [2, 3]));
    assert_eq!(invoke(5, [2, 3]), (35, [11, 13]));
    // Seed the two real fields near their limits outside timing. The first
    // write commits (with sign extension) before the second write fails.
    let high = i32::MAX - 4;
    assert_eq!(
        invoke(2, [-7, high]),
        (overflow(UPDATE), [-4, i64::from(high)])
    );
    let half = i32::MAX / 2;
    assert_eq!(invoke(1, [half - 2, 3]).0, overflow(DOUBLE));
    assert_eq!(invoke(2, [half - 3, 3]).0, overflow(SUM));
    measure(CASE, check, |n| invoke(n, [2, 3]).0);
}
