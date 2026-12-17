//! Checked trilinear sampling from jit-terrain.kgr. Both controls
//! evaluate the eight corners once, before even the zero-trip test.
use super::{
    define_control,
    kernels::{counted, on_failure, overflow, private_i32, private_overflow, private_return},
};
use cranelift_codegen::ir::{
    FuncRef, InstBuilder, Value,
    types::{I32, I64},
};
use cranelift_frontend::FunctionBuilder;
use cranelift_module::{FuncId, Module};
use std::array;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Called,
    Inline,
}

impl Mode {
    pub(super) fn case(self) -> (&'static str, i32, i32) {
        let name = match self {
            Self::Called => "terrain",
            Self::Inline => "inline_terrain",
        };
        (name, 50_003, 5_096_623)
    }

    pub(super) fn define<const LATCH: bool>(self, module: &mut impl Module) -> FuncId {
        let name = self.case().0;
        if self == Self::Inline {
            return define_control(module, name, [I32], [I32], [], |b, args, []| {
                run::<LATCH>(b, args[0], &[]);
            });
        }
        let sample = define_control(
            module,
            "height",
            [I64, I32, I32, I32, I32],
            [I64; 2],
            [],
            |b, args, []| {
                let value = height(b, args[1..].try_into().unwrap());
                private_return(b, value, 26);
            },
        );
        let blend = define_control(
            module,
            "lerp",
            [I64, I32, I32, I32],
            [I64; 2],
            [],
            |b, args, []| {
                let value = lerp(b, args[1], args[2], args[3]);
                private_return(b, value, 5);
            },
        );
        let calls: [_; 15] = array::from_fn(|index| if index < 8 { sample } else { blend });
        define_control(module, name, [I32], [I32], calls, |b, args, calls| {
            run::<LATCH>(b, args[0], &calls);
        })
    }
}

// The fixture's Compact word PCs distinguish the first failing operation.
// A typed private leaf returns the status in the control word. The host
// entry exposes it directly, since every successful total is nonnegative.
fn guard(b: &mut FunctionBuilder, failed: Value, pc: usize) {
    if b.func.signature.returns.len() == 2 {
        private_overflow(b, failed, pc);
    } else {
        on_failure(b, failed, |b| {
            let status = b.ins().iconst(I32, i64::from(overflow(pc)));
            b.ins().return_(&[status]);
        });
    }
}

fn add(b: &mut FunctionBuilder, a: Value, other: Value, pc: usize) -> Value {
    let (value, failed) = b.ins().sadd_overflow(a, other);
    guard(b, failed, pc);
    value
}

fn scale(b: &mut FunctionBuilder, value: Value, factor: i64, pc: usize) -> Value {
    let factor = b.ins().iconst(I32, factor);
    let (value, failed) = b.ins().smul_overflow(value, factor);
    guard(b, failed, pc);
    value
}

// All shift amounts in the source are constants. Check their domain at
// construction and retain signed shift semantics for negative differences.
fn shift(b: &mut FunctionBuilder, value: Value, count: u32) -> Value {
    assert!(count < i32::BITS);
    b.ins().sshr_imm_u(value, i64::from(count))
}

fn height(b: &mut FunctionBuilder, [x, y, z, seed]: [Value; 4]) -> Value {
    let x = scale(b, x, 127, 0);
    let y = scale(b, y, 337, 2);
    let xy = add(b, x, y, 3);
    let z = scale(b, z, 193, 5);
    let xyz = add(b, xy, z, 6);
    let seeded = add(b, xyz, seed, 7);
    let h = b.ins().band_imm_u(seeded, 65_535);
    let high = shift(b, h, 7);
    let folded = b.ins().bxor(h, high);
    let product = scale(b, folded, 1997, 16);
    let w = b.ins().band_imm_u(product, 65_535);
    let high = shift(b, w, 5);
    let folded = b.ins().bxor(w, high);
    b.ins().band_imm_u(folded, 255)
}

fn lerp(b: &mut FunctionBuilder, a: Value, other: Value, t: Value) -> Value {
    let (delta, failed) = b.ins().ssub_overflow(other, a);
    guard(b, failed, 0);
    let (product, failed) = b.ins().smul_overflow(delta, t);
    guard(b, failed, 1);
    let step = shift(b, product, 8);
    add(b, a, step, 4)
}

fn run<const LATCH: bool>(b: &mut FunctionBuilder, n: Value, calls: &[FuncRef]) {
    let ctx = b.ins().iconst(I64, 0);
    let mut targets = calls.iter();
    let corners: [_; 8] = array::from_fn(|index| {
        let [x, y, z] = [(index >> 2) + 23, ((index >> 1) & 1) + 17, (index & 1) + 8]
            .map(|v| b.ins().iconst(I32, v as i64));
        match targets.next() {
            Some(&target) => private_i32(b, target, &[ctx, x, y, z, n]),
            None => height(b, [x, y, z, n]),
        }
    });
    let zero = b.ins().iconst(I32, 0);
    let [total] = counted::<LATCH, _>(b, n, [zero], |b, i, [total]| {
        let [x, y, z] = [i, shift(b, i, 4), shift(b, i, 8)].map(|v| b.ins().band_imm_u(v, 255));
        let mut blend = |a, other, t| match targets.next() {
            Some(&target) => private_i32(b, target, &[ctx, a, other, t]),
            None => lerp(b, a, other, t),
        };
        let [near, far] = [0, 4].map(|start| {
            let left = blend(corners[start], corners[start + 1], z);
            let right = blend(corners[start + 2], corners[start + 3], z);
            blend(left, right, y)
        });
        let sample = blend(near, far, x);
        [add(b, total, sample, 104)]
    });
    assert!(targets.next().is_none());
    b.ins().return_(&[total]);
}

// Independent wide arithmetic and Euclidean rounding for each axis.
pub(super) fn oracle(n: i32) -> i32 {
    let mut corners = [0i64; 8];
    let mut output = corners.iter_mut();
    for x in 23i64..=24 {
        for y in 17i64..=18 {
            for z in 8i64..=9 {
                let h = (127 * x + 337 * y + 193 * z + i64::from(n)) & 65_535;
                let w = (1997 * (h ^ (h >> 7))) & 65_535;
                *output.next().unwrap() = (w ^ (w >> 5)) & 255;
            }
        }
    }
    let mut total = 0i64;
    for i in 0..i64::from(n) {
        let mut values = corners;
        for (size, t) in [(4, i >> 8), (2, i >> 4), (1, i)] {
            let weight = t & 255;
            for j in 0..size {
                let sum = (256 - weight) * values[2 * j] + weight * values[2 * j + 1];
                values[j] = sum.div_euclid(256);
            }
        }
        total += values[0];
    }
    i32::try_from(total).unwrap()
}

pub(super) fn validate(check: bool, run: impl Fn(i32) -> i32) {
    assert_eq!(run(i32::MIN), 0);
    assert_eq!(run(i32::MAX), overflow(7));
    if check {
        // Both the seed and the coordinates repeat every 2^16. Prove
        // the running sum must overflow, without changing its initial value.
        let period = 1 << 16;
        assert!(i64::from(oracle(period)) * 1024 > i64::from(i32::MAX));
        assert_eq!(run(period * 1024), overflow(104));
    }
}
