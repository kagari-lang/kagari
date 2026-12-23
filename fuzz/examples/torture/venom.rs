//! Venomous red-team crashers: corrupt KBC bytecode bombardment, hardware-trap
//! arithmetic & float-to-int VM-vs-JIT divergence hunters, GC safepoint/mark-stack
//! killers, tight-loop JIT cancellation probes, and hostile lexer/parser inputs.

use std::fmt::Write as FmtWrite;

use super::{
    CANCEL, CaseKind, CaseSpec, CustomScenario, DEFAULT_HEAP, DIV_ZERO,
    Expected::{self, Reject, Value},
    KbcMode, MICRO_HEAP, OVERFLOW, REM_ZERO, SHIFT, STACK, TIGHT_HEAP, TINY_HEAP,
};

const fn src(
    expected: Expected,
    name: &'static str,
    category: &'static str,
    build: fn() -> String,
) -> CaseSpec {
    CaseSpec {
        name,
        category,
        kind: CaseKind::Source {
            expected,
            build,
            max_heap_bytes: DEFAULT_HEAP,
            watchdog_ms: None,
        },
    }
}

const fn src_heap(
    expected: Expected,
    name: &'static str,
    category: &'static str,
    max_heap_bytes: usize,
    build: fn() -> String,
) -> CaseSpec {
    CaseSpec {
        name,
        category,
        kind: CaseKind::Source {
            expected,
            build,
            max_heap_bytes,
            watchdog_ms: None,
        },
    }
}

const fn src_cancel(
    name: &'static str,
    category: &'static str,
    watchdog_ms: u64,
    build: fn() -> String,
) -> CaseSpec {
    CaseSpec {
        name,
        category,
        kind: CaseKind::Source {
            expected: CANCEL,
            build,
            max_heap_bytes: DEFAULT_HEAP,
            watchdog_ms: Some(watchdog_ms),
        },
    }
}

pub(crate) const CASES: &[CaseSpec] = &[
    // --- A. Corrupt / adversarial KBC bytecode bombardment ---
    CaseSpec {
        name: "kbc_fuzz_mutations_1000",
        category: "kbc",
        kind: CaseKind::KbcBombardment {
            build_seed: gen_kbc_seed_program,
            mode: KbcMode::Mutations1000,
        },
    },
    CaseSpec {
        name: "kbc_garbage_and_varint_bombs",
        category: "kbc",
        kind: CaseKind::KbcBombardment {
            build_seed: gen_kbc_seed_program,
            mode: KbcMode::GarbageAndVarintBombs,
        },
    },
    // --- B. Hardware-trap arithmetic & VM-vs-JIT divergence hunters ---
    src(
        OVERFLOW,
        "arith_i64_min_div_neg1",
        "arith",
        gen_i64_min_div_neg1,
    ),
    src(
        OVERFLOW,
        "arith_i64_min_rem_neg1",
        "arith",
        gen_i64_min_rem_neg1,
    ),
    src(
        OVERFLOW,
        "arith_i32_min_div_rem_neg1",
        "arith",
        gen_i32_min_div_rem_neg1,
    ),
    src(
        DIV_ZERO,
        "arith_div_zero_runtime",
        "arith",
        gen_div_zero_runtime,
    ),
    src(
        REM_ZERO,
        "arith_rem_zero_runtime",
        "arith",
        gen_rem_zero_runtime,
    ),
    src(
        Value(1),
        "arith_shift_overflow_64",
        "arith",
        gen_shift_overflow_64,
    ),
    src(SHIFT, "arith_shift_negative", "arith", gen_shift_negative),
    src(
        OVERFLOW,
        "arith_checked_add_overflow",
        "arith",
        gen_checked_add_overflow,
    ),
    src(
        OVERFLOW,
        "arith_checked_neg_min",
        "arith",
        gen_checked_neg_min,
    ),
    src(
        Value(242),
        "arith_float_nan_inf_eq_vm_jit",
        "arith",
        gen_float_nan_inf_eq,
    ),
    src(
        Value(0),
        "arith_float_nan_to_i64_vm_jit",
        "arith",
        gen_float_nan_to_i64,
    ),
    src(
        Value(-1),
        "arith_float_huge_to_i64_vm_jit",
        "arith",
        gen_float_huge_to_i64,
    ),
    CaseSpec {
        name: "arith_wrapping_mode_min_div_rem",
        category: "arith",
        kind: CaseKind::Custom {
            build: gen_wrapping_mode_div_rem,
            scenario: CustomScenario::WrappingModeDivRem,
        },
    },
    // --- C. GC safepoint, mark-stack, cycle & write-barrier killers ---
    src_heap(
        Value(5759527),
        "gc_deep_linked_list_120k",
        "gc",
        64 * 1024 * 1024,
        gen_gc_deep_linked_list,
    ),
    src_heap(
        Value(18144),
        "gc_64_live_refs_jit_safepoint",
        "gc",
        TINY_HEAP,
        gen_gc_64_live_refs,
    ),
    src_heap(
        Value(2000),
        "gc_cyclic_graph_churn_tight_heap",
        "gc",
        TINY_HEAP,
        gen_gc_cyclic_graph_churn,
    ),
    src_heap(
        Value(6406),
        "gc_mutable_upvalue_closure_churn",
        "gc",
        TIGHT_HEAP,
        gen_gc_mutable_upvalue,
    ),
    src_heap(
        Value(181500),
        "gc_ultra_tight_2mb_matrix_churn",
        "gc",
        MICRO_HEAP,
        gen_gc_2mb_matrix_churn,
    ),
    // --- D. Cooperative cancellation, trap recovery & tiered JIT storm ---
    src_cancel(
        "cancel_tight_empty_loop_vm_jit",
        "cancel",
        80,
        gen_cancel_empty_loop,
    ),
    src_cancel(
        "cancel_deep_recursion_fib_vm_jit",
        "cancel",
        80,
        gen_cancel_fib,
    ),
    CaseSpec {
        name: "actor_trap_recovery_vm_jit_tiered",
        category: "recovery",
        kind: CaseKind::Custom {
            build: gen_actor_trap_recovery,
            scenario: CustomScenario::ActorTrapRecovery,
        },
    },
    CaseSpec {
        name: "tiered_jit_hot_swap_gc_storm",
        category: "recovery",
        kind: CaseKind::Custom {
            build: gen_tiered_jit_storm,
            scenario: CustomScenario::TieredJitStorm,
        },
    },
    // --- E. Hostile lexer / parser / dispatch pathologies ---
    src(
        Reject("E0012", ""),
        "patho_lexer_nulls_comments_digits",
        "patho",
        gen_patho_lexer_garbage,
    ),
    src(
        Value(42),
        "patho_unicode_evil_escapes_100k",
        "patho",
        gen_patho_unicode_escapes,
    ),
    src(
        Reject("E0503", "parser nesting"),
        "patho_50k_open_braces",
        "patho",
        || format!("pub fn main() -> i64 {}", "{".repeat(50_000)),
    ),
    src(
        Reject("E0503", "syntax tree depth"),
        "patho_50k_postfix_chain",
        "patho",
        gen_patho_postfix_chain,
    ),
    src(
        STACK,
        "patho_mutual_recursion_overflow",
        "patho",
        gen_mutual_recursion_overflow,
    ),
    src(
        Value(79600),
        "patho_200_trait_impls_dyn_dispatch",
        "patho",
        || gen_many_trait_impls(200),
    ),
];

fn gen_kbc_seed_program() -> String {
    r#"use core::cmp::PartialOrd;

struct Pair {
    var a: i64,
    val b: i64
}

enum Step {
    Add(i64),
    Done
}

fn run_step(p: Pair, s: Step) -> i64 {
    match s {
        Step::Add(d) => {
            p.a = p.a + d;
            p.a + p.b
        },
        Step::Done => p.a,
    }
}

pub fn main() -> i64 {
    val p = Pair { a: 1i64, b: 2i64 };
    val arr: [i64] = [1i64, 2i64, 3i64, 4i64];
    val f = |x: i64| p.b + x;
    var i = 0i64;
    var acc = 0i64;
    while i < 4i64 {
        acc += run_step(p, Step::Add(arr[i as u64] + f(i)));
        i += 1i64;
    }
    acc
}
"#
    .to_owned()
}

fn gen_i64_min_div_neg1() -> String {
    r#"fn div_dyn(a: i64, b: i64) -> i64 { a / b }
pub fn main() -> i64 {
    var min_val = -9223372036854775807i64 - 1i64;
    var neg_one = -1i64;
    div_dyn(min_val, neg_one)
}
"#
    .to_owned()
}

fn gen_i64_min_rem_neg1() -> String {
    r#"fn rem_dyn(a: i64, b: i64) -> i64 { a % b }
pub fn main() -> i64 {
    var min_val = -9223372036854775807i64 - 1i64;
    var neg_one = -1i64;
    rem_dyn(min_val, neg_one)
}
"#
    .to_owned()
}

fn gen_i32_min_div_rem_neg1() -> String {
    r#"fn div32(a: i32, b: i32) -> i32 { a / b }
pub fn main() -> i64 {
    var min_val = -2147483647i32 - 1i32;
    var neg_one = -1i32;
    div32(min_val, neg_one) as i64
}
"#
    .to_owned()
}

fn gen_div_zero_runtime() -> String {
    "fn div_dyn(a: i64, b: i64) -> i64 { a / b }\npub fn main() -> i64 { var z = 0i64; div_dyn(42i64, z) }\n"
        .to_owned()
}

fn gen_rem_zero_runtime() -> String {
    "fn rem_dyn(a: i64, b: i64) -> i64 { a % b }\npub fn main() -> i64 { var z = 0i64; rem_dyn(42i64, z) }\n"
        .to_owned()
}

fn gen_shift_overflow_64() -> String {
    "fn shl_dyn(a: i64, b: i64) -> i64 { a << b }\npub fn main() -> i64 { var s = 64i64; shl_dyn(1i64, s) }\n"
        .to_owned()
}

fn gen_shift_negative() -> String {
    "fn shl_dyn(a: i64, b: i64) -> i64 { a << b }\npub fn main() -> i64 { var s = -1i64; shl_dyn(1i64, s) }\n"
        .to_owned()
}

fn gen_checked_add_overflow() -> String {
    "fn add_dyn(a: i64, b: i64) -> i64 { a + b }\npub fn main() -> i64 { var m = 9223372036854775807i64; add_dyn(m, 1i64) }\n"
        .to_owned()
}

fn gen_checked_neg_min() -> String {
    "fn neg_dyn(a: i64) -> i64 { -a }\npub fn main() -> i64 { var m = -9223372036854775807i64 - 1i64; neg_dyn(m) }\n"
        .to_owned()
}

fn gen_float_nan_inf_eq() -> String {
    r#"use core::cmp::PartialOrd;

fn check(z: f64, one: f64) -> i64 {
    val nan = z / z;
    val pinf = one / z;
    val ninf = -one / z;
    val nzero = -z;
    var bits = 0i64;
    if nan == nan { bits += 1i64; }
    if nan != nan { bits += 2i64; }
    if nan < 0.0 { bits += 4i64; }
    if nan > 0.0 { bits += 8i64; }
    if nzero == z { bits += 16i64; }
    if pinf > 1.0e300 { bits += 32i64; }
    if ninf < -1.0e300 { bits += 64i64; }
    if pinf == pinf { bits += 128i64; }
    bits
}

pub fn main() -> i64 {
    var z = 0.0;
    var one = 1.0;
    check(z, one)
}
"#
    .to_owned()
}

fn gen_float_nan_to_i64() -> String {
    r#"fn conv(z: f64) -> i64 {
    val nan = z / z;
    nan as i64
}
pub fn main() -> i64 {
    var z = 0.0;
    conv(z)
}
"#
    .to_owned()
}

fn gen_float_huge_to_i64() -> String {
    r#"fn conv(x: f64, y: f64) -> i64 {
    val a = x as i64;
    val b = y as i64;
    if a == b { 1i64 } else { a ^ b }
}
pub fn main() -> i64 {
    var big = 1.0e300;
    var neg = -1.0e300;
    conv(big, neg)
}
"#
    .to_owned()
}

fn gen_gc_deep_linked_list() -> String {
    r#"use core::cmp::PartialOrd;

enum List {
    Nil,
    Cons(i64, List)
}

pub fn main() -> i64 {
    var head = List::Nil;
    var i = 0i64;
    while i < 120000i64 {
        head = List::Cons(i % 97i64, head);
        i += 1i64;
    }
    // Force multiple GC cycles while the 120k-deep chain stays live.
    var g = 0i64;
    while g < 400i64 {
        val trash: [i64] = [g; 16384u64];
        if trash[0] < 0i64 { return -1i64; }
        g += 1i64;
    }
    var sum = 0i64;
    var cur = head;
    var walked = 0i64;
    while walked < 120000i64 {
        match cur {
            List::Cons(v, next) => {
                sum += v;
                cur = next;
            },
            List::Nil => { return -2i64; },
        }
        walked += 1i64;
    }
    sum
}
"#
    .to_owned()
}

fn gen_gc_64_live_refs() -> String {
    let mut s = String::with_capacity(8192);
    s.push_str(
        "use core::cmp::PartialOrd;\nstruct Live { val id: i64, val arr: [i64] }\nfn make(id: i64) -> Live { Live { id: id, arr: [id * 3i64, id * 5i64] } }\n\npub fn main() -> i64 {\n",
    );
    for i in 0..64 {
        let _ = writeln!(s, "    val r{i} = make({i}i64);");
    }
    // Allocate ~64 MB of garbage under an 8 MB heap -> forces dozens of GCs
    // while all 64 live refs stay pinned across Cranelift registers/spill slots.
    s.push_str(
        "    var round = 0i64;\n    while round < 500i64 {\n        val junk: [i64] = [round; 16384u64];\n        if junk[0] < 0i64 { return -1i64; }\n        round += 1i64;\n    }\n    var sum = 0i64;\n",
    );
    for i in 0..64 {
        let _ = writeln!(s, "    sum += r{i}.id + r{i}.arr[0] + r{i}.arr[1];");
    }
    s.push_str("    sum\n}\n");
    s
}

fn gen_gc_cyclic_graph_churn() -> String {
    r#"use core::cmp::PartialOrd;

enum Peer {
    Empty,
    Link(CycleNode)
}

struct CycleNode {
    var peer: Peer,
    val payload: [i64]
}

pub fn main() -> i64 {
    var i = 0i64;
    var acc = 0i64;
    // 2000 iterations * 2 * 4096 * 8B = ~128 MB of cyclic garbage under 8 MB heap!
    while i < 2000i64 {
        val a = CycleNode { peer: Peer::Empty, payload: [i; 4096u64] };
        val b = CycleNode { peer: Peer::Link(a), payload: [i + 1i64; 4096u64] };
        a.peer = Peer::Link(b);
        match a.peer {
            Peer::Link(other) => { acc += other.payload[0] - a.payload[0]; },
            Peer::Empty => { return -1i64; },
        }
        i += 1i64;
    }
    acc
}
"#
    .to_owned()
}

fn gen_gc_mutable_upvalue() -> String {
    r#"use core::cmp::PartialOrd;

struct Tag { val v: i64 }

pub fn main() -> i64 {
    var counter = 0i64;
    var tag = Tag { v: 7i64 };
    val bump = |d: i64| {
        counter += d + tag.v;
        tag = Tag { v: (tag.v + 1i64) % 13i64 };
        counter
    };
    var i = 0i64;
    var last = 0i64;
    while i < 400i64 {
        val junk: [i64] = [i; 8192u64];
        last = bump(junk[0] % 5i64);
        i += 1i64;
    }
    last + counter
}
"#
    .to_owned()
}

fn gen_cancel_empty_loop() -> String {
    "pub fn main() -> i64 {\n    while true {}\n    0i64\n}\n".to_owned()
}

fn gen_cancel_fib() -> String {
    r#"use core::cmp::PartialOrd;

fn fib(n: i64) -> i64 {
    if n <= 1i64 { return n; }
    fib(n - 1i64) + fib(n - 2i64)
}

pub fn main() -> i64 {
    fib(48i64)
}
"#
    .to_owned()
}

fn gen_patho_lexer_garbage() -> String {
    let mut s = String::with_capacity(64 * 1024);
    for _ in 0..500 {
        s.push_str("/* ");
    }
    s.push_str("nested\0null\0bytes");
    for _ in 0..500 {
        s.push_str(" */");
    }
    s.push_str("\npub fn main() -> i64 {\n");
    for _ in 0..20_000 {
        s.push(';');
    }
    s.push_str("\n    val huge = ");
    for _ in 0..20_000 {
        s.push('9');
    }
    s.push_str(";\n    huge\n}\n");
    s
}

fn gen_patho_postfix_chain() -> String {
    let mut s = String::with_capacity(110_000);
    s.push_str("struct S { val f: S }\npub fn main(x: S) -> i64 {\n    val y = x");
    for _ in 0..50_000 {
        s.push_str(".f");
    }
    s.push_str(";\n    0i64\n}\n");
    s
}

fn gen_mutual_recursion_overflow() -> String {
    r#"fn even(n: i64) -> i64 { 1i64 + odd(n + 1i64) }
fn odd(n: i64) -> i64 { 1i64 + even(n + 1i64) }
pub fn main() -> i64 { even(0i64) }
"#
    .to_owned()
}

fn gen_many_trait_impls(count: usize) -> String {
    let mut s = String::with_capacity(count * 140 + 512);
    s.push_str("use core::cmp::PartialOrd;\ntrait Compute { fn eval(self, x: i64) -> i64; }\n");
    for i in 0..count {
        let _ = writeln!(
            s,
            "struct Impl{i} {{ val k: i64 }}\nimpl Compute for Impl{i} {{ fn eval(self, x: i64) -> i64 {{ self.k + x + {i}i64 }} }}"
        );
    }
    s.push_str("fn call_dyn(c: Compute, x: i64) -> i64 { c.eval(x) }\npub fn main() -> i64 {\n    val items: [Compute] = [\n");
    for i in 0..count {
        let comma = if i + 1 < count { "," } else { "" };
        let _ = writeln!(s, "        Impl{i} {{ k: {}i64 }}{comma}", i * 2);
    }
    let _ = writeln!(
        s,
        "    ];\n    var i = 0u64;\n    var sum = 0i64;\n    while i < {count}u64 {{\n        sum += call_dyn(items[i], i as i64);\n        i += 1u64;\n    }}\n    sum\n}}"
    );
    s
}

fn gen_wrapping_mode_div_rem() -> String {
    r#"fn div_dyn(a: i64, b: i64) -> i64 { a / b }
fn rem_dyn(a: i64, b: i64) -> i64 { a % b }
fn add_dyn(a: i64, b: i64) -> i64 { a + b }
fn neg_dyn(a: i64) -> i64 { -a }

pub fn wrap_ops() -> i64 {
    var max = 9223372036854775807i64;
    var min = -9223372036854775807i64 - 1i64;
    val a = add_dyn(max, 1i64);
    val b = neg_dyn(min);
    a ^ b
}

pub fn min_div() -> i64 {
    var min = -9223372036854775807i64 - 1i64;
    var neg = -1i64;
    div_dyn(min, neg)
}

pub fn min_rem() -> i64 {
    var min = -9223372036854775807i64 - 1i64;
    var neg = -1i64;
    rem_dyn(min, neg)
}
"#
    .to_owned()
}

fn gen_gc_2mb_matrix_churn() -> String {
    r#"use core::cmp::PartialOrd;

struct Row {
    val id: i64,
    val cells: [i64]
}

pub fn main() -> i64 {
    var acc = 0i64;
    var r = 0i64;
    // ~48 MB of nested arrays + structs churned inside a 2 MB heap (~35+ GCs).
    while r < 600i64 {
        val mat: [[i64]] = [
            [r; 1024u64],
            [r + 1i64; 1024u64],
            [r + 2i64; 1024u64],
            [r + 3i64; 1024u64]
        ];
        val row = Row { id: r, cells: mat[3] };
        acc += row.id + row.cells[0] - mat[0][0];
        r += 1i64;
    }
    acc
}
"#
    .to_owned()
}

fn gen_actor_trap_recovery() -> String {
    r#"use core::cmp::PartialOrd;

enum Chain {
    Nil,
    Cons([i64], Chain)
}

fn boom(n: i64) -> i64 { 1i64 + boom(n + 1i64) }

pub fn trigger_trap(kind: i64) -> i64 {
    if kind == 0i64 {
        var max = 9223372036854775807i64;
        return max + 1i64;
    }
    if kind == 1i64 {
        var z = 0i64;
        return 42i64 / z;
    }
    if kind == 2i64 {
        return boom(0i64);
    }
    if kind == 3i64 {
        var huge = 1000000000000u64;
        val a: [i64] = [0i64; huge];
        return a[0];
    }
    if kind == 4i64 {
        var head = Chain::Nil;
        var i = 0i64;
        while i < 10000i64 {
            val buf: [i64] = [i; 16384u64];
            head = Chain::Cons(buf, head);
            i += 1i64;
        }
        return i;
    }
    while true {}
    0i64
}

pub fn health_check(round: i64) -> i64 {
    var acc = 0i64;
    var i = 0i64;
    while i < 40i64 {
        val buf: [i64] = [round + i; 256u64];
        acc += buf[0] + buf[255];
        i += 1i64;
    }
    acc
}
"#
    .to_owned()
}

fn gen_tiered_jit_storm() -> String {
    r#"use core::cmp::PartialOrd;

struct Acc {
    var total: i64,
    val tag: i64
}

fn step(a: Acc, n: i64) -> i64 {
    var i = 0i64;
    while i < n {
        val scratch: [i64] = [i + a.tag; 128u64];
        a.total = a.total + scratch[0] + scratch[127];
        i += 1i64;
    }
    a.total
}

pub fn work(seed: i64) -> i64 {
    val a = Acc { total: seed, tag: seed % 7i64 };
    val f = |x: i64| step(a, x);
    f(30i64) + a.tag
}
"#
    .to_owned()
}

fn gen_patho_unicode_escapes() -> String {
    let mut s = String::with_capacity(220_000);
    s.push_str("pub fn main() -> i64 {\n    val s = \"");
    s.push('\u{202E}');
    s.push('\u{200D}');
    s.push('\u{10FFFF}');
    for _ in 0..50_000 {
        s.push_str("\\n\\t\\\"\\\\");
    }
    s.push_str("\";\n    if s == \"\" { 0i64 } else { 42i64 }\n}\n");
    s
}
