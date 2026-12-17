//! The all-rejected path of jit-keys.kgr. Keep both coordinates, the
//! private predicate and the early exit. Stop at the first accepted key.
//! Initial objects are host storage, so this measures no GC or publication.
use super::{
    Pair, define_control,
    kernels::{counted, on_failure, overflow, private_i32},
    measure,
};
use cranelift_codegen::ir::{
    InstBuilder, MemFlagsData, Value,
    condcodes::{FloatCC, IntCC},
    immediates::Ieee64,
    types::{F64, I32, I64},
};
use cranelift_frontend::FunctionBuilder;
use cranelift_module::{FuncId, Module};
use kagari_exec::heap;

pub(super) const CASE: (&str, i32, i32) = ("keys_rejected", 50_003, 0);

fn coordinate(b: &mut FunctionBuilder, origin: Value, offset: i32) -> Value {
    b.ins()
        .load(F64, MemFlagsData::trusted(), origin, heap::HEADER + offset)
}

fn shifted(b: &mut FunctionBuilder, origin: Value, offset: i32, value: Value, bias: f64) -> Value {
    let base = coordinate(b, origin, offset);
    let shift = b.ins().fcvt_from_sint(F64, value);
    let sum = b.ins().fadd(base, shift);
    let delta = b.ins().f64const(Ieee64::with_float(bias));
    let result = b.ins().fsub(sum, delta);
    b.ins().bitcast(I64, MemFlagsData::new(), result)
}

pub(super) fn define<const LATCH: bool>(module: &mut impl Module) -> FuncId {
    let inside = define_control(module, "inside", [I64; 4], [I64; 2], [], |b, args, []| {
        let [_, x, origin, y] = *args else {
            unreachable!()
        };
        let x = b.ins().bitcast(F64, MemFlagsData::new(), x);
        let start = coordinate(b, origin, 0);
        let left = b.ins().fcmp(FloatCC::LessThan, x, start);
        let outside = b.create_block();
        let check = b.create_block();
        b.ins().brif(left, outside, &[], check, &[]);
        b.switch_to_block(outside);
        let zero = b.ins().iconst(I64, 0);
        let pc = b.ins().iconst(I64, 8);
        b.ins().return_(&[zero, pc]);
        b.switch_to_block(check);
        let y = b.ins().bitcast(F64, MemFlagsData::new(), y);
        let bottom = coordinate(b, origin, 8);
        let accepted = b.ins().fcmp(FloatCC::GreaterThanOrEqual, y, bottom);
        let bits = b.ins().uextend(I64, accepted);
        let pc = b.ins().iconst(I64, 15);
        b.ins().return_(&[bits, pc]);
    });
    define_control(
        module,
        CASE.0,
        [I32, I64],
        [I32],
        [inside],
        |b, args, [predicate]| {
            let [n, origin] = *args else { unreachable!() };
            let zero = b.ins().iconst(I32, 0);
            let two = b.ins().iconst(I32, 2);
            let negative = b.ins().icmp(IntCC::SignedLessThan, n, zero);
            let (negated, failed) = b.ins().ssub_overflow(zero, n);
            on_failure(b, failed, |b| {
                let status = b.ins().iconst(I32, i64::from(overflow(5)));
                b.ins().return_(&[status]);
            });
            let limit = b.ins().select(negative, negated, n);
            let mask = b.ins().select(negative, zero, two);
            let ctx = b.ins().iconst(I64, 0);
            counted::<LATCH, _>(b, limit, [], |b, i, []| {
                let dx = b.ins().band_imm_u(i, 1);
                let dy = b.ins().band(i, mask);
                let x = shifted(b, origin, 0, dx, 0.5);
                let y = shifted(b, origin, 8, dy, 1.0);
                let hit = private_i32(b, predicate, &[ctx, x, origin, y]);
                on_failure(b, hit, |b| {
                    let step = b.ins().iadd_imm_s(i, 1);
                    b.ins().return_(&[step]);
                });
                []
            });
            b.ins().return_(&[zero]);
        },
    )
}

pub(super) fn run(check: bool, entry: unsafe extern "C" fn(i32, *const Pair) -> i32) {
    let origin = Pair {
        header: u64::from(heap::STRUCT) | (2 << 48),
        tail: [2.0f64, 4.0].map(|v| v.to_bits() as i64),
    };
    // SAFETY: the only memory operand is the live pair of field words.
    let invoke = |n| unsafe { entry(n, &origin) };
    assert_eq!(invoke(i32::MIN), overflow(5));
    assert_eq!(invoke(3), 0);
    assert_eq!(invoke(17), 4);
    measure(CASE, check, |n| invoke(-n));
}
