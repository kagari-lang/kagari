//! Type-directed random Kagari program generator (`KagariSmith v2`).
//!
//! Synthesizes statically valid, fuel-bounded programs combining scalars,
//! checked arithmetic boundaries, shared mutable struct aliases, arrays,
//! `Buffer`, payload enums, `Option`/`Result` `?` propagation, closures,
//! generics, `trait` dynamic dispatch, `String` operations, loops, and
//! ordered side-effect `TRACE` probes for VM vs. JIT differential testing.

mod prelude;

use std::fmt::Write as _;

use arbitrary::Unstructured;

use self::prelude::PRELUDE;
use super::{Case, Expected};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ty {
    I32,
    I64,
    U64,
    F64,
    Bool,
}

impl Ty {
    fn as_str(self) -> &'static str {
        match self {
            Self::I32 => "i32",
            Self::I64 => "i64",
            Self::U64 => "u64",
            Self::F64 => "f64",
            Self::Bool => "bool",
        }
    }
}

#[derive(Clone)]
struct Local {
    name: String,
    ty: Ty,
    mutable: bool,
}

struct Gen<'a> {
    input: Unstructured<'a>,
    locals: Vec<Local>,
    next_id: u32,
    next_tag: i64,
    in_loop: bool,
}

impl<'a> Gen<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            input: Unstructured::new(data),
            locals: Vec::new(),
            next_id: 0,
            next_tag: 1,
            in_loop: false,
        }
    }

    fn fresh(&mut self, prefix: &str) -> String {
        let id = self.next_id;
        self.next_id += 1;
        format!("{prefix}{id}")
    }

    fn tag(&mut self) -> i64 {
        let t = self.next_tag;
        self.next_tag = (self.next_tag % 250) + 1;
        t
    }

    fn choose_usize(&mut self, max_inclusive: usize) -> usize {
        self.input.int_in_range(0..=max_inclusive).unwrap_or(0)
    }

    fn choose_bool(&mut self) -> bool {
        self.input.arbitrary::<bool>().unwrap_or(false)
    }

    fn pick_local(&mut self, ty: Ty) -> Option<String> {
        let matching: Vec<usize> = self
            .locals
            .iter()
            .enumerate()
            .filter(|(_, l)| l.ty == ty)
            .map(|(i, _)| i)
            .collect();
        if matching.is_empty() {
            return None;
        }
        let idx = matching[self.choose_usize(matching.len() - 1)];
        Some(self.locals[idx].name.clone())
    }

    fn pick_mut_local(&mut self) -> Option<(String, Ty)> {
        let matching: Vec<usize> = self
            .locals
            .iter()
            .enumerate()
            .filter(|(_, l)| l.mutable)
            .map(|(i, _)| i)
            .collect();
        if matching.is_empty() {
            return None;
        }
        let idx = matching[self.choose_usize(matching.len() - 1)];
        Some((self.locals[idx].name.clone(), self.locals[idx].ty))
    }

    fn gen_i32_lit(&mut self) -> String {
        match self.choose_usize(15) {
            0 => "0".to_owned(),
            1 => "1".to_owned(),
            2 => "-1".to_owned(),
            3 => "2147483647".to_owned(),
            4 => "(-2147483647 - 1)".to_owned(),
            _ => {
                let v = self.input.int_in_range(-48..=48).unwrap_or(3);
                if v < 0 {
                    format!("({v})")
                } else {
                    v.to_string()
                }
            }
        }
    }

    fn gen_i64_lit(&mut self) -> String {
        match self.choose_usize(11) {
            0 => "0i64".to_owned(),
            1 => "1i64".to_owned(),
            2 => "(-1i64)".to_owned(),
            3 => "9223372036854775807i64".to_owned(),
            _ => {
                let v = self.input.int_in_range(-64i64..=64i64).unwrap_or(5);
                if v < 0 {
                    format!("({v}i64)")
                } else {
                    format!("{v}i64")
                }
            }
        }
    }

    fn gen_u64_lit(&mut self) -> String {
        match self.choose_usize(9) {
            0 => "0u64".to_owned(),
            1 => "1u64".to_owned(),
            2 => "18446744073709551615u64".to_owned(),
            _ => {
                let v = self.input.int_in_range(0u64..=64u64).unwrap_or(2);
                format!("{v}u64")
            }
        }
    }

    fn gen_f64_lit(&mut self) -> String {
        const VALS: [&str; 8] = [
            "0.0f64",
            "(-0.0f64)",
            "1.0f64",
            "(-1.5f64)",
            "2.5f64",
            "0.25f64",
            "4.0f64",
            "(-8.0f64)",
        ];
        VALS[self.choose_usize(VALS.len() - 1)].to_owned()
    }

    fn gen_expr(&mut self, ty: Ty, depth: u8) -> String {
        if depth == 0 {
            if self.choose_bool()
                && let Some(name) = self.pick_local(ty)
            {
                return name;
            }
            return match ty {
                Ty::I32 => self.gen_i32_lit(),
                Ty::I64 => self.gen_i64_lit(),
                Ty::U64 => self.gen_u64_lit(),
                Ty::F64 => self.gen_f64_lit(),
                Ty::Bool => self.choose_bool().to_string(),
            };
        }

        match ty {
            Ty::I32 => self.gen_i32_expr(depth),
            Ty::I64 => self.gen_i64_expr(depth),
            Ty::U64 => self.gen_u64_expr(depth),
            Ty::F64 => self.gen_f64_expr(depth),
            Ty::Bool => self.gen_bool_expr(depth),
        }
    }

    fn gen_i32_expr(&mut self, depth: u8) -> String {
        match self.choose_usize(20) {
            0 => self
                .pick_local(Ty::I32)
                .unwrap_or_else(|| self.gen_i32_lit()),
            1 => self.gen_i32_lit(),
            2 | 3 => {
                let l = self.gen_expr(Ty::I32, depth - 1);
                let r = self.gen_expr(Ty::I32, depth - 1);
                let op = ["+", "-", "*", "&", "|", "^"][self.choose_usize(5)];
                format!("({l} {op} {r})")
            }
            4 => {
                let l = self.gen_expr(Ty::I32, depth - 1);
                let r = if self.choose_usize(7) == 0 {
                    // Occasional zero/edge divisor to verify exact trap parity.
                    self.gen_expr(Ty::I32, 0)
                } else {
                    let d = self.input.int_in_range(1..=9).unwrap_or(2);
                    if self.choose_bool() {
                        format!("(-{d})")
                    } else {
                        d.to_string()
                    }
                };
                let op = if self.choose_bool() { "/" } else { "%" };
                format!("({l} {op} {r})")
            }
            5 => {
                let l = self.gen_expr(Ty::I32, depth - 1);
                let shift = self.input.int_in_range(0..=5).unwrap_or(1);
                let op = if self.choose_bool() { "<<" } else { ">>" };
                format!("({l} {op} {shift})")
            }
            6 => {
                let inner = self.gen_expr(Ty::I32, depth - 1);
                format!("(-({inner}))")
            }
            7 => {
                let c = self.gen_expr(Ty::Bool, depth - 1);
                let t = self.gen_expr(Ty::I32, depth - 1);
                let e = self.gen_expr(Ty::I32, depth - 1);
                format!("(if {c} {{ {t} }} else {{ {e} }})")
            }
            8 => {
                let tag = self.tag();
                let inner = self.gen_expr(Ty::I32, depth - 1);
                format!("rec({tag}i64, {inner})")
            }
            9 => {
                // Shared mutable struct field read through either alias.
                let cell = if self.choose_bool() { "p0" } else { "p1" };
                let field = if self.choose_bool() { "a" } else { "b" };
                format!("{cell}.{field}")
            }
            10 => {
                // Array read (mostly in-bounds 0..=3, occasional index 4 OOB trap test).
                let idx = if self.choose_usize(9) == 0 {
                    4u64
                } else {
                    self.choose_usize(3) as u64
                };
                format!("arr[{idx}u64]")
            }
            11 => {
                // Aliased pair call + left-to-right argument side effects.
                let a = if self.choose_bool() { "p0" } else { "p1" };
                let b = if self.choose_bool() { "p1" } else { "p0" };
                let k = self.gen_expr(Ty::I32, depth - 1);
                format!("alias_call({a}, {b}, {k})")
            }
            12 => {
                // Option / Result `?` helper call.
                let flag = self.gen_expr(Ty::Bool, depth - 1);
                let v = self.gen_expr(Ty::I32, depth - 1);
                if self.choose_bool() {
                    format!("match opt_chain({flag}, {v}) {{ Some(x) => x, None => p0.a }}")
                } else {
                    let err_v = self.input.int_in_range(-10..=10).unwrap_or(-3);
                    format!("match res_chain({flag}, {v}, {err_v}) {{ Ok(x) => x, Err(e) => e }}")
                }
            }
            13 => {
                // Trait dynamic dispatch!
                let v = self.gen_expr(Ty::I32, depth - 1);
                format!("stepper.step({v})")
            }
            14 => {
                // Fuel-guarded recursion!
                let n = self.input.int_in_range(0..=6).unwrap_or(3);
                let acc = self.gen_expr(Ty::I32, depth - 1);
                format!("rec_sum({n}, {acc})")
            }
            15 => {
                // Buffer read or String methods/interpolation!
                match self.choose_usize(3) {
                    0 => {
                        let slot = self.choose_usize(1) as u64;
                        format!("buf.read({slot}u64)")
                    }
                    1 => "(txt.char_count() as i32)".to_owned(),
                    2 => "(txt.to_ascii_uppercase().len() as i32)".to_owned(),
                    _ => "(\"kagari\".slice(1u64, 4u64).len() as i32)".to_owned(),
                }
            }
            16 => {
                // `core::num` checked/wrapping/saturating/rotate methods!
                let l = self.gen_expr(Ty::I32, depth - 1);
                let r = self.gen_expr(Ty::I32, depth - 1);
                match self.choose_usize(3) {
                    0 => format!("({l}).wrapping_add({r})"),
                    1 => format!("({l}).saturating_sub({r})"),
                    2 => {
                        let shift = self.input.int_in_range(0u32..=31u32).unwrap_or(3);
                        format!("({l}).rotate_left({shift}u32)")
                    }
                    _ => format!("match ({l}).checked_add({r}) {{ Some(v) => v, None => p0.a }}"),
                }
            }
            17 => {
                // High register pressure + GC safepoint spill kernel!
                let seed = self.gen_expr(Ty::I32, depth - 1);
                format!("spill_kernel({seed}, p0, p1, arr, txt, stepper)")
            }
            18 => {
                // Early return from nested loop/match with live heap objects!
                let limit = self.input.int_in_range(1..=6).unwrap_or(3);
                format!("early_exit_kernel({limit}, p0, ch)")
            }
            _ => {
                // Collection lengths, object-array element, or cross-module trait call!
                match self.choose_usize(3) {
                    0 => "(vec.len() as i32)".to_owned(),
                    1 => "(map.len() as i32)".to_owned(),
                    2 => {
                        let idx = self.choose_usize(2) as u64;
                        format!("pairs[{idx}u64].a")
                    }
                    _ => {
                        let delta = self.input.int_in_range(-7..=7).unwrap_or(2);
                        format!("accum.accum({delta})")
                    }
                }
            }
        }
    }

    fn gen_i64_expr(&mut self, depth: u8) -> String {
        match self.choose_usize(6) {
            0 => self
                .pick_local(Ty::I64)
                .unwrap_or_else(|| self.gen_i64_lit()),
            1 => {
                let l = self.gen_expr(Ty::I64, depth - 1);
                let r = self.gen_expr(Ty::I64, depth - 1);
                let op = ["+", "-", "*", "&", "|", "^"][self.choose_usize(5)];
                format!("({l} {op} {r})")
            }
            2 => {
                let v = self.gen_expr(Ty::I32, depth - 1);
                format!("({v} as i64)")
            }
            3 => {
                let tag = self.tag();
                let v = self.gen_expr(Ty::I64, depth - 1);
                format!("rec64({tag}i64, {v})")
            }
            4 => {
                let c = self.gen_expr(Ty::Bool, depth - 1);
                let t = self.gen_expr(Ty::I64, depth - 1);
                let e = self.gen_expr(Ty::I64, depth - 1);
                format!("(if {c} {{ {t} }} else {{ {e} }})")
            }
            _ => self.gen_i64_lit(),
        }
    }

    fn gen_u64_expr(&mut self, depth: u8) -> String {
        match self.choose_usize(5) {
            0 => self
                .pick_local(Ty::U64)
                .unwrap_or_else(|| self.gen_u64_lit()),
            1 => {
                let l = self.gen_expr(Ty::U64, depth - 1);
                let r = self.gen_expr(Ty::U64, depth - 1);
                let op = ["+", "-", "&", "|", "^"][self.choose_usize(4)];
                format!("({l} {op} {r})")
            }
            2 => "txt.len()".to_owned(),
            3 => {
                let c = self.gen_expr(Ty::Bool, depth - 1);
                let t = self.gen_expr(Ty::U64, depth - 1);
                let e = self.gen_expr(Ty::U64, depth - 1);
                format!("(if {c} {{ {t} }} else {{ {e} }})")
            }
            _ => self.gen_u64_lit(),
        }
    }

    fn gen_f64_expr(&mut self, depth: u8) -> String {
        match self.choose_usize(5) {
            0 => self
                .pick_local(Ty::F64)
                .unwrap_or_else(|| self.gen_f64_lit()),
            1 => {
                let l = self.gen_expr(Ty::F64, depth - 1);
                let r = self.gen_expr(Ty::F64, depth - 1);
                let op = ["+", "-", "*"][self.choose_usize(2)];
                format!("({l} {op} {r})")
            }
            2 => {
                let l = self.gen_expr(Ty::F64, depth - 1);
                let div = ["2.0f64", "(-2.0f64)", "4.0f64", "0.5f64"][self.choose_usize(3)];
                format!("({l} / {div})")
            }
            3 => {
                let c = self.gen_expr(Ty::Bool, depth - 1);
                let t = self.gen_expr(Ty::F64, depth - 1);
                let e = self.gen_expr(Ty::F64, depth - 1);
                format!("(if {c} {{ {t} }} else {{ {e} }})")
            }
            _ => self.gen_f64_lit(),
        }
    }

    fn gen_bool_expr(&mut self, depth: u8) -> String {
        match self.choose_usize(10) {
            0 => self
                .pick_local(Ty::Bool)
                .unwrap_or_else(|| self.choose_bool().to_string()),
            1 => {
                let l = self.gen_expr(Ty::I32, depth - 1);
                let r = self.gen_expr(Ty::I32, depth - 1);
                let op = ["==", "!=", "<", "<=", ">", ">="][self.choose_usize(5)];
                format!("({l} {op} {r})")
            }
            2 => {
                let l = self.gen_expr(Ty::F64, depth - 1);
                let r = self.gen_expr(Ty::F64, depth - 1);
                let op = ["==", "!=", "<", "<=", ">", ">="][self.choose_usize(5)];
                format!("({l} {op} {r})")
            }
            3 => {
                // Short-circuit `&&` / `||` with traced side-effects!
                let l = self.gen_expr(Ty::Bool, depth - 1);
                let r = self.gen_expr(Ty::Bool, depth - 1);
                let op = if self.choose_bool() { "&&" } else { "||" };
                format!("({l} {op} {r})")
            }
            4 => {
                let inner = self.gen_expr(Ty::Bool, depth - 1);
                format!("(!({inner}))")
            }
            5 => {
                let tag = self.tag();
                let inner = self.gen_expr(Ty::Bool, depth - 1);
                format!("rec_b({tag}i64, {inner})")
            }
            6 => {
                // Reference identity `===` / `!==`!
                if self.choose_bool() {
                    "(p0 === p1)".to_owned()
                } else {
                    "(p0 !== p2)".to_owned()
                }
            }
            7 => {
                // String predicates!
                if self.choose_bool() {
                    "txt.contains(\"ka\")".to_owned()
                } else {
                    "txt.starts_with(\"λ\")".to_owned()
                }
            }
            8 => {
                // Collection membership queries!
                let k = self.input.int_in_range(0..=3).unwrap_or(1);
                if self.choose_bool() {
                    format!("set.contains({k})")
                } else {
                    format!("map.contains_key({k})")
                }
            }
            _ => "(txt == \"kagari\")".to_owned(),
        }
    }

    fn gen_stmt(&mut self, out: &mut String, indent: &str, depth: u8) {
        let choice = self.choose_usize(16);
        match choice {
            0 => {
                // Introduce new typed local (`val` or `var`).
                let ty = [Ty::I32, Ty::I64, Ty::U64, Ty::F64, Ty::Bool][self.choose_usize(4)];
                let mutable = self.choose_bool();
                let kw = if mutable { "var" } else { "val" };
                let expr = self.gen_expr(ty, depth.min(2));
                let name = self.fresh("v");
                let _ = writeln!(out, "{indent}{kw} {name}: {} = {expr};", ty.as_str());
                if self.locals.len() < 16 {
                    self.locals.push(Local { name, ty, mutable });
                }
            }
            1 => {
                // Mutate existing `var` local.
                if let Some((name, ty)) = self.pick_mut_local() {
                    let expr = self.gen_expr(ty, depth.min(2));
                    let _ = writeln!(out, "{indent}{name} = {expr};");
                }
            }
            2 => {
                // Mutate shared `Pair` field through alias `p0` or `p1`.
                let cell = if self.choose_bool() { "p0" } else { "p1" };
                let field = if self.choose_bool() { "a" } else { "b" };
                let rhs = self.gen_expr(Ty::I32, depth.min(2));
                let _ = writeln!(out, "{indent}{cell}.{field} = {rhs};");
            }
            3 => {
                // Left-to-right array element store with side-effecting index & RHS!
                let idx_tag = self.tag();
                let rhs_tag = self.tag();
                let idx_raw = self.choose_usize(3);
                let rhs = self.gen_expr(Ty::I32, depth.min(2));
                let _ = writeln!(
                    out,
                    "{indent}arr[rec({idx_tag}i64, {idx_raw}) as u64] = rec({rhs_tag}i64, {rhs});"
                );
            }
            4 => {
                // Buffer write + readback into `Pair`.
                let slot = self.choose_usize(1) as u64;
                let rhs = self.gen_expr(Ty::I32, depth.min(1));
                let _ = writeln!(out, "{indent}buf.write({slot}u64, {rhs});");
                let _ = writeln!(out, "{indent}p0.b = buf.read({slot}u64);");
            }
            5 if depth > 0 => {
                // Fuel-guarded `while` loop with optional `break` / `continue`!
                let cond = self.gen_expr(Ty::Bool, 1);
                let _ = writeln!(out, "{indent}while FUEL > 0 && {cond} {{");
                let _ = writeln!(out, "{indent}    FUEL = FUEL - 1;");
                let prev_loop = self.in_loop;
                self.in_loop = true;
                let saved_len = self.locals.len();
                let inner_indent = format!("{indent}    ");
                let count = self.input.int_in_range(1..=2).unwrap_or(1);
                for _ in 0..count {
                    self.gen_stmt(out, &inner_indent, depth - 1);
                }
                if self.choose_bool() {
                    let brk_cond = self.gen_expr(Ty::Bool, 1);
                    let kw = if self.choose_bool() {
                        "break"
                    } else {
                        "continue"
                    };
                    let _ = writeln!(out, "{inner_indent}if {brk_cond} {{ {kw}; }};");
                }
                self.locals.truncate(saved_len);
                self.in_loop = prev_loop;
                let _ = writeln!(out, "{indent}}};");
            }
            6 => {
                // Exhaustive `match` over payload `enum Choice` mutating shared `Pair`!
                let tag1 = self.tag();
                let tag2 = self.tag();
                let rhs = self.gen_expr(Ty::I32, 1);
                let _ = writeln!(out, "{indent}match ch {{");
                let _ = writeln!(
                    out,
                    "{indent}    Choice::Empty => {{ p0.a = rec({tag1}i64, {rhs}); }},"
                );
                let _ = writeln!(
                    out,
                    "{indent}    Choice::Val(x) => {{ p1.b = rec({tag2}i64, x + 1); }},"
                );
                let _ = writeln!(
                    out,
                    "{indent}    Choice::Boxed(cell, k) => {{ cell.a = rec({tag1}i64, cell.b + k); }},"
                );
                let _ = writeln!(
                    out,
                    "{indent}    Choice::Opt(Some(x)) => {{ p0.b = rec({tag2}i64, x); }},"
                );
                let _ = writeln!(
                    out,
                    "{indent}    Choice::Opt(None) => {{ p1.a = rec({tag1}i64, 7); }},"
                );
                let _ = writeln!(out, "{indent}}};");
            }
            7 => {
                // Closure capturing scalar + mutable `Pair` alias, mutated before invocation!
                let cap_expr = self.gen_expr(Ty::I32, 1);
                let arg_expr = self.gen_expr(Ty::I32, 1);
                let cl_name = self.fresh("cl");
                let cap_name = self.fresh("cap");
                let tag = self.tag();
                let _ = writeln!(out, "{indent}val {cap_name}: i32 = {cap_expr};");
                let _ = writeln!(
                    out,
                    "{indent}val {cl_name}: fn(i32) -> i32 = |x: i32| rec({tag}i64, p0.a + {cap_name} + x);"
                );
                let _ = writeln!(out, "{indent}p1.a = p1.a + 1;");
                let _ = writeln!(out, "{indent}p0.b = apply_closure({arg_expr}, {cl_name});");
            }
            8 => {
                // Generic instantiation + tuple destructuring!
                let t_expr = self.gen_expr(Ty::I32, 1);
                let w_name = self.fresh("w");
                let k_name = self.fresh("k");
                if self.choose_bool() {
                    let _ = writeln!(
                        out,
                        "{indent}val ({w_name}, {k_name}) = wrap_id::<Pair>(p0, {t_expr});"
                    );
                    let _ = writeln!(out, "{indent}{w_name}.item.b = {w_name}.item.a + {k_name};");
                } else {
                    let v_expr = self.gen_expr(Ty::I32, 1);
                    let _ = writeln!(
                        out,
                        "{indent}val ({w_name}, {k_name}) = wrap_id::<i32>({v_expr}, {t_expr});"
                    );
                    let _ = writeln!(out, "{indent}p0.a = {w_name}.item + {k_name};");
                }
            }
            9 => {
                // Rebind dynamic `Stepper` trait receiver and call through interface!
                let cond = self.gen_expr(Ty::Bool, 1);
                let delta = self.input.int_in_range(-12..=12).unwrap_or(3);
                let arg = self.gen_expr(Ty::I32, 1);
                let _ = writeln!(
                    out,
                    "{indent}stepper = if {cond} {{ AddStep {{ delta: {delta} }} }} else {{ AliasStep {{ cell: p1 }} }};"
                );
                let _ = writeln!(out, "{indent}p0.a = stepper.step({arg});");
            }
            10 => {
                // Rebuild `Choice` payload enum + `String` check!
                let cond = self.gen_expr(Ty::Bool, 1);
                let v = self.gen_expr(Ty::I32, 1);
                let _ = writeln!(
                    out,
                    "{indent}ch = if {cond} {{ Choice::Boxed(p1, {v}) }} else {{ Choice::Opt(opt_chain({cond}, {v})) }};"
                );
            }
            11 => {
                // Two-level nested closure capturing shared mutable alias + outer scalar!
                let cap_expr = self.gen_expr(Ty::I32, 1);
                let arg_expr = self.gen_expr(Ty::I32, 1);
                let outer = self.fresh("outer");
                let cap = self.fresh("ncap");
                let tag1 = self.tag();
                let tag2 = self.tag();
                let _ = writeln!(out, "{indent}val {cap}: i32 = {cap_expr};");
                let _ = writeln!(out, "{indent}val {outer}: fn(i32) -> i32 = |x: i32| {{");
                let _ = writeln!(
                    out,
                    "{indent}    val inner: fn(i32) -> i32 = |y: i32| rec({tag1}i64, p0.a.wrapping_add({cap}).wrapping_add(x).wrapping_add(y));"
                );
                let _ = writeln!(
                    out,
                    "{indent}    p1.b = rec({tag2}i64, p1.b.wrapping_add(1));"
                );
                let _ = writeln!(out, "{indent}    apply_closure(x.wrapping_add(1), inner)");
                let _ = writeln!(out, "{indent}}};");
                let _ = writeln!(out, "{indent}p1.a = p1.a.wrapping_add(1);");
                let _ = writeln!(out, "{indent}p0.b = apply_closure({arg_expr}, {outer});");
            }
            12 => {
                // `Vec<i32>` push / pop / `for ... in` fold into `Pair` + `TRACE`!
                let rhs = self.gen_expr(Ty::I32, 1);
                let acc = self.fresh("vacc");
                let tag = self.tag();
                let _ = writeln!(out, "{indent}vec.push({rhs});");
                let _ = writeln!(out, "{indent}var {acc}: i32 = vec_fold(vec);");
                if self.choose_bool() {
                    let _ = writeln!(
                        out,
                        "{indent}if val Some(popped) = vec.pop() {{ {acc} = {acc}.wrapping_add(popped); }};"
                    );
                }
                let _ = writeln!(out, "{indent}p0.a = rec({tag}i64, {acc});");
            }
            13 => {
                // `HashMap<i32, Pair>` + `if val` / `val ... else` + `HashSet<i32>`!
                let key = self.input.int_in_range(0..=3).unwrap_or(1);
                let delta = self.gen_expr(Ty::I32, 1);
                let tag = self.tag();
                let _ = writeln!(
                    out,
                    "{indent}map.insert({key}, if (p0 === p1) {{ p1 }} else {{ p2 }});"
                );
                let _ = writeln!(out, "{indent}set.insert({key});");
                let _ = writeln!(
                    out,
                    "{indent}if val Some(hit) = map.get({key}) {{ hit.a = rec({tag}i64, hit.a.wrapping_add({delta})); }};"
                );
            }
            14 => {
                // Cross-module `sub::Cell`, `sub::Accum` dynamic dispatch, `sub::cross_fold`, `[Pair]` & compound assignment!
                let delta = self.gen_expr(Ty::I32, 1);
                let idx = self.choose_usize(2) as u64;
                let cell_name = self.fresh("cf");
                let sum_name = self.fresh("cs");
                let tag = self.tag();
                let _ = writeln!(
                    out,
                    "{indent}val ({cell_name}, {sum_name}) = cross_fold::<Pair>(pairs[{idx}u64], {delta}, sub_cell.v);"
                );
                let _ = writeln!(
                    out,
                    "{indent}{cell_name}.b = rec({tag}i64, {cell_name}.b.wrapping_add(accum.accum({sum_name} & 15)));"
                );
                let _ = writeln!(out, "{indent}x0 += 1;");
            }
            15 => {
                // High register pressure `spill_kernel` + `early_exit_kernel` + String interpolation!
                let seed_expr = self.gen_expr(Ty::I32, 1);
                let limit = self.input.int_in_range(1..=5).unwrap_or(2);
                let interp = self.fresh("s");
                let tag = self.tag();
                let _ = writeln!(out, "{indent}val {interp}: String = \"{{txt}}:{{x0}}\";");
                let _ = writeln!(
                    out,
                    "{indent}p0.a = spill_kernel({seed_expr}, p0, p1, arr, {interp}, stepper);"
                );
                let _ = writeln!(
                    out,
                    "{indent}p1.b = rec({tag}i64, early_exit_kernel({limit}, p1, ch));"
                );
            }
            _ => {
                // Conditional `if/else` block statement.
                let cond = self.gen_expr(Ty::Bool, 1);
                let saved_len = self.locals.len();
                let inner_indent = format!("{indent}    ");
                let _ = writeln!(out, "{indent}if {cond} {{");
                if depth > 0 {
                    self.gen_stmt(out, &inner_indent, depth - 1);
                } else {
                    let tag = self.tag();
                    let _ = writeln!(out, "{inner_indent}p0.a = rec({tag}i64, p0.a + 1);");
                }
                self.locals.truncate(saved_len);
                let _ = writeln!(out, "{indent}}} else {{");
                if depth > 0 {
                    self.gen_stmt(out, &inner_indent, depth - 1);
                } else {
                    let tag = self.tag();
                    let _ = writeln!(out, "{inner_indent}p1.b = rec({tag}i64, p1.b - 1);");
                }
                self.locals.truncate(saved_len);
                let _ = writeln!(out, "{indent}}};");
            }
        }
    }

    fn build(mut self) -> Case {
        let ret_ty = [Ty::I32, Ty::I64, Ty::U64, Ty::F64, Ty::Bool][self.choose_usize(4)];
        let init_a = self.input.int_in_range(-30..=30).unwrap_or(5);
        let init_b = self.input.int_in_range(-30..=30).unwrap_or(9);
        let init_i64 = self.input.int_in_range(-50i64..=50i64).unwrap_or(11);
        let init_u64 = self.input.int_in_range(0u64..=50u64).unwrap_or(7);
        let init_bool = self.choose_bool();
        let init_str = if self.choose_bool() {
            "\"kagari\""
        } else {
            "\"λ-ok\""
        };
        let init_choice = match self.choose_usize(3) {
            0 => "Choice::Empty".to_owned(),
            1 => format!("Choice::Val({init_a})"),
            2 => format!("Choice::Boxed(p1, {init_b})"),
            _ => format!("Choice::Opt(Some({init_a}))"),
        };

        let mut src = String::with_capacity(4096);
        src.push_str(PRELUDE);

        let _ = writeln!(src, "fn main() -> {} {{", ret_ty.as_str());
        let _ = writeln!(src, "    var x0: i32 = {init_a};");
        let _ = writeln!(src, "    var x1: i32 = {init_b};");
        let _ = writeln!(src, "    var y0: i64 = {init_i64}i64;");
        let _ = writeln!(src, "    var u0: u64 = {init_u64}u64;");
        let _ = writeln!(src, "    var f0: f64 = 1.5f64;");
        let _ = writeln!(src, "    var b0: bool = {init_bool};");
        let _ = writeln!(src, "    val p0 = Pair {{ a: {init_a}, b: {init_b} }};");
        let _ = writeln!(src, "    val p1 = p0;");
        let _ = writeln!(src, "    val p2 = Pair {{ a: {init_b}, b: {init_a} }};");
        let _ = writeln!(
            src,
            "    val arr = [{init_a}, {init_b}, {}, {}];",
            init_a + 1,
            init_b - 1
        );
        let _ = writeln!(src, "    val pairs = [p0, p1, p2];");
        let _ = writeln!(src, "    val buf: Buffer<i32> = Buffer::new(2u64);");
        let _ = writeln!(src, "    buf.write(0u64, {init_a});");
        let _ = writeln!(src, "    buf.write(1u64, {init_b});");
        let _ = writeln!(
            src,
            "    val vec: Vec<i32> = Vec::from([{init_a}, {init_b}]);"
        );
        let _ = writeln!(src, "    val map: HashMap<i32, Pair> = HashMap::new();");
        let _ = writeln!(src, "    map.insert(0, p0);");
        let _ = writeln!(src, "    val set: HashSet<i32> = HashSet::new();");
        let _ = writeln!(src, "    set.insert(0);");
        let _ = writeln!(src, "    val sub_cell = Cell {{ v: {init_a} }};");
        let _ = writeln!(src, "    val accum: Accum = sub_cell;");
        let _ = writeln!(src, "    var ch = {init_choice};");
        let _ = writeln!(src, "    val txt: String = {init_str};");
        let _ = writeln!(
            src,
            "    var stepper: Stepper = AddStep {{ delta: {} }};",
            (init_a % 7) + 1
        );

        self.locals.push(Local {
            name: "x0".to_owned(),
            ty: Ty::I32,
            mutable: true,
        });
        self.locals.push(Local {
            name: "x1".to_owned(),
            ty: Ty::I32,
            mutable: true,
        });
        self.locals.push(Local {
            name: "y0".to_owned(),
            ty: Ty::I64,
            mutable: true,
        });
        self.locals.push(Local {
            name: "u0".to_owned(),
            ty: Ty::U64,
            mutable: true,
        });
        self.locals.push(Local {
            name: "f0".to_owned(),
            ty: Ty::F64,
            mutable: true,
        });
        self.locals.push(Local {
            name: "b0".to_owned(),
            ty: Ty::Bool,
            mutable: true,
        });

        let stmt_count = self.input.int_in_range(4..=8).unwrap_or(5);
        for _ in 0..stmt_count {
            self.gen_stmt(&mut src, "    ", 2);
        }

        let ret_expr = self.gen_expr(ret_ty, 2);
        let _ = writeln!(src, "    {ret_expr}");
        src.push_str("}\n");

        Case {
            name: "typed-smith-v2",
            source: src,
            expected: Expected::Differential,
            trace: None,
            read_trace: true,
            managed: true,
            collections: true,
        }
    }
}

pub fn generate(data: &[u8]) -> Case {
    Gen::new(data).build()
}
