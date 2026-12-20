"""Parameterized 100K -> 10M LOC realistic synthetic Kagari project generator & benchmark runner.

Generates a 4-layer power-law DAG monorepo populated with 6 realistic business archetypes:
  1. combat      — f64 formulas, FloatMath, while/break/continue loops, payload `enum Buff`
  2. inventory   — nested structs, `Vec<Item>`, `HashMap<String, i64>`, `Option`/`Result<?>`
  3. quest_fsm   — payload `enum QuestState`, nested `match` state machine, tuple returns
  4. codec       — `String` slicing/case-folding/interpolation + `std::json` parse/stringify
  5. pipeline    — per-module `trait Rule`, generic `Cache<T>`, escaping closures in `Vec`
  6. table_rules — distributed wide `match`, multi-local blocks, `?` validation chains

Plus dedicated extreme stressors (`stress/mega_fn.kgr`, `stress/generics.kgr`, `stress/traits.kgr`),
3-way differential verification (`VM == JIT == KAPP`), and 4 live hot-reload patch classes.

Usage (from the worktree root):
    uv run python scripts/mega_scale.py --steps 100k 500k --kapp
    uv run python scripts/mega_scale.py --steps 10m --lines-per-file 450 --generate-only
"""

from __future__ import annotations

import argparse
from dataclasses import dataclass
import json
import math
import os
from pathlib import Path
import random
import shutil
import subprocess
import time

from hot_startup import finish

OUT_ROOT = Path("target/mega-scale")
EXE = Path("target/release/examples/mega_scale" + (".exe" if os.name == "nt" else ""))
ARCHETYPES = ("combat", "inventory", "quest_fsm", "codec", "pipeline", "table_rules")


def parse_size(token: str) -> int:
    s = token.strip().lower().replace("_", "")
    if s.endswith("m"):
        return int(float(s[:-1]) * 1_000_000)
    if s.endswith("k"):
        return int(float(s[:-1]) * 1_000)
    return int(s)


@dataclass
class ScaleSpec:
    name: str
    mode: str
    target_loc: int
    lines_per_file: int
    match_arms: int
    mega_locals: int
    try_chain: int
    generics: int
    trait_impls: int
    reload_rounds: int
    seed: int = 42


def write_text(path: Path, text: str) -> int:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(text.encode("utf-8"))
    return text.count("\n")


# ==============================================================================
# 6 Realistic Business Module Archetype Generators
# ==============================================================================


def gen_combat_module(idx: int, l0_dep: int, l1_dep: int, leaf_salt: int, target_loc: int) -> str:
    """Archetype 1: f64 combat damage/crit curves, loops, payload enum Buff, struct mutation."""
    n_skills = max(1, (target_loc - 52) // 24)
    parts = [
        "use std::math::FloatMath;\n",
        "use crate::l0::core::{bump, mix};\n",
        f"use crate::l0::c{l0_dep:03d};\n",
        f"use crate::l1::d{l1_dep:04d};\n\n",
        f"pub fn leaf_salt() -> i64 {{\n    {leaf_salt}i64\n}}\n\n",
        f"""pub enum Buff{idx} {{
    Flat(f64),
    Mult(f64),
    Crit(f64, f64),
    Shield(i64),
}}

pub struct Fighter{idx} {{
    pub var hp: f64,
    pub var atk: f64,
    pub var armor: f64,
    pub var combo: i64,
}}

impl Fighter{idx} {{
    pub fn spawn(seed: i64) -> Fighter{idx} {{
        val base = ((seed & 0xffi64) as f64) + 120.0;
        Fighter{idx} {{ hp: base * 4.5, atk: 18.0 + ((seed & 0x1fi64) as f64), armor: 6.5, combo: 0i64 }}
    }}

    pub fn apply_buff(self, b: Buff{idx}) -> f64 {{
        match b {{
            Buff{idx}::Flat(v) => {{ self.atk = self.atk + v; self.atk }},
            Buff{idx}::Mult(m) => {{ self.atk = (self.atk * m).min(950.0); self.atk }},
            Buff{idx}::Crit(rate, mult) => {{
                self.combo += 1i64;
                (self.atk * (1.0 + rate * mult)).sqrt() * 12.0
            }},
            Buff{idx}::Shield(s) => {{
                self.armor = (self.armor + (s as f64) * 0.25).min(80.0);
                self.armor
            }},
        }}
    }}
}}

""",
    ]
    for si in range(n_skills):
        mult = 1.05 + (si % 9) * 0.08
        bonus = 4.0 + (si % 13) * 1.5
        parts.append(
            f"""fn skill_{si}(f: Fighter{idx}, rounds: i64) -> i64 {{
    var total = 0.0;
    var r = 0i64;
    while r < rounds {{
        val b = if (r & 3i64) == 0i64 {{
            Buff{idx}::Flat({bonus})
        }} else if (r & 3i64) == 1i64 {{
            Buff{idx}::Mult({mult})
        }} else if (r & 3i64) == 2i64 {{
            Buff{idx}::Crit(0.35, {mult})
        }} else {{
            Buff{idx}::Shield({si + 4}i64)
        }};
        val hit = (f.apply_buff(b) - f.armor * 0.3).max(1.0);
        total = total + hit;
        f.hp = (f.hp - hit * 0.15).max(0.0);
        if f.hp <= 1.0 {{ break; }}
        r += 1i64;
    }}
    (total as i64) & 0x7fff_ffffi64
}}

"""
        )
    last_s = n_skills - 1
    parts.append(
        f"""pub fn eval(seed: i64) -> i64 {{
    val u = d{l1_dep:04d}::eval(seed);
    val v = c{l0_dep:03d}::eval(u);
    val f = Fighter{idx}::spawn(mix(u, v));
    val d0 = skill_0(f, 5i64);
    val d1 = skill_{last_s}(f, 4i64);
    mix(d0, bump(d1, leaf_salt() + f.combo))
}}
"""
    )
    return "".join(parts)


def gen_inventory_module(idx: int, l0_dep: int, l1_dep: int, leaf_salt: int, target_loc: int) -> str:
    """Archetype 2: Nested structs, Vec<Item>, HashMap<String, i64>, Result<?> error propagation."""
    n_ops = max(1, (target_loc - 58) // 22)
    parts = [
        "use core::option::{None, Option, Some};\n",
        "use core::result::{Err, Ok, Result};\n",
        "use std::collections::{HashMap, Vec};\n",
        "use crate::l0::core::{bump, mix};\n",
        f"use crate::l0::c{l0_dep:03d};\n",
        f"use crate::l1::d{l1_dep:04d};\n\n",
        f"pub fn leaf_salt() -> i64 {{\n    {leaf_salt}i64\n}}\n\n",
        f"""pub struct Item{idx} {{
    pub val sku: String,
    pub var qty: i64,
    pub val price: i64,
}}

pub struct Ledger{idx} {{
    pub val items: Vec<Item{idx}>,
    pub val by_sku: HashMap<String, i64>,
    pub var balance: i64,
}}

impl Ledger{idx} {{
    pub fn new(start_gold: i64) -> Ledger{idx} {{
        Ledger{idx} {{ items: Vec::new(), by_sku: HashMap::new(), balance: start_gold }}
    }}

    pub fn add_item(self, sku: String, qty: i64, price: i64) -> Result<i64, String> {{
        if qty <= 0i64 {{ return Err("non-positive qty"); }}
        self.items.push(Item{idx} {{ sku, qty, price }});
        val prev = match self.by_sku.get(sku) {{
            Some(v) => v,
            None => 0i64,
        }};
        val next_q = prev + qty;
        val _ = self.by_sku.insert(sku, next_q);
        self.balance = (self.balance + qty * price) & 0x7fff_ffffi64;
        Ok(self.balance)
    }}
}}

""",
    ]
    for oi in range(n_ops):
        p1 = 15 + (oi % 17) * 5
        p2 = 25 + (oi % 11) * 7
        parts.append(
            f"""fn order_flow_{oi}(led: Ledger{idx}, seed: i64) -> Result<i64, String> {{
    val tag = (seed & 7i64) + {oi}i64;
    val s1 = "sku_{oi}_{{tag}}";
    val s2 = "gem_{oi}";
    val a = led.add_item(s1, 2i64, {p1}i64)?;
    val b = led.add_item(s2, 1i64 + (seed & 3i64), {p2}i64)?;
    val found: Option<i64> = led.by_sku.get(s2);
    val bonus = match found {{
        Some(q) => q * 13i64,
        None => 0i64,
    }};
    var sum = mix(a, b + bonus);
    var i = 0u64;
    while i < led.items.len() {{
        sum = mix(sum, led.items[i].qty + led.items[i].price);
        i += 1u64;
    }}
    Ok(sum)
}}

"""
        )
    last_o = n_ops - 1
    parts.append(
        f"""pub fn eval(seed: i64) -> i64 {{
    val u = d{l1_dep:04d}::eval(seed);
    val v = c{l0_dep:03d}::eval(u);
    val led = Ledger{idx}::new(mix(u, v) & 0xfffi64);
    val r0 = match order_flow_0(led, u) {{
        Ok(x) => x,
        Err(_) => 1i64,
    }};
    val r1 = match order_flow_{last_o}(led, v) {{
        Ok(x) => x,
        Err(_) => 2i64,
    }};
    mix(r0, bump(r1, leaf_salt() + (led.by_sku.len() as i64)))
}}
"""
    )
    return "".join(parts)


def gen_quest_fsm_module(idx: int, l0_dep: int, l1_dep: int, leaf_salt: int, target_loc: int) -> str:
    """Archetype 3: Payload enum state machine, nested match transitions, tuple returns."""
    n_steps = max(1, (target_loc - 48) // 24)
    parts = [
        "use crate::l0::core::{bump, mix};\n",
        f"use crate::l0::c{l0_dep:03d};\n",
        f"use crate::l1::d{l1_dep:04d};\n\n",
        f"pub fn leaf_salt() -> i64 {{\n    {leaf_salt}i64\n}}\n\n",
        f"""pub enum QState{idx} {{
    Idle(i64),
    Tracking(i64, i64),
    BossPhase(i64, bool),
    Completed(i64),
    Aborted(i64),
}}

pub enum QEvent{idx} {{
    Start(i64),
    Progress(i64),
    Enrage,
    Finish,
}}

fn score_state(st: QState{idx}) -> i64 {{
    match st {{
        QState{idx}::Idle(s) => s,
        QState{idx}::Tracking(a, b) => mix(a, b),
        QState{idx}::BossPhase(hp, raged) => if raged {{ mix(hp, 99i64) }} else {{ hp }},
        QState{idx}::Completed(r) => mix(r, 777i64),
        QState{idx}::Aborted(c) => c & 0xffi64,
    }}
}}

""",
    ]
    for si in range(n_steps):
        goal = 20 + (si % 15) * 4
        parts.append(
            f"""fn transition_{si}(st: QState{idx}, ev: QEvent{idx}) -> (QState{idx}, i64) {{
    match st {{
        QState{idx}::Idle(s) => match ev {{
            QEvent{idx}::Start(x) => (QState{idx}::Tracking(mix(s, x), 1i64), {goal}i64),
            _ => (QState{idx}::Idle(s + 1i64), 0i64),
        }},
        QState{idx}::Tracking(acc, cnt) => match ev {{
            QEvent{idx}::Progress(d) => {{
                val nxt = cnt + 1i64;
                if nxt >= 3i64 {{
                    (QState{idx}::BossPhase(mix(acc, d), false), nxt * 10i64)
                }} else {{
                    (QState{idx}::Tracking(mix(acc, d), nxt), nxt * 5i64)
                }}
            }},
            QEvent{idx}::Enrage => (QState{idx}::BossPhase(acc, true), 33i64),
            _ => (QState{idx}::Completed(acc), 50i64),
        }},
        QState{idx}::BossPhase(hp, raged) => match ev {{
            QEvent{idx}::Finish => (QState{idx}::Completed(mix(hp, {goal}i64)), if raged {{ 120i64 }} else {{ 80i64 }}),
            _ => (QState{idx}::BossPhase(mix(hp, 7i64), true), 25i64),
        }},
        QState{idx}::Completed(r) => (QState{idx}::Completed(r), r & 0xfffi64),
        QState{idx}::Aborted(c) => (QState{idx}::Aborted(c), 0i64),
    }}
}}

"""
        )
    last_s = n_steps - 1
    parts.append(
        f"""pub fn eval(seed: i64) -> i64 {{
    val u = d{l1_dep:04d}::eval(seed);
    val v = c{l0_dep:03d}::eval(u);
    var st = QState{idx}::Idle(u);
    var pts = 0i64;
    val (s1, p1) = transition_0(st, QEvent{idx}::Start(v));
    st = s1; pts = mix(pts, p1);
    val (s2, p2) = transition_0(st, QEvent{idx}::Progress(u + 3i64));
    st = s2; pts = mix(pts, p2);
    val (s3, p3) = transition_{last_s}(st, QEvent{idx}::Enrage);
    st = s3; pts = mix(pts, p3);
    val (s4, p4) = transition_{last_s}(st, QEvent{idx}::Finish);
    mix(score_state(s4), bump(mix(pts, p4), leaf_salt()))
}}
"""
    )
    return "".join(parts)


def gen_codec_module(idx: int, l0_dep: int, l1_dep: int, leaf_salt: int, target_loc: int) -> str:
    """Archetype 4: String slicing/case-folding/interpolation + std::json parse/stringify."""
    n_codecs = max(1, (target_loc - 36) // 20)
    parts = [
        "use core::option::{None, Some};\n",
        "use core::result::{Err, Ok};\n",
        "use std::collections::HashMap;\n",
        "use std::json::{JsonValue, parse as json_parse, stringify as json_stringify};\n",
        "use crate::l0::core::{bump, mix};\n",
        f"use crate::l0::c{l0_dep:03d};\n",
        f"use crate::l1::d{l1_dep:04d};\n\n",
        f"pub fn leaf_salt() -> i64 {{\n    {leaf_salt}i64\n}}\n\n",
    ]
    for ci in range(n_codecs):
        parts.append(
            f"""fn codec_pass_{ci}(seed: i64) -> i64 {{
    val id = seed & 0x3fffi64;
    val tag = "mod_{idx}_op_{ci}";
    val upper = tag.to_ascii_uppercase();
    val has_op = upper.contains("OP_");
    val payload = "{{{{\\"id\\":{{id}},\\"tag\\":\\"{{upper}}\\",\\"ok\\":true}}}}";
    val parsed = match json_parse(payload) {{
        Ok(JsonValue::Object(m)) => {{
            val n = match m.get("id") {{
                Some(JsonValue::Int(x)) => x,
                _ => 0i64,
            }};
            val re = match json_stringify(JsonValue::Object(m)) {{
                Ok(s) => s.len() as i64,
                Err(_) => 0i64,
            }};
            mix(n, re)
        }},
        _ => 0i64,
    }};
    val prefix_bonus = if upper.starts_with("MOD_") && has_op {{ 19i64 }} else {{ 3i64 }};
    mix(parsed, prefix_bonus + (tag.len() as i64))
}}

"""
        )
    last_c = n_codecs - 1
    parts.append(
        f"""pub fn eval(seed: i64) -> i64 {{
    val u = d{l1_dep:04d}::eval(seed);
    val v = c{l0_dep:03d}::eval(u);
    val a = codec_pass_0(u);
    val b = codec_pass_{last_c}(v);
    mix(a, bump(b, leaf_salt()))
}}
"""
    )
    return "".join(parts)


def gen_pipeline_module(idx: int, l0_dep: int, l1_dep: int, leaf_salt: int, target_loc: int) -> str:
    """Archetype 5: Per-module trait Rule, generic Cache<T>, higher-order functions & escaping closures."""
    n_stages = max(1, (target_loc - 62) // 16)
    parts = [
        "use core::option::{None, Option, Some};\n",
        "use std::collections::Vec;\n",
        "use crate::l0::core::{bump, mix};\n",
        f"use crate::l0::c{l0_dep:03d};\n",
        f"use crate::l1::d{l1_dep:04d};\n\n",
        f"pub fn leaf_salt() -> i64 {{\n    {leaf_salt}i64\n}}\n\n",
        f"""pub trait Rule{idx} {{
    fn apply(self, x: i64) -> i64;
}}

pub struct ScaleRule{idx} {{
    pub val bias: i64,
}}

impl Rule{idx} for ScaleRule{idx} {{
    fn apply(self, x: i64) -> i64 {{
        mix(x, self.bias)
    }}
}}

pub struct ShiftRule{idx} {{
    pub val mask: i64,
}}

impl Rule{idx} for ShiftRule{idx} {{
    fn apply(self, x: i64) -> i64 {{
        mix(x ^ self.mask, self.mask + 11i64)
    }}
}}

pub struct Cache{idx}<T> {{
    pub var slot: Option<T>,
    pub var hits: i64,
}}

impl<T> Cache{idx}<T> {{
    pub fn empty() -> Cache{idx}<T> {{
        Cache{idx}<T> {{ slot: None, hits: 0i64 }}
    }}

    pub fn put(self, v: T) {{
        self.slot = Some(v);
        self.hits += 1i64;
    }}
}}

fn apply_fn(v: i64, f: fn(i64) -> i64) -> i64 {{
    f(v)
}}

""",
    ]
    for si in range(n_stages):
        k = (si + 1) * 17
        parts.append(
            f"""fn stage_{si}(seed: i64) -> i64 {{
    val rules: Vec<Rule{idx}> = Vec::new();
    rules.push(ScaleRule{idx} {{ bias: {k}i64 }});
    rules.push(ShiftRule{idx} {{ mask: {k + 5}i64 }});
    val fns: Vec<fn(i64) -> i64> = Vec::new();
    val captured = seed & 0xffi64;
    fns.push(|x: i64| mix(x, captured + {k}i64));
    fns.push(|x: i64| mix(x, {k * 3}i64));
    var acc = seed & 0x7fff_ffffi64;
    var i = 0u64;
    while i < rules.len() {{
        acc = rules[i].apply(acc);
        acc = apply_fn(acc, fns[i]);
        i += 1u64;
    }}
    acc
}}

"""
        )
    last_s = n_stages - 1
    parts.append(
        f"""pub fn eval(seed: i64) -> i64 {{
    val u = d{l1_dep:04d}::eval(seed);
    val v = c{l0_dep:03d}::eval(u);
    val cache: Cache{idx}<i64> = Cache{idx}::empty();
    val a = stage_0(u);
    cache.put(a);
    val b = stage_{last_s}(v);
    val cached = match cache.slot {{
        Some(x) => x,
        None => 0i64,
    }};
    mix(cached, bump(b, leaf_salt() + cache.hits))
}}
"""
    )
    return "".join(parts)


def gen_table_rules_module(idx: int, l0_dep: int, l1_dep: int, leaf_salt: int, target_loc: int) -> str:
    """Archetype 6: Distributed config match tables + multi-local blocks + Result<?> chains."""
    n_tables = max(1, (target_loc - 30) // 36)
    parts = [
        "use core::result::{Err, Ok, Result};\n",
        "use crate::l0::core::{bump, mix};\n",
        f"use crate::l0::c{l0_dep:03d};\n",
        f"use crate::l1::d{l1_dep:04d};\n\n",
        f"pub fn leaf_salt() -> i64 {{\n    {leaf_salt}i64\n}}\n\n",
        "fn guard_pos(v: i64, step: i64) -> Result<i64, i64> {\n",
        "    if v < 0i64 { Err(-step) } else { Ok(mix(v, step)) }\n",
        "}\n\n",
    ]
    for ti in range(n_tables):
        arms = 18
        parts.append(f"fn rule_table_{ti}(seed: i64) -> Result<i64, i64> {{\n")
        parts.append(f"    val k = (seed + {ti}i64) % {arms}i64;\n")
        parts.append("    val base = match k {\n")
        for a in range(arms):
            parts.append(f"        {a}i64 => mix(seed, {(ti + 1) * 19 + a * 7}i64),\n")
        parts.append("        _ => mix(seed, 55i64),\n    };\n")
        parts.append("    var a0 = guard_pos(base, 1i64)?;\n")
        parts.append("    var a1 = guard_pos(a0, 2i64)?;\n")
        parts.append("    var a2 = guard_pos(a1, 3i64)?;\n")
        parts.append("    var a3 = guard_pos(a2, 4i64)?;\n")
        parts.append("    var a4 = guard_pos(a3, 5i64)?;\n")
        parts.append("    if (a4 & 1i64) == 0i64 { a0 = mix(a0, a2); } else { a1 = mix(a1, a3); }\n")
        parts.append("    Ok(mix(mix(a0, a1), mix(a2, mix(a3, a4))))\n}\n\n")
    last_t = n_tables - 1
    parts.append(
        f"""pub fn eval(seed: i64) -> i64 {{
    val u = d{l1_dep:04d}::eval(seed);
    val v = c{l0_dep:03d}::eval(u);
    val r0 = match rule_table_0(u) {{
        Ok(x) => x,
        Err(e) => e,
    }};
    val r1 = match rule_table_{last_t}(v) {{
        Ok(x) => x,
        Err(e) => e,
    }};
    mix(r0, bump(r1, leaf_salt()))
}}
"""
    )
    return "".join(parts)


ARCHETYPE_FNS = {
    "combat": gen_combat_module,
    "inventory": gen_inventory_module,
    "quest_fsm": gen_quest_fsm_module,
    "codec": gen_codec_module,
    "pipeline": gen_pipeline_module,
    "table_rules": gen_table_rules_module,
}


def generate_project(root: Path, spec: ScaleSpec) -> dict:
    """Generate a rich, multi-archetype, deterministic Kagari package at `root`."""
    t0 = time.perf_counter()
    if root.exists():
        shutil.rmtree(root)
    (root / "src").mkdir(parents=True, exist_ok=True)

    rng = random.Random(spec.seed)
    total_lines = 0
    total_files = 0
    total_bytes = 0
    archetype_counts = {a: 0 for a in ARCHETYPES}

    def emit(rel: str, text: str) -> Path:
        nonlocal total_lines, total_files, total_bytes
        p = root / rel
        lines = write_text(p, text)
        total_lines += lines
        total_files += 1
        total_bytes += len(text.encode("utf-8"))
        return p

    emit("Kagari.toml", '[package]\nname = "mega_scale"\nversion = "0.1.0"\n')

    # ------------------------------------------------------------------
    # Layer sizing
    # ------------------------------------------------------------------
    if spec.mode in ("mega-fn", "generics"):
        n_l0, n_l1, n_l2 = 2, 2, 6
    else:
        approx_files = max(18, spec.target_loc // max(80, spec.lines_per_file))
        n_l0 = max(4, min(64, int(approx_files * 0.04)))
        n_l1 = max(6, min(256, int(approx_files * 0.12)))
        n_l2 = max(12, approx_files - n_l0 - n_l1 - 4)

    reserved_loc = (
        spec.match_arms * 2
        + spec.mega_locals * 3
        + spec.try_chain * 3
        + spec.generics * 8
        + spec.trait_impls * 8
        + 600
    )
    remaining_loc = max(0, spec.target_loc - reserved_loc)
    per_l2_loc = max(80, remaining_loc // max(1, n_l2))

    # ------------------------------------------------------------------
    # L0: Core primitives + shared domain utilities
    # ------------------------------------------------------------------
    l0_core_salt = 17
    emit(
        "src/l0/core.kgr",
        f"""//! L0 Core primitives & fanout hot-reload target.

pub fn core_salt() -> i64 {{
    {l0_core_salt}i64
}}

pub fn mix(a: i64, b: i64) -> i64 {{
    val x = (a & 0x7fff_ffffi64) ^ ((b & 0x0fff_ffffi64) << 3i64);
    (x ^ (x >> 11i64)) & 0x7fff_ffffi64
}}

pub fn bump(v: i64, delta: i64) -> i64 {{
    mix(v, delta + core_salt())
}}
""",
    )

    l0_mod_names = ["core"]
    for i in range(n_l0):
        mname = f"c{i:03d}"
        l0_mod_names.append(mname)
        k = (i + 1) * 31
        emit(
            f"src/l0/{mname}.kgr",
            f"""use super::core::{{bump, mix}};

pub struct CoreState{i} {{
    pub val id: i64,
    pub var acc: i64,
}}

impl CoreState{i} {{
    pub fn new(seed: i64) -> CoreState{i} {{
        CoreState{i} {{ id: {k}i64, acc: bump(seed, {k}i64) }}
    }}

    pub fn step(self, x: i64) -> i64 {{
        self.acc = mix(self.acc, x + self.id);
        self.acc
    }}
}}

pub fn eval(seed: i64) -> i64 {{
    val st = CoreState{i}::new(seed);
    st.step(seed & 0xfffi64)
}}
""",
        )

    emit("src/l0.kgr", "".join(f"pub mod {m};\n" for m in l0_mod_names))

    # ------------------------------------------------------------------
    # L1: Domain layer (diamond + power-law hubs)
    # ------------------------------------------------------------------
    for i in range(n_l1):
        d0 = int((rng.random() ** 2.2) * n_l0) % n_l0
        d1 = (d0 + 1 + (i % max(1, n_l0 - 1))) % n_l0
        emit(
            f"src/l1/d{i:04d}.kgr",
            f"""use crate::l0::core::mix;
use crate::l0::c{d0:03d};
use crate::l0::c{d1:03d};

pub fn eval(seed: i64) -> i64 {{
    val a = c{d0:03d}::eval(seed);
    val b = c{d1:03d}::eval(a);
    mix(a, b + {i + 7}i64)
}}
""",
        )

    emit("src/l1.kgr", "".join(f"pub mod d{i:04d};\n" for i in range(n_l1)))

    # ------------------------------------------------------------------
    # L2: 6 Diverse Business Archetypes (bucketed <=100 files per dir)
    # ------------------------------------------------------------------
    group_size = 100
    n_groups = math.ceil(n_l2 / group_size)
    l2_salts: list[int] = []
    l2_kinds: list[str] = []

    for i in range(n_l2):
        grp = i // group_size
        l1_dep = int((rng.random() ** 1.8) * n_l1) % n_l1
        l0_dep = int((rng.random() ** 2.0) * n_l0) % n_l0
        leaf_salt = (i * 13 + 5) & 0xFFFF
        kind = ARCHETYPES[i % len(ARCHETYPES)]
        l2_salts.append(leaf_salt)
        l2_kinds.append(kind)
        archetype_counts[kind] += 1

        src_text = ARCHETYPE_FNS[kind](i, l0_dep, l1_dep, leaf_salt, per_l2_loc)
        emit(f"src/l2/g{grp:03d}/m{i:05d}.kgr", src_text)

    for grp in range(n_groups):
        lo = grp * group_size
        hi = min(n_l2, lo + group_size)
        emit(
            f"src/l2/g{grp:03d}.kgr",
            "".join(f"pub mod m{i:05d};\n" for i in range(lo, hi)),
        )

    emit("src/l2.kgr", "".join(f"pub mod g{g:03d};\n" for g in range(n_groups)))

    # ------------------------------------------------------------------
    # Extreme Stressors (`src/stress/`)
    # ------------------------------------------------------------------
    arms = max(16, spec.match_arms)
    match_lines = [
        "use core::result::{Err, Ok, Result};\n",
        "use crate::l0::core::mix;\n\n",
        "pub fn wide_match(tag: i64, x: i64) -> i64 {\n",
        f"    val k = tag % {arms}i64;\n",
        "    match k {\n",
    ]
    for a in range(arms):
        match_lines.append(f"        {a}i64 => mix(x, {a * 3 + 1}i64),\n")
    match_lines.append("        _ => mix(x, 999i64),\n    }\n}\n\n")

    nloc = max(16, spec.mega_locals)
    loc_lines = ["pub fn mega_locals(seed: i64) -> i64 {\n"]
    for li in range(nloc):
        loc_lines.append(f"    var v{li} = mix(seed, {li + 1}i64);\n")
    loc_lines.append("    if (seed & 1i64) == 0i64 {\n")
    for li in range(0, nloc, 2):
        nxt = (li + 1) % nloc
        loc_lines.append(f"        v{li} = mix(v{li}, v{nxt});\n")
    loc_lines.append("    } else {\n")
    for li in range(1, nloc, 2):
        loc_lines.append(f"        v{li} = mix(v{li}, v{li - 1});\n")
    loc_lines.append("    }\n    var acc = 0i64;\n")
    for li in range(nloc):
        loc_lines.append(f"    acc = mix(acc, v{li});\n")
    loc_lines.append("    acc\n}\n\n")

    ntry = max(8, spec.try_chain)
    try_lines = [
        "fn check_step(x: i64, step: i64) -> Result<i64, i64> {\n",
        "    if x < 0i64 { Err(-step) } else { Ok(mix(x, step)) }\n",
        "}\n\n",
        "pub fn try_funnel(seed: i64) -> Result<i64, i64> {\n",
        "    var acc = seed & 0x7fff_ffffi64;\n",
    ]
    for ti in range(ntry):
        try_lines.append(f"    acc = check_step(acc, {ti + 1}i64)?;\n")
    try_lines.append("    Ok(acc)\n}\n\n")
    try_lines.append(
        """pub fn run_mega_fn(seed: i64) -> i64 {
    val a = wide_match(seed, seed + 1i64);
    val b = mega_locals(a);
    val c = match try_funnel(b) {
        Ok(v) => v,
        Err(e) => e,
    };
    mix(a, mix(b, c))
}
"""
    )
    emit("src/stress/mega_fn.kgr", "".join(match_lines + loc_lines + try_lines))

    ngen = max(8, spec.generics)
    gen_parts = [
        "use crate::l0::core::mix;\n\n",
        "pub struct Boxed<T> {\n    pub val item: T,\n    pub val tag: i64,\n}\n\n",
        "fn wrap_eval<T>(item: T, tag: i64, seed: i64) -> (Boxed<T>, i64) {\n",
        "    val b = Boxed<T> { item, tag };\n",
        "    (b, mix(seed, tag))\n",
        "}\n\n",
    ]
    for gi in range(ngen):
        gen_parts.append(
            f"""struct GTag{gi} {{
    val a: i64,
    val b: i64,
}}
fn apply_g{gi}(seed: i64) -> i64 {{
    val (bx, r) = wrap_eval::<GTag{gi}>(GTag{gi} {{ a: {gi}i64, b: {gi * 3 + 1}i64 }}, {gi + 10}i64, seed);
    mix(r, bx.item.a + bx.item.b)
}}
"""
        )
    gen_parts.append("pub fn run_generics(seed: i64) -> i64 {\n    var acc = seed & 0x7fff_ffffi64;\n")
    for gi in sorted({0, ngen // 4, ngen // 2, (3 * ngen) // 4, ngen - 1}):
        gen_parts.append(f"    acc = mix(acc, apply_g{gi}(acc));\n")
    gen_parts.append("    acc\n}\n")
    emit("src/stress/generics.kgr", "".join(gen_parts))

    ntrait = max(8, spec.trait_impls)
    trait_parts = [
        "use std::collections::Vec;\n",
        "use crate::l0::core::mix;\n\n",
        "pub trait Worker {\n    fn work(self, seed: i64) -> i64;\n}\n\n",
    ]
    for ti in range(ntrait):
        trait_parts.append(
            f"""pub struct W{ti} {{
    pub val weight: i64,
}}
impl Worker for W{ti} {{
    fn work(self, seed: i64) -> i64 {{
        mix(seed, self.weight + {ti + 1}i64)
    }}
}}
"""
        )
    trait_parts.append("pub fn run_traits(seed: i64) -> i64 {\n    val workers: Vec<Worker> = Vec::new();\n")
    for ti in sorted({0, ntrait // 4, ntrait // 2, (3 * ntrait) // 4, ntrait - 1}):
        trait_parts.append(f"    workers.push(W{ti} {{ weight: {(ti + 1) * 5}i64 }});\n")
    trait_parts.append(
        """    var acc = seed & 0x7fff_ffffi64;
    var i = 0u64;
    while i < workers.len() {
        acc = mix(acc, workers[i].work(acc));
        i += 1u64;
    }
    acc
}
"""
    )
    emit("src/stress/traits.kgr", "".join(trait_parts))
    emit("src/stress.kgr", "pub mod mega_fn;\npub mod generics;\npub mod traits;\n")

    # ------------------------------------------------------------------
    # L3 Router: guarantees ALL 6 archetypes + low/mid/high indices execute!
    # ------------------------------------------------------------------
    sample_set = set(range(min(6, n_l2)))  # first 6 cover all 6 archetypes at low indices
    sample_set.add(n_l2 // 2)
    # Last 6 cover all 6 archetypes at highest indices!
    for hi_i in range(max(0, n_l2 - 6), n_l2):
        sample_set.add(hi_i)
    sample_l2 = sorted(sample_set)

    l3_imports = ["use crate::l0::core::mix;\n"]
    for idx in sample_l2:
        grp = idx // group_size
        l3_imports.append(f"use crate::l2::g{grp:03d}::m{idx:05d};\n")

    target_idx = n_l2 - 1
    target_grp = target_idx // group_size
    l3_body = [
        "\npub fn eval_router(seed: i64) -> i64 {\n",
        "    var acc = seed & 0x7fff_ffffi64;\n",
    ]
    for idx in sample_l2:
        l3_body.append(f"    acc = mix(acc, m{idx:05d}::eval(acc));\n")
    l3_body.append("    acc\n}\n\n")
    l3_body.append(
        f"""pub fn eval_hot_leaf(seed: i64) -> i64 {{
    m{target_idx:05d}::eval(seed)
}}
"""
    )
    emit("src/l3.kgr", "".join(l3_imports + l3_body))

    emit(
        "src/lib.kgr",
        """//! Realistic Multi-Archetype Mega-Scale Stress Package Root.

pub mod l0;
pub mod l1;
pub mod l2;
pub mod l3;
pub mod stress;

use core::option::{None, Option, Some};
use self::l0::core::mix;

static var SAVED_CLOSURE: Option<fn() -> i64> = None;

pub fn main() -> i64 {
    main_checksum(1234567i64)
}

pub fn main_checksum(seed: i64) -> i64 {
    val r = l3::eval_router(seed);
    val mf = stress::mega_fn::run_mega_fn(seed);
    val gn = stress::generics::run_generics(seed);
    val tr = stress::traits::run_traits(seed);
    mix(mix(r, mf), mix(gn, tr))
}

pub fn hot_leaf(seed: i64) -> i64 {
    l3::eval_hot_leaf(seed)
}

pub fn save_closure(seed: i64) -> i64 {
    val captured = l3::eval_hot_leaf(seed);
    SAVED_CLOSURE = Some(|| mix(captured, l3::eval_hot_leaf(seed)));
    captured
}

pub fn call_saved_closure() -> i64 {
    match SAVED_CLOSURE {
        Some(f) => f(),
        None => -1i64,
    }
}
""",
    )

    # ------------------------------------------------------------------
    # Hot-Reload Patch Spec (verified dynamically via delta + closure invariants!)
    # ------------------------------------------------------------------
    test_seed = 1234567
    hot_leaf_rel = f"src/l2/g{target_grp:03d}/m{target_idx:05d}.kgr"
    hot_leaf_orig = (root / hot_leaf_rel).read_text(encoding="utf-8")
    orig_leaf_salt = l2_salts[target_idx]

    patches = []
    for r in range(spec.reload_rounds):
        new_salt = (orig_leaf_salt + (r + 1) * 19) & 0xFFFF
        patched = hot_leaf_orig.replace(
            f"pub fn leaf_salt() -> i64 {{\n    {orig_leaf_salt}i64\n}}",
            f"pub fn leaf_salt() -> i64 {{\n    {new_salt}i64\n}}",
        )
        patches.append(
            {
                "kind": f"leaf_{r + 1}",
                "file": hot_leaf_rel,
                "content": patched,
                "expect_ok": True,
                "expect_checksum_change": True,
            }
        )

    l0_core_rel = "src/l0/core.kgr"
    l0_core_orig = (root / l0_core_rel).read_text(encoding="utf-8")
    l0_core_patched = l0_core_orig.replace(
        f"pub fn core_salt() -> i64 {{\n    {l0_core_salt}i64\n}}",
        f"pub fn core_salt() -> i64 {{\n    {l0_core_salt + 29}i64\n}}",
    )
    patches.append(
        {
            "kind": "fanout_l0",
            "file": l0_core_rel,
            "content": l0_core_patched,
            "expect_ok": True,
            "expect_checksum_change": True,
        }
    )

    additive_src = (
        patches[spec.reload_rounds - 1]["content"] if spec.reload_rounds > 0 else hot_leaf_orig
    ) + "\npub fn added_helper(z: i64) -> i64 {\n    mix(z, 777i64)\n}\n"
    patches.append(
        {
            "kind": "additive_decl",
            "file": hot_leaf_rel,
            "content": additive_src,
            "expect_ok": True,
            "expect_checksum_change": False,
        }
    )

    invalid_src = additive_src.replace("pub fn leaf_salt() -> i64", "pub fn leaf_salt() -> bool")
    patches.append(
        {
            "kind": "invalid_rollback",
            "file": hot_leaf_rel,
            "content": invalid_src,
            "expect_ok": False,
            "expect_checksum_change": False,
        }
    )

    patch_spec_path = root / "reload_patches.json"
    patch_spec_path.write_text(json.dumps({"seed": test_seed, "patches": patches}), encoding="utf-8")

    gen_ms = (time.perf_counter() - t0) * 1000.0
    return {
        "name": spec.name,
        "mode": spec.mode,
        "root": str(root.resolve()),
        "manifest": str((root / "Kagari.toml").resolve()),
        "patch_spec": str(patch_spec_path.resolve()),
        "seed": test_seed,
        "files": total_files,
        "lines": total_lines,
        "bytes": total_bytes,
        "layers": {"l0": n_l0, "l1": n_l1, "l2": n_l2, "per_l2_loc": per_l2_loc},
        "archetypes": archetype_counts,
        "hot_leaf_archetype": l2_kinds[target_idx],
        "stress": {
            "match_arms": arms,
            "mega_locals": nloc,
            "try_chain": ntry,
            "generics": ngen,
            "trait_impls": ntrait,
        },
        "gen_ms": round(gen_ms, 1),
    }


def run_child(cmd: list[str]) -> tuple[dict, int]:
    with subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True) as child:
        stdout, stderr = child.communicate()
        peak = finish(child)
        if child.returncode != 0:
            raise RuntimeError(
                f"command failed (exit {child.returncode}): {' '.join(cmd)}\n"
                f"--- stdout ---\n{stdout}\n--- stderr ---\n{stderr}"
            )
    return json.loads(stdout.strip().splitlines()[-1]), peak


def build_runner() -> None:
    print("[mega-scale] building release runner example `mega_scale`...", flush=True)
    subprocess.run(
        [
            "cargo",
            "build",
            "--release",
            "-p",
            "kagari",
            "--features",
            "source,stdlib,jit",
            "--example",
            "mega_scale",
        ],
        check=True,
    )


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--steps", nargs="+", default=["100k"], help="LOC steps, e.g. 100k 500k 1m 3m 10m")
    parser.add_argument(
        "--mode",
        choices=["mixed", "mega-fn", "many-mods", "generics"],
        default="mixed",
    )
    parser.add_argument("--lines-per-file", type=int, default=420)
    parser.add_argument("--match-arms", type=int, default=1000)
    parser.add_argument("--mega-locals", type=int, default=250)
    parser.add_argument("--try-chain", type=int, default=120)
    parser.add_argument("--generics", type=int, default=200)
    parser.add_argument("--trait-impls", type=int, default=150)
    parser.add_argument("--reload-rounds", type=int, default=3)
    parser.add_argument("--skip-vm", action="store_true", help="Skip pure VM parity run")
    parser.add_argument("--kapp", action="store_true", help="Also run KAPP export + independent verify + link")
    parser.add_argument("--generate-only", action="store_true", help="Only generate sources, skip running")
    parser.add_argument("--reuse-build", action="store_true", help="Skip cargo build")
    parser.add_argument("--out-dir", type=Path, default=OUT_ROOT)
    args = parser.parse_args()

    if not args.generate_only and not args.reuse_build:
        build_runner()

    reports = []
    for step_tok in args.steps:
        loc = parse_size(step_tok)
        lpf = 140 if args.mode == "many-mods" else args.lines_per_file
        spec = ScaleSpec(
            name=f"{args.mode}-{step_tok}",
            mode=args.mode,
            target_loc=loc,
            lines_per_file=lpf,
            match_arms=args.match_arms * 2 if args.mode == "mega-fn" else args.match_arms,
            mega_locals=args.mega_locals * 2 if args.mode == "mega-fn" else args.mega_locals,
            try_chain=args.try_chain * 2 if args.mode == "mega-fn" else args.try_chain,
            generics=args.generics * 4 if args.mode == "generics" else args.generics,
            trait_impls=args.trait_impls * 4 if args.mode == "generics" else args.trait_impls,
            reload_rounds=args.reload_rounds,
        )
        proj_dir = args.out_dir / spec.name
        meta = generate_project(proj_dir, spec)
        arch_str = " ".join(f"{k}={v}" for k, v in meta["archetypes"].items())
        print(
            f"\n[GEN] {spec.name}: {meta['files']} files | {meta['lines']:,} lines | "
            f"{meta['bytes'] / (1024 * 1024):.2f} MiB | gen={meta['gen_ms']:.1f} ms",
            flush=True,
        )
        print(f"      archetypes: {arch_str} (hot_leaf={meta['hot_leaf_archetype']})", flush=True)
        if args.generate_only:
            reports.append({"meta": meta})
            continue

        expected_checksum = None
        vm_res = None
        if not args.skip_vm:
            vm_cmd = [
                str(EXE.resolve()),
                "run",
                meta["manifest"],
                "--seed",
                str(meta["seed"]),
            ]
            vm_res, vm_peak = run_child(vm_cmd)
            vm_res["os_peak_mib"] = round(vm_peak / (1024 * 1024), 1)
            expected_checksum = vm_res["checksum"]
            print(
                f"[VM ] compile={vm_res['compile_ms']:.1f} ms | cold={vm_res['cold_ms']:.2f} ms | "
                f"warm={vm_res['warm_ms']:.3f} ms | checksum={expected_checksum} | "
                f"peak_rss={vm_res['os_peak_mib']:.1f} MiB",
                flush=True,
            )

        # KAPP export/verify/link BEFORE hot reload mutates files on disk
        kapp_res = None
        if args.kapp:
            kapp_path = args.out_dir / f"{spec.name}.kapp"
            kapp_cmd = [
                str(EXE.resolve()),
                "kapp",
                meta["manifest"],
                str(kapp_path.resolve()),
                "--seed",
                str(meta["seed"]),
            ]
            if expected_checksum is not None:
                kapp_cmd += ["--expected", str(expected_checksum)]
            kapp_res, kapp_peak = run_child(kapp_cmd)
            kapp_res["os_peak_mib"] = round(kapp_peak / (1024 * 1024), 1)
            if expected_checksum is None:
                expected_checksum = kapp_res["checksum"]
            print(
                f"[KAPP] emit={kapp_res['emit_ms']:.1f} ms ({kapp_res['kapp_mib']:.2f} MiB) | "
                f"verify={kapp_res['verify_ms']:.1f} ms | link={kapp_res['link_ms']:.1f} ms | "
                f"run={kapp_res['run_ms']:.2f} ms | parity=OK | peak_rss={kapp_res['os_peak_mib']:.1f} MiB",
                flush=True,
            )

        # Cranelift JIT + differential parity + hot reload patch suite
        jit_cmd = [
            str(EXE.resolve()),
            "run",
            meta["manifest"],
            "--jit",
            "--seed",
            str(meta["seed"]),
            "--reload-spec",
            meta["patch_spec"],
        ]
        if expected_checksum is not None:
            jit_cmd += ["--expected", str(expected_checksum)]
        jit_res, jit_peak = run_child(jit_cmd)
        jit_res["os_peak_mib"] = round(jit_peak / (1024 * 1024), 1)

        reloads_summary = ", ".join(
            f"{r['kind']}={r['ms']:.1f}ms({'ok' if r['ok'] else 'rejected'})"
            for r in jit_res.get("reloads", [])
        )
        speedup = (
            f" ({vm_res['warm_ms'] / max(jit_res['warm_ms'], 0.001):.1f}x vs VM)"
            if vm_res is not None
            else ""
        )
        print(
            f"[JIT] compile={jit_res['compile_ms']:.1f} ms | cold={jit_res['cold_ms']:.2f} ms | "
            f"warm={jit_res['warm_ms']:.3f} ms{speedup} | jit_entries={jit_res['jit_entries']} | "
            f"parity=OK | peak_rss={jit_res['os_peak_mib']:.1f} MiB",
            flush=True,
        )
        print(f"      reloads: {reloads_summary}", flush=True)

        reports.append({"meta": meta, "vm": vm_res, "kapp": kapp_res, "jit": jit_res})

    summary_path = args.out_dir / "summary.json"
    summary_path.parent.mkdir(parents=True, exist_ok=True)
    summary_path.write_text(json.dumps(reports, indent=2), encoding="utf-8")
    print(f"\n[DONE] saved report to {summary_path}", flush=True)


if __name__ == "__main__":
    main()
