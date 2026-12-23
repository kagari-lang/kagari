//! Structural, scale, and explicit limit boundary torture cases.

use std::fmt::Write as FmtWrite;

use super::{
    ARRAY, CaseKind, CaseSpec, DEFAULT_HEAP,
    Expected::{self, Capacity, Probe, Reject, Value},
    HEAP, STACK, TIGHT_HEAP,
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

pub(crate) const CASES: &[CaseSpec] = &[
    // --- Parameter counts ---
    src(Value(254), "params_255_scalar", "params", || {
        gen_scalar_params(255)
    }),
    src(Value(255), "params_256_scalar", "params", || {
        gen_scalar_params(256)
    }),
    src(Value(1023), "params_1024_scalar", "params", || {
        gen_scalar_params(1024)
    }),
    src(Value(2047), "params_2048_scalar", "params", || {
        gen_scalar_params(2048)
    }),
    src(Value(4093), "params_4094_scalar", "params", || {
        gen_scalar_params(4094)
    }),
    src(
        Reject("E0503", "expanded function type nodes"),
        "params_4095_scalar",
        "params",
        || gen_scalar_params(4095),
    ),
    src(
        Reject("E0503", "expanded function type nodes"),
        "params_4096_scalar",
        "params",
        || gen_scalar_params(4096),
    ),
    src(
        Reject("E0503", "function parameters"),
        "params_5000_scalar",
        "params",
        || gen_scalar_params(5000),
    ),
    src(Value(299), "params_300_refs", "params", || {
        gen_ref_params(300)
    }),
    // --- Locals / register banks ---
    src(Value(32640), "locals_256_wide", "locals", || {
        gen_many_locals(256)
    }),
    src(Capacity(523776), "locals_1024", "locals", || {
        gen_many_locals(1024)
    }),
    src(Capacity(8_386_560), "locals_4096", "locals", || {
        gen_many_locals(4096)
    }),
    src(Probe, "locals_66000_overflow", "locals", || {
        gen_many_locals(66_000)
    }),
    // --- Body size / jumps / CFG ---
    src(Value(79998), "huge_body_20k_stmts", "body", || {
        gen_huge_body(20_000)
    }),
    src(Value(45000), "long_jump_15k", "body", || {
        gen_long_jump(15_000)
    }),
    src(Capacity(120_000), "long_jump_40k", "body", || {
        gen_long_jump(40_000)
    }),
    src(Value(4498), "huge_match_1500_arms", "body", || {
        gen_huge_match(1500)
    }),
    src(Value(4095), "huge_array_literal_4096", "body", || {
        gen_huge_array_literal(4096)
    }),
    src(Value(500), "deep_call_chain_500", "body", || {
        gen_deep_call_chain(500)
    }),
    src(Value(225), "diamond_cfg_32", "cfg", || gen_diamond_cfg(32)),
    src(Value(897), "diamond_cfg_128", "cfg", || {
        gen_diamond_cfg(128)
    }),
    // --- Aggregate & nominal types ---
    src(Value(1023), "struct_1024_fields", "types", || {
        gen_huge_struct(1024, false)
    }),
    src(Value(4095), "struct_4096_fields", "types", || {
        gen_huge_struct(4096, false)
    }),
    src(Probe, "struct_4097_fields_overflow", "types", || {
        gen_huge_struct(4097, false)
    }),
    src(Value(511), "value_struct_512_fields", "types", || {
        gen_huge_struct(512, true)
    }),
    src(Value(2047), "value_struct_2048_fields", "types", || {
        gen_huge_struct(2048, true)
    }),
    src(Value(4095), "value_struct_4096_fields", "types", || {
        gen_huge_struct(4096, true)
    }),
    src(Value(42), "value_struct_exp_bomb_14_live", "types", || {
        gen_value_struct_exp_bomb(14)
    }),
    src(Value(42), "value_struct_exp_bomb_20_live", "types", || {
        gen_value_struct_exp_bomb(20)
    }),
    src(HEAP, "value_struct_exp_bomb_30_live", "types", || {
        gen_value_struct_exp_bomb(30)
    }),
    src(
        Reject("E0230", ""),
        "recursive_value_struct",
        "types",
        gen_recursive_value_struct,
    ),
    src(Value(42), "enum_1024_variants", "types", || {
        gen_huge_enum(1024)
    }),
    src(Probe, "enum_4097_variants_overflow", "types", || {
        gen_huge_enum(4097)
    }),
    src(Value(255), "tuple_256_arity", "types", || {
        gen_huge_tuple(256)
    }),
    src(Probe, "tuple_4097_overflow", "types", || {
        gen_huge_tuple(4097)
    }),
    // --- Closures ---
    src(Value(44850), "closure_300_captures", "closure", || {
        gen_closure_captures(300)
    }),
    src(Value(44850), "closure_300_ref_captures", "closure", || {
        gen_closure_ref_captures(300)
    }),
    // --- Type-system & monomorphization bombs ---
    src(Reject("E0207", ""), "type_alias_bomb_24", "bomb", || {
        gen_type_alias_bomb(24)
    }),
    src(
        Reject("E0207", ""),
        "cyclic_type_alias",
        "bomb",
        gen_cyclic_type_alias,
    ),
    src(
        Reject("E0503", "trait assumption expansion"),
        "cyclic_trait_hierarchy",
        "bomb",
        gen_cyclic_trait_hierarchy,
    ),
    src(
        Reject("E0503", "instantiated type nodes"),
        "generic_mono_bomb",
        "bomb",
        gen_generic_mono_bomb,
    ),
    // --- Lexer / parser / nesting stress ---
    src(Value(29), "deep_nesting_28_expr", "nesting", || {
        gen_deep_nesting(28)
    }),
    src(
        Reject("E0503", "parser nesting"),
        "deep_nesting_60_expr",
        "nesting",
        || gen_deep_nesting(60),
    ),
    src(
        Reject("E0503", "syntax tree depth"),
        "long_add_chain_140",
        "nesting",
        || gen_long_add_chain(140),
    ),
    src(Value(42), "huge_ident_64kb", "lexer", || {
        gen_huge_ident(65_536)
    }),
    src(Value(42), "huge_string_literal_8mb", "lexer", || {
        gen_huge_string_literal(8 * 1024 * 1024)
    }),
    src(Value(42), "utf8_emoji_literal_1mb", "lexer", || {
        gen_utf8_emoji_literal(250_000)
    }),
    // --- Runtime stack & heap OOM ---
    src(
        STACK,
        "runtime_stack_overflow_vm_jit",
        "runtime",
        gen_stack_overflow,
    ),
    src(STACK, "runtime_fat_frame_stack_overflow", "runtime", || {
        gen_fat_frame_stack_overflow(128)
    }),
    src(STACK, "runtime_mega_frame_1024_overflow", "runtime", || {
        gen_fat_frame_stack_overflow(1024)
    }),
    src(
        ARRAY,
        "runtime_huge_array_oom",
        "runtime",
        gen_huge_array_oom,
    ),
    CaseSpec {
        name: "runtime_heap_oom_loop",
        category: "runtime",
        kind: CaseKind::Source {
            expected: HEAP,
            build: gen_heap_oom_loop,
            max_heap_bytes: TIGHT_HEAP,
            watchdog_ms: None,
        },
    },
];

fn gen_scalar_params(n: usize) -> String {
    let mut s = String::with_capacity(n * 28);
    s.push_str("fn callee(");
    for i in 0..n {
        if i > 0 {
            s.push_str(", ");
        }
        let _ = write!(s, "p{i}: i64");
    }
    s.push_str(") -> i64 {\n    p0 + p");
    let _ = write!(s, "{}\n}}\n\npub fn main() -> i64 {{\n    callee(", n - 1);
    for i in 0..n {
        if i > 0 {
            s.push_str(", ");
        }
        let _ = write!(s, "{i}i64");
    }
    s.push_str(")\n}\n");
    s
}

fn gen_ref_params(n: usize) -> String {
    let mut s = String::with_capacity(n * 40);
    s.push_str("struct Boxed { val v: i64 }\nfn callee(");
    for i in 0..n {
        if i > 0 {
            s.push_str(", ");
        }
        let _ = write!(s, "p{i}: Boxed");
    }
    s.push_str(") -> i64 {\n    p0.v + p");
    let _ = write!(s, "{}.v\n}}\n\npub fn main() -> i64 {{\n    callee(", n - 1);
    for i in 0..n {
        if i > 0 {
            s.push_str(", ");
        }
        let _ = write!(s, "Boxed {{ v: {i}i64 }}");
    }
    s.push_str(")\n}\n");
    s
}

fn gen_many_locals(n: usize) -> String {
    let mut s = String::with_capacity(n * 32);
    s.push_str("pub fn main() -> i64 {\n");
    for i in 0..n {
        let _ = writeln!(s, "    var v{i} = {i}i64;");
    }
    s.push_str("    var acc = 0i64;\n");
    for i in 0..n {
        let _ = writeln!(s, "    acc += v{i};");
    }
    s.push_str("    acc\n}\n");
    s
}

fn gen_huge_body(stmts: usize) -> String {
    let mut s = String::with_capacity(stmts * 24);
    s.push_str("pub fn main() -> i64 {\n    var x = 1i64;\n");
    for i in 0..stmts {
        let _ = writeln!(s, "    x += {}i64;", (i % 7) + 1);
    }
    s.push_str("    x\n}\n");
    s
}

fn gen_long_jump(stmts: usize) -> String {
    let mut s = String::with_capacity(stmts * 24 + 256);
    s.push_str("use core::cmp::PartialOrd;\npub fn main() -> i64 {\n    var x = 0i64;\n    var c = 0i64;\n    while c < 2i64 {\n        if c == 1i64 {\n");
    for i in 0..stmts {
        let _ = writeln!(s, "            x += {}i64;", (i % 5) + 1);
    }
    s.push_str("        }\n        c += 1i64;\n    }\n    x\n}\n");
    s
}

fn gen_huge_match(arms: usize) -> String {
    let mut s = String::with_capacity(arms * 30 + 128);
    s.push_str("pub fn main() -> i64 {\n    val k = ");
    let _ = writeln!(s, "{}i64;", arms - 1);
    s.push_str("    match k {\n");
    for i in 0..arms {
        let _ = writeln!(s, "        {i}i64 => {}i64,", i * 3 + 1);
    }
    s.push_str("        _ => -1i64,\n    }\n}\n");
    s
}

fn gen_huge_array_literal(len: usize) -> String {
    let mut s = String::with_capacity(len * 10 + 128);
    s.push_str("pub fn main() -> i64 {\n    val a = [");
    for i in 0..len {
        if i > 0 {
            s.push_str(", ");
        }
        let _ = write!(s, "{i}i64");
    }
    let _ = write!(s, "];\n    a[0] + a[{}]\n}}\n", len - 1);
    s
}

fn gen_deep_call_chain(depth: usize) -> String {
    let mut s = String::with_capacity(depth * 48 + 128);
    s.push_str("fn f0(x: i64) -> i64 { x + 1i64 }\n");
    for i in 1..depth {
        let _ = writeln!(s, "fn f{i}(x: i64) -> i64 {{ f{}(x + 1i64) }}", i - 1);
    }
    let _ = writeln!(s, "pub fn main() -> i64 {{ f{}(0i64) }}", depth - 1);
    s
}

fn gen_diamond_cfg(levels: usize) -> String {
    let mut s = String::with_capacity(levels * 80 + 128);
    s.push_str("pub fn main() -> i64 {\n    var x = 1i64;\n    var y = 0i64;\n");
    for i in 0..levels {
        let _ = writeln!(
            s,
            "    if (x + {i}i64) % 2i64 == 0i64 {{ y += 1i64; x += 3i64; }} else {{ y += 2i64; x += 5i64; }}"
        );
    }
    s.push_str("    x + y\n}\n");
    s
}

fn gen_huge_struct(fields: usize, is_value: bool) -> String {
    let mut s = String::with_capacity(fields * 48 + 256);
    if is_value {
        s.push_str("value struct Big {\n");
    } else {
        s.push_str("struct Big {\n");
    }
    for i in 0..fields {
        let comma = if i + 1 < fields { "," } else { "" };
        let _ = writeln!(s, "    val f{i}: i64{comma}");
    }
    s.push_str("}\n\nfn read_big(b: Big) -> i64 {\n    b.f0 + b.f");
    let _ = write!(
        s,
        "{}\n}}\n\npub fn main() -> i64 {{\n    val b = Big {{\n",
        fields - 1
    );
    for i in 0..fields {
        let comma = if i + 1 < fields { "," } else { "" };
        let _ = writeln!(s, "        f{i}: {i}i64{comma}");
    }
    s.push_str("    };\n    read_big(b)\n}\n");
    s
}

fn gen_value_struct_exp_bomb(levels: usize) -> String {
    let mut s = String::new();
    s.push_str("value struct V0 { val a: i64, val b: i64 }\n");
    for i in 1..=levels {
        let _ = writeln!(
            s,
            "value struct V{i} {{ val l: V{}, val r: V{} }}",
            i - 1,
            i - 1
        );
    }
    s.push_str("fn make0() -> V0 { V0 { a: 1i64, b: 2i64 } }\n");
    for i in 1..=levels {
        let _ = writeln!(
            s,
            "fn make{i}() -> V{i} {{ val x = make{}(); V{i} {{ l: x, r: x }} }}",
            i - 1
        );
    }
    let _ = writeln!(
        s,
        "fn touch(v: V{levels}) -> i64 {{ 42i64 }}\npub fn main() -> i64 {{ val v = make{levels}(); touch(v) }}"
    );
    s
}

fn gen_recursive_value_struct() -> String {
    "value struct Loop {\n    val next: Loop\n}\n\npub fn main() -> i64 {\n    42i64\n}\n"
        .to_owned()
}

fn gen_huge_enum(variants: usize) -> String {
    let mut s = String::with_capacity(variants * 32 + 256);
    s.push_str("enum BigEnum {\n");
    for i in 0..variants {
        let comma = if i + 1 < variants { "," } else { "" };
        let _ = writeln!(s, "    V{i}(i64){comma}");
    }
    s.push_str("}\n\npub fn main() -> i64 {\n    val e = BigEnum::V");
    let _ = writeln!(s, "{}(42i64);", variants - 1);
    s.push_str("    match e {\n        BigEnum::V");
    let _ = writeln!(s, "{}(x) => x,", variants - 1);
    s.push_str("        _ => 0i64,\n    }\n}\n");
    s
}

fn gen_huge_tuple(arity: usize) -> String {
    let mut s = String::with_capacity(arity * 16 + 128);
    s.push_str("pub fn main() -> i64 {\n    val t = (");
    for i in 0..arity {
        if i > 0 {
            s.push_str(", ");
        }
        let _ = write!(s, "{i}i64");
    }
    let _ = write!(s, ");\n    t[0] + t[{}]\n}}\n", arity - 1);
    s
}

fn gen_closure_captures(n: usize) -> String {
    let mut s = String::with_capacity(n * 32 + 128);
    s.push_str("pub fn main() -> i64 {\n");
    for i in 0..n {
        let _ = writeln!(s, "    val c{i} = {i}i64;");
    }
    s.push_str("    val f = || {\n        var acc = 0i64;\n");
    for i in 0..n {
        let _ = writeln!(s, "        acc += c{i};");
    }
    s.push_str("        acc\n    };\n    f()\n}\n");
    s
}

fn gen_closure_ref_captures(n: usize) -> String {
    let mut s = String::with_capacity(n * 48 + 160);
    s.push_str("struct Cell { val v: i64 }\npub fn main() -> i64 {\n");
    for i in 0..n {
        let _ = writeln!(s, "    val c{i} = Cell {{ v: {i}i64 }};");
    }
    s.push_str("    val f = || {\n        var acc = 0i64;\n");
    for i in 0..n {
        let _ = writeln!(s, "        acc += c{i}.v;");
    }
    s.push_str("        acc\n    };\n    f()\n}\n");
    s
}

fn gen_type_alias_bomb(levels: usize) -> String {
    let mut s = String::new();
    s.push_str("type T0 = (i64, i64);\n");
    for i in 1..=levels {
        let _ = writeln!(s, "type T{i} = (T{}, T{});", i - 1, i - 1);
    }
    let _ = writeln!(
        s,
        "fn consume(x: T{levels}) -> i64 {{ 1i64 }}\npub fn main() -> i64 {{ 42i64 }}"
    );
    s
}

fn gen_cyclic_type_alias() -> String {
    "type A = B;\ntype B = A;\nfn f(x: A) -> i64 { 1i64 }\npub fn main() -> i64 { 42i64 }\n"
        .to_owned()
}

fn gen_cyclic_trait_hierarchy() -> String {
    "trait A: B { fn a(self) -> i64; }\ntrait B: A { fn b(self) -> i64; }\npub fn main() -> i64 { 42i64 }\n"
        .to_owned()
}

fn gen_generic_mono_bomb() -> String {
    r#"use core::cmp::PartialOrd;

fn explode<T>(n: i64, x: T) -> i64 {
    if n <= 0i64 {
        return 1i64;
    }
    explode::<(T, T)>(n - 1i64, (x, x))
}

pub fn main() -> i64 {
    explode::<i64>(20i64, 1i64)
}
"#
    .to_owned()
}

fn gen_deep_nesting(depth: usize) -> String {
    let mut s = String::new();
    s.push_str("pub fn main() -> i64 {\n    val x = ");
    for _ in 0..depth {
        s.push('(');
    }
    s.push_str("1i64");
    for _ in 0..depth {
        s.push_str(" + 1i64)");
    }
    s.push_str(";\n    x\n}\n");
    s
}

fn gen_long_add_chain(terms: usize) -> String {
    let mut s = String::with_capacity(terms * 8 + 64);
    s.push_str("pub fn main() -> i64 {\n    1i64");
    for _ in 0..terms {
        s.push_str(" + 1i64");
    }
    s.push_str("\n}\n");
    s
}

fn gen_huge_ident(len: usize) -> String {
    let mut ident = String::with_capacity(len);
    ident.push('a');
    for _ in 1..len {
        ident.push('x');
    }
    format!("pub fn main() -> i64 {{\n    val {ident} = 42i64;\n    {ident}\n}}\n")
}

fn gen_huge_string_literal(bytes: usize) -> String {
    let mut s = String::with_capacity(bytes + 128);
    s.push_str("pub fn main() -> i64 {\n    val s = \"");
    for _ in 0..bytes {
        s.push('a');
    }
    s.push_str("\";\n    if s == \"\" { 0i64 } else { 42i64 }\n}\n");
    s
}

fn gen_utf8_emoji_literal(count: usize) -> String {
    let mut s = String::with_capacity(count * 4 + 128);
    s.push_str("pub fn main() -> i64 {\n    val s = \"");
    for _ in 0..count {
        s.push('🔥');
    }
    s.push_str("\";\n    if s == \"\" { 0i64 } else { 42i64 }\n}\n");
    s
}

fn gen_stack_overflow() -> String {
    "fn boom(n: i64) -> i64 {\n    1i64 + boom(n + 1i64)\n}\n\npub fn main() -> i64 {\n    boom(0i64)\n}\n"
        .to_owned()
}

fn gen_fat_frame_stack_overflow(locals: usize) -> String {
    let mut s = String::with_capacity(locals * 48 + 256);
    s.push_str("fn fat_boom(n: i64) -> i64 {\n");
    for i in 0..locals {
        let _ = writeln!(s, "    val x{i} = n + {i}i64;");
    }
    s.push_str("    var acc = fat_boom(n + 1i64);\n");
    for i in 0..locals {
        let _ = writeln!(s, "    acc += x{i};");
    }
    s.push_str("    acc\n}\n\npub fn main() -> i64 {\n    fat_boom(0i64)\n}\n");
    s
}

fn gen_huge_array_oom() -> String {
    "pub fn main() -> i64 {\n    var n = 1000000000000u64;\n    val a: [i64] = [0i64; n];\n    a[0]\n}\n"
        .to_owned()
}

fn gen_heap_oom_loop() -> String {
    r#"use core::cmp::PartialOrd;

enum Chain {
    Nil,
    Cons([i64], Chain)
}

pub fn main() -> i64 {
    var head = Chain::Nil;
    var i = 0i64;
    while i < 10000i64 {
        val buf: [i64] = [i; 16384u64];
        head = Chain::Cons(buf, head);
        i += 1i64;
    }
    i
}
"#
    .to_owned()
}
