//! A captured callback selected once and dispatched at each iteration.
//! The host owns the closure and a stable root for this call. This control
//! models the two guarded private calls, without GC, allocation or reload.
use super::{
    Cell, define_control,
    kernels::{counted, overflow, private_i32, private_overflow, private_return},
};
use cranelift_codegen::ir::{
    FuncRef, InstBuilder, MemFlagsData, Value,
    condcodes::IntCC,
    types::{I16, I32, I64},
};
use cranelift_frontend::FunctionBuilder;
use cranelift_module::{FuncId, Module};
use kagari_exec::heap;
use std::collections::HashMap;

const LOCAL: &str = "choice_local";
const RELAY: &str = "choice_relay";
pub(super) const CASES: [(&str, i32, i32); 4] = [
    (LOCAL, 50_003, 1_250_075_000),
    (LOCAL, 50_002, 1_250_125_003),
    (RELAY, 50_003, 1_250_075_000),
    (RELAY, 50_002, 1_250_125_003),
];

// The local arm reads the closure through the root. The forwarded
// walk already loaded that root at private ingress. Both read the
// current tag on every iteration, and the capture only on a hit.
fn dispatch(
    b: &mut FunctionBuilder,
    [add, sub, miss]: [FuncRef; 3],
    ctx: Value,
    owner: Value,
    i: Value,
) -> Value {
    let mem = MemFlagsData::trusted();
    let tag = b.ins().load(I16, mem, owner, heap::TAG as i32);
    let done = b.create_block();
    let term = b.append_block_param(done, I32);
    for (ordinal, target) in [(1, add), (2, sub)] {
        let hit = b.create_block();
        let next = b.create_block();
        let test = b.ins().icmp_imm_u(IntCC::Equal, tag, ordinal);
        b.ins().brif(test, hit, &[], next, &[]);
        b.switch_to_block(hit);
        let bits = b.ins().load(I64, mem, owner, heap::HEADER);
        let capture = b.ins().ireduce(I32, bits);
        let value = private_i32(b, target, &[ctx, capture, i]);
        b.ins().jump(done, &[value.into()]);
        b.switch_to_block(next);
    }
    // The only other callable supplied by this host is noise1. It has
    // no environment. Keep its real checked call outside the hot arms.
    b.set_cold_block(b.current_block().unwrap());
    let value = private_i32(b, miss, &[ctx, i]);
    b.ins().jump(done, &[value.into()]);
    b.switch_to_block(done);
    term
}

fn capture(b: &mut FunctionBuilder, root: Value, x: Value) {
    let mem = MemFlagsData::trusted();
    let owner = b.ins().load(I64, mem, root, 0);
    let bits = b.ins().sextend(I64, x);
    b.ins().store(mem, bits, owner, heap::HEADER);
}

pub(super) fn walk<const LATCH: bool>(
    b: &mut FunctionBuilder,
    args: &[Value],
    invoke: impl FnOnce(&mut FunctionBuilder, Value, Value) -> Value,
) {
    let root = args[2];
    let receiver = if let Some(&x) = args.get(5) {
        capture(b, root, x);
        None
    } else {
        Some(b.ins().load(I64, MemFlagsData::trusted(), root, 0))
    };
    let zero = b.ins().iconst(I32, 0);
    let [total] = counted::<LATCH, _>(b, args[4], [zero], |b, i, [sum]| {
        let owner = receiver.unwrap_or_else(|| b.ins().load(I64, MemFlagsData::trusted(), root, 0));
        let term = invoke(b, owner, i);
        let (next, failed) = b.ins().sadd_overflow(sum, term);
        private_overflow(b, failed, if receiver.is_some() { 7 } else { 18 });
        [next]
    });
    // All framed callees have a pending parent. Success reports zero.
    private_return(b, total, 0);
}

pub(super) fn noise(module: &mut impl Module) -> FuncId {
    define_control(module, "noise1", [I64, I32], [I64; 2], [], |b, args, []| {
        let one = b.ins().iconst(I32, 1);
        let (value, failed) = b.ins().ssub_overflow(args[1], one);
        private_overflow(b, failed, 0);
        private_return(b, value, 1);
    })
}

pub(super) fn relay(module: &mut impl Module, walk: FuncId) -> FuncId {
    define_control(
        module,
        "relay",
        [I64, I64, I64, I64, I32, I32],
        [I64; 2],
        [walk],
        |b, args, [walk]| {
            capture(b, args[2], args[5]);
            let mut params = args[..5].to_vec();
            params[3] = b.ins().iadd_imm_s(params[3], 1);
            let value = private_i32(b, walk, &params);
            private_return(b, value, 0);
        },
    )
}

pub(super) fn define<const LATCH: bool>(
    module: &mut impl Module,
    ids: &mut HashMap<&'static str, FuncId>,
) {
    let arms = [("plus", true), ("minus", false)].map(|(name, add)| {
        define_control(
            module,
            name,
            [I64, I32, I32],
            [I64; 2],
            [],
            |b, args, []| {
                let (value, failed) = if add {
                    b.ins().sadd_overflow(args[2], args[1])
                } else {
                    b.ins().ssub_overflow(args[2], args[1])
                };
                private_overflow(b, failed, 1);
                private_return(b, value, 2);
            },
        )
    });
    let targets = [arms[0], arms[1], noise(module)];
    let guarded = |b: &mut FunctionBuilder, args: &[Value], calls| {
        walk::<LATCH>(b, args, |b, owner, i| dispatch(b, calls, args[0], owner, i))
    };
    // Private framed prefix is context, credit, roots and pending depth.
    let apply = [I64, I64, I64, I64, I32, I32];
    let local = define_control(module, "local", apply, [I64; 2], targets, guarded);
    let walk = define_control(
        module,
        "walk",
        apply[..5].iter().copied(),
        [I64; 2],
        targets,
        guarded,
    );
    let relay = relay(module, walk);
    for (name, target) in [(LOCAL, local), (RELAY, relay)] {
        let id = define_control(
            module,
            name,
            [I32, I32, I64],
            [I32],
            [target],
            |b, args, [apply]| {
                let zero = b.ins().iconst(I64, 0);
                let one = b.ins().iconst(I64, 1);
                let result = private_i32(b, apply, &[zero, zero, args[2], one, args[0], args[1]]);
                b.ins().return_(&[result]);
            },
        );
        ids.insert(name, id);
    }
}

// The host supplies a live header with the selected dispatch tag. The
// private caller stores x in the preallocated capture word at entry.
pub(super) fn run(
    case: (&str, i32, i32),
    check: bool,
    entry: unsafe extern "C" fn(i32, i32, *const *mut Cell) -> i32,
) {
    let invoke = |n, x, tag: u16| {
        let mut owner = Cell {
            header: (1 << 48) | (u64::from(tag) << (8 * heap::TAG)),
            tail: 0,
        };
        let root = &raw mut owner;
        // SAFETY: both the root and the writable closure outlive this
        // synchronous call. The host never passes a fourth tag.
        unsafe { entry(n, x, &raw const root) }
    };
    let apply = |n: i32, x| invoke(n, x, 1 + (n & 1) as u16);
    assert_eq!(apply(4, -2), -2);
    assert_eq!(apply(3, 3), -6);
    assert_eq!(invoke(4, 17, 3), 2);
    assert_eq!(apply(2, i32::MAX), overflow(1));
    assert_eq!(apply(1, i32::MIN), overflow(1));
    assert_eq!(
        apply(65_536, 1),
        overflow(if case.0 == LOCAL { 18 } else { 7 })
    );
    super::measure(case, check, |n| apply(n, 1));
}
