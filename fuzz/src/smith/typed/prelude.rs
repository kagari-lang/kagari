//! Shared prelude definitions for `KagariSmith v2` generated programs.

pub const PRELUDE: &str = r#"use alloc::buffer::Buffer;
use alloc::string::String;
use core::cmp::{PartialEq, PartialOrd};
use core::option::{None, Option, Some};
use core::result::{Err, Ok, Result};
use std::collections::{HashMap, HashSet, Vec};

mod sub {
    pub struct Cell {
        pub var v: i32,
    }

    pub trait Accum {
        fn accum(self, delta: i32) -> i32;
    }

    impl Accum for Cell {
        fn accum(self, delta: i32) -> i32 {
            self.v = self.v.wrapping_add(delta);
            self.v
        }
    }

    pub fn cross_fold<T>(x: T, a: i32, b: i32) -> (T, i32) {
        (x, a.wrapping_add(b))
    }
}

use crate::sub::{Accum, Cell, cross_fold};

static var TRACE: i64 = 0i64;
static var FUEL: i32 = 48;

pub fn trace() -> i64 { TRACE }

fn rec(tag: i64, v: i32) -> i32 {
    TRACE = ((TRACE & 0x00ff_ffff_ffffi64) * 131i64 + tag + ((v as i64) & 0x3fi64)) & 0x7fff_ffff_ffff_ffffi64;
    v
}

fn rec64(tag: i64, v: i64) -> i64 {
    TRACE = ((TRACE & 0x00ff_ffff_ffffi64) * 131i64 + tag + (v & 0x3fi64)) & 0x7fff_ffff_ffff_ffffi64;
    v
}

fn rec_b(tag: i64, b: bool) -> bool {
    val k = if b { 1i64 } else { 0i64 };
    TRACE = ((TRACE & 0x00ff_ffff_ffffi64) * 131i64 + tag + k) & 0x7fff_ffff_ffff_ffffi64;
    b
}

struct Pair {
    var a: i32,
    var b: i32,
}

struct Wrap<T> {
    val item: T,
    var tag: i32,
}

enum Choice {
    Empty,
    Val(i32),
    Boxed(Pair, i32),
    Opt(Option<i32>),
}

trait Stepper {
    fn step(self, x: i32) -> i32;
}

struct AddStep {
    val delta: i32,
}

impl Stepper for AddStep {
    fn step(self, x: i32) -> i32 {
        rec(201i64, x + self.delta)
    }
}

struct AliasStep {
    val cell: Pair,
}

impl Stepper for AliasStep {
    fn step(self, x: i32) -> i32 {
        self.cell.a = self.cell.a + 1;
        rec(202i64, self.cell.a + self.cell.b + x)
    }
}

fn wrap_id<T>(x: T, t: i32) -> (Wrap<T>, i32) {
    val w = Wrap<T> { item: x, tag: t };
    (w, rec(203i64, t))
}

fn opt_chain(flag: bool, x: i32) -> Option<i32> {
    val first = if flag { Some(rec(204i64, x)) } else { None };
    val got = first?;
    Some(rec(205i64, got + 1))
}

fn res_chain(flag: bool, x: i32, err_code: i32) -> Result<i32, i32> {
    val first = if flag { Ok(rec(206i64, x)) } else { Err(rec(207i64, err_code)) };
    val got = first?;
    Ok(rec(208i64, got + 2))
}

fn alias_call(p: Pair, q: Pair, k: i32) -> i32 {
    p.a = rec(209i64, p.a + 1);
    rec(210i64, q.a + q.b + k)
}

fn apply_closure(x: i32, f: fn(i32) -> i32) -> i32 {
    f(rec(211i64, x))
}

fn rec_sum(n: i32, acc: i32) -> i32 {
    if n <= 0 || FUEL <= 0 {
        acc
    } else {
        FUEL = FUEL - 1;
        rec_sum(n - 1, rec(212i64, acc + n))
    }
}

fn vec_fold(v: Vec<i32>) -> i32 {
    var acc: i32 = 0;
    for item in v {
        acc = acc.wrapping_add(item);
    };
    acc
}

fn early_exit_kernel(limit: i32, p: Pair, ch: Choice) -> i32 {
    var i = 0;
    var acc = p.a;
    while i < 6 && FUEL > 0 {
        FUEL = FUEL - 1;
        i += 1;
        val step = match ch {
            Choice::Empty => {
                if i == limit {
                    return rec(214i64, acc + i);
                };
                1
            },
            Choice::Val(v) => {
                if i == limit {
                    return rec(215i64, acc.wrapping_add(v));
                };
                v & 7
            },
            Choice::Boxed(cell, k) => {
                cell.b = cell.b.wrapping_add(1);
                if i == limit {
                    return rec(216i64, cell.a.wrapping_add(cell.b).wrapping_add(k));
                };
                k & 7
            },
            Choice::Opt(Some(v)) => v & 7,
            Choice::Opt(None) => 2,
        };
        acc = acc.wrapping_add(step);
    }
    rec(217i64, acc)
}

fn spill_kernel(seed: i32, p0: Pair, p1: Pair, arr: [i32], s0: String, st: Stepper) -> i32 {
    val a0 = seed.wrapping_add(1);
    val a1 = seed.wrapping_sub(2);
    val a2 = seed.wrapping_mul(3);
    val a3 = (seed as i64) + 10i64;
    val a4 = (seed as i64) - 20i64;
    val a5 = (seed as i64) * 5i64;
    val f1 = (seed as f64) + 0.5f64;
    val f2 = (seed as f64) - 1.25f64;
    val q0 = Pair { a: a0, b: a1 };
    val q1 = Pair { a: a2, b: p0.a };
    val q2 = Pair { a: p1.b, b: a0.wrapping_add(a2) };
    val c0 = Choice::Boxed(q0, a1);
    val c1 = Choice::Val(a2);
    val b0: Buffer<i32> = Buffer::new(2u64);
    b0.write(0u64, a0);
    b0.write(1u64, a1);
    val sub0 = Cell { v: a2 };
    val s1: String = "{s0}:{a0}";
    val v0: Vec<i32> = Vec::from([a0, a1, a2]);
    val m0: HashMap<i32, Pair> = HashMap::new();
    m0.insert(1, q1);
    m0.insert(2, q2);
    val (g0_w, g0_k) = wrap_id::<Pair>(q0, a1);
    val (g1_p, g1_k) = cross_fold::<Pair>(q1, a0, a2);
    val mid = rec(220i64, alias_call(q0, q1, st.step(a0 & 15)));
    val sub_acc = sub0.accum(mid & 15);
    v0.push(sub_acc);
    val m_hit = if val Some(found) = m0.get(1) {
        found.a.wrapping_add(found.b)
    } else {
        0
    };
    val c_val = match c0 {
        Choice::Boxed(cell, k) => cell.a.wrapping_add(cell.b).wrapping_add(k),
        Choice::Val(v) => v,
        Choice::Opt(Some(v)) => v,
        Choice::Opt(None) => 1,
        Choice::Empty => 0,
    };
    val c1_val = match c1 {
        Choice::Val(v) => v,
        Choice::Empty => 0,
        Choice::Boxed(_, k) => k,
        Choice::Opt(_) => 1,
    };
    val scalar_mix = a0
        .wrapping_add(a1)
        .wrapping_add(a2)
        .wrapping_add((a3 + a4 + a5) as i32)
        .wrapping_add((f1 + f2) as i32)
        .wrapping_add(b0.read(0u64))
        .wrapping_add(b0.read(1u64));
    val heap_mix = q0.a
        .wrapping_add(q1.b)
        .wrapping_add(q2.a)
        .wrapping_add(p0.a)
        .wrapping_add(p1.b)
        .wrapping_add(arr[0u64])
        .wrapping_add(s1.len() as i32)
        .wrapping_add(v0.len() as i32)
        .wrapping_add(m_hit)
        .wrapping_add(g0_w.tag)
        .wrapping_add(g0_k)
        .wrapping_add(g1_p.a)
        .wrapping_add(g1_k)
        .wrapping_add(c_val)
        .wrapping_add(c1_val)
        .wrapping_add(sub_acc);
    rec(221i64, scalar_mix.wrapping_add(heap_mix))
}

"#;
