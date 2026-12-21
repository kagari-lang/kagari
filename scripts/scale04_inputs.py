"""Materialize one immutable scale-04 input and apply isolated edits to copies.

The legacy mixed generator is the only producer of business bodies. Split
layouts move L0/L1 and stress into rules, partition L2 at module boundaries
and keep the same sampled L3 router in both applications. Each application
also calls every L2 evaluator once through broad_trace. File and body controls
regroup the same logical modules or statements, without changing the business
program. Generate outside measured windows and copy before editing.
"""
from __future__ import annotations

from collections import defaultdict
import json
from pathlib import Path
from tempfile import TemporaryDirectory

from mega_scale import ScaleSpec, generate_project, write_text


EDITS = (
    "leaf", "fanout_l0", "additive_decl", "invalid_rollback", "private",
    "signature", "constant", "generic", "trait", "specialization",
)
FACTORS = ("files", "body", "generics", "traits", "depth", "fanout", "prefix", "refs")
ROOTS = ("game", "viewer")


def _controls(factor: str) -> dict:
    if factor != "base" and factor.removesuffix("2") not in FACTORS:
        raise ValueError(f"unknown scale factor {factor}")

    def level(name, base, medium, large):
        return medium if factor == name else large if factor == name + "2" else base

    return {
        "inline_stride": level("files", 0, 2, 1),
        "statements_per_body": level("body", 16, 64, 256),
        "generic_types": level("generics", 1, 8, 64),
        "trait_providers": level("traits", 8, 16, 32),
        "relays": level("depth", 0, 1, 2),
        "consumers": level("fanout", 2, 4, 8),
        "prefix_bytes": level("prefix", 8, 128, 2048),
        "live_refs": level("refs", 4, 5, 8),
    }


def _probes(c: dict) -> str:
    """Fixed consumer tests for supplier edits and independent F controls."""
    parts = ["""use crate::l0::core::mix;

pub const RATE: i64 = 7;
fn private_bonus() -> i64 { 11i64 }
pub fn adjust(seed: i64) -> i64 { seed + private_bonus() }
pub fn apply<T>(tag: T, value: i64) -> i64 { value + 13i64 }

pub trait Choice { fn score(self) -> i64; }
struct First {}
struct Second {}
impl Choice for First { fn score(self) -> i64 { 17i64 } }
pub fn selected() -> i64 {
    val picked: Choice = First {};
    picked.score()
}
"""]
    prefix = "p" * c["prefix_bytes"]
    names = [f"UNIT{i}" for i in range(128)]
    parts.append(f"mod {prefix} {{\n")
    parts.extend(f"    pub const {name}: i64 = {i};\n" for i, name in enumerate(names))
    parts.append("}\n" + f"use self::{prefix}::{{{', '.join(names)}}};\n")
    parts.append("pub trait Marker {}\n")
    for i in range(c["trait_providers"]):
        parts.append(f"""mod source{i} {{
    use super::Marker;
    struct Tag {{}}
    impl Marker for Tag {{}}
}}
use self::source{i} as _;
""")
    parts.extend(f"struct Kind{i} {{}}\n" for i in range(64))
    parts.append("fn demand(seed: i64) -> i64 {\n    var x = seed;\n")
    for i in range(64):
        tag = f"Kind{i % c['generic_types']}"
        parts.append(f"    x = apply::<{tag}>({tag} {{}}, x);\n")
    parts.append("    x\n}\n")

    # Same calls and total slot population. Move only the last construction
    # group across the straight-line region, and read every field afterwards.
    parts.append("struct RefCell { val item: i64 }\nfn hold(seed: i64) -> i64 {\n")
    refs = [f"    val r{i} = RefCell {{ item: {i}i64 }};\n" for i in range(8)]
    parts.extend(refs[:c["live_refs"]])
    parts.append("    var x = seed;\n")
    parts.extend(f"    x = mix(x, {i}i64);\n" for i in range(256))
    parts.extend(refs[c["live_refs"]:])
    parts.append("    x + " + " + ".join(f"r{i}.item" for i in range(8)) + "\n}\n")

    width = c["statements_per_body"]
    chunks = range(0, 256, width)
    for start in chunks:
        parts.append(f"fn part{start}(seed: i64) -> i64 {{\n    var x = seed;\n")
        parts.extend(f"    x = mix(x, {i}i64);\n" for i in range(start, start + width))
        parts.append("    x\n}\n")
    parts.append("pub fn controls(seed: i64) -> i64 {\n    var x = hold(demand(seed));\n")
    parts.extend(f"    x = part{start}(x);\n" for start in chunks)
    parts.append("    x + UNIT127\n}\n")
    return "".join(parts)


def _trace(indices: list[int], supplier: str, uses_adjust: bool) -> str:
    parts = [f"use {supplier}::probe;\n"] if uses_adjust else []
    starts = range(0, len(indices), 64)
    for start in starts:
        parts.append(f"fn batch{start}(seed: i64) -> i64 {{\n    var acc = 0i64;\n")
        for i in indices[start:start + 64]:
            parts.append(f"    acc += crate::l2::g{i // 100:03d}::m{i:05d}::eval(seed);\n")
        parts.append("    acc\n}\n")
    initial = "probe::adjust(seed) + probe::RATE" if uses_adjust else "0i64"
    parts.append(f"pub fn run(seed: i64) -> i64 {{\n    var acc = {initial};\n")
    parts.extend(f"    acc += batch{start}(seed);\n" for start in starts)
    parts.append("    acc\n}\n")
    return "".join(parts)


def _app(base: Path, name: str, branches: list[str], split: bool) -> str:
    source = (base / "lib.kgr").read_text(encoding="utf8")
    if split:
        for module in ("l0", "l1", "l2", "stress"):
            source = source.replace(f"pub mod {module};\n", "")
        source = source.replace("use self::l0::core::mix;", "use combat::{mix, stress, probe};")
        source += "".join(f"use {branch}::trace as trace_{branch};\n" for branch in branches)
    else:
        source += "pub mod probe;\n" + "".join(f"mod trace_{branch};\n" for branch in branches)
    source += "\npub fn broad_trace(seed: i64) -> i64 {\n"
    source += "    var acc = probe::selected() + probe::controls(seed);\n"
    source += "".join(f"    acc += trace_{branch}::run(seed);\n" for branch in branches)
    tag = 1 if name == "game" else 2
    return source + f"    probe::apply::<i64>({tag}i64, acc + {tag}i64)\n}}\n"


def _project(root: Path, base: Path, count: int, split: bool, c: dict) -> dict:
    packages = {}
    supplier = "rules" if split else "crate"
    if split:
        packages[supplier] = []
        for i in range(c["relays"]):
            relay = f"relay{i}"
            packages[relay] = [supplier]
            write_text(root / relay / "src/lib.kgr", f"pub use {supplier}::{{l0, l1, stress, probe}};\n")
            supplier = relay

    branches = ["combat", "inventory"] + [f"branch{i}" for i in range(2, c["consumers"])]
    if split:
        packages.update({branch: [supplier] for branch in branches})
    packages.update({name: branches if split else [] for name in ROOTS})
    for package, deps in packages.items():
        manifest = f'[package]\nname = "{package}"\nversion = "0.1.0"\n'
        if deps:
            manifest += "\n[dependencies]\n"
            manifest += "".join(f'{dep} = {{ path = "../{dep}" }}\n' for dep in deps)
        write_text(root / package / "Kagari.toml", manifest)
    if split:
        write_text(root / "Kagari.toml", f'[workspace]\nmembers = {json.dumps(list(packages))}\ndefault-members = ["game"]\n')
        write_text(root / "rules/src/lib.kgr", "pub mod l0;\npub mod l1;\npub mod stress;\npub mod probe;\n")
    for name in ("rules",) if split else ROOTS:
        src = root / name / "src"
        for folder in ("l0", "l1", "stress"):
            for rel in [Path(f"{folder}.kgr"), *(p.relative_to(base) for p in (base / folder).glob("*.kgr"))]:
                write_text(src / rel, (base / rel).read_text(encoding="utf8"))
        write_text(src / "probe.kgr", _probes(c))

    groups = defaultdict(lambda: defaultdict(list))
    router = (base / "l3.kgr").read_text(encoding="utf8")
    if split:
        router = router.replace("crate::l0::core::mix", "combat::mix")
    for b, branch in enumerate(branches):
        indices = list(range(b, count, len(branches)))
        if split:
            write_text(root / branch / "src/lib.kgr",
                       f"pub use {supplier}::{{l0::core::mix, stress, probe}};\npub mod l2;\npub mod trace;\n")
        for name in (branch,) if split else ROOTS:
            src = root / name / "src"
            trace_name = "trace" if split else f"trace_{branch}"
            write_text(src / f"{trace_name}.kgr", _trace(indices, supplier, b < 2))
            for i in indices:
                group, module = f"g{i // 100:03d}", f"m{i:05d}"
                rel = Path(f"l2/{group}/{module}.kgr")
                body = (base / rel).read_text(encoding="utf8")
                if split:
                    body = body.replace("use crate::", f"use {supplier}::")
                    path = f"l2::{group}::{module};"
                    router = router.replace(f"crate::{path}", f"{branch}::{path}")
                stride = c["inline_stride"]
                if stride and (i // len(branches)) % stride == 0 and i != count - 1:
                    decl = f"pub mod {module} {{\n{body}}}\n"
                else:
                    decl = f"pub mod {module};\n"
                    write_text(src / rel, body)
                groups[name][group].append((i, decl))
    for name, modules in groups.items():
        src = root / name / "src"
        write_text(src / "l2.kgr", "".join(f"pub mod {g};\n" for g in sorted(modules)))
        for g, rows in modules.items():
            write_text(src / f"l2/{g}.kgr", "".join(row for _, row in sorted(rows)))
    for name in ROOTS:
        write_text(root / name / "src/l3.kgr", router)
        write_text(root / name / "src/lib.kgr", _app(base, name, branches, split))
        if not split:
            write_text(root / name / "reload_patches.json",
                       (base.parent / "reload_patches.json").read_text(encoding="utf8"))
    return packages


def generate(root: Path, loc: int, layout: str, factor="base") -> dict:
    """Generate a fresh case. Physical file and line totals include both roots."""
    if layout not in ("single", "split", "pairs"):
        raise ValueError(layout)
    c = _controls(factor)
    if layout == "single" and (c["relays"] or c["consumers"] != 2):
        raise ValueError("package topology controls require a split graph")
    root.mkdir(parents=True, exist_ok=False)
    spec = ScaleSpec("mixed", "mixed", loc, 420, 1000, 250, 120, 200, 150, 3)
    with TemporaryDirectory(dir=root) as staging:
        base = Path(staging) / "original"
        meta = generate_project(base, spec)
        business = meta["lines"] - (base / "Kagari.toml").read_bytes().count(b"\n")
        packages = _project(root, base / "src", meta["layers"]["l2"], layout != "single", c)

    sizes = {}
    for package in packages:
        size = sizes[package] = {"lines": 0, "bytes": 0, "files": 0}
        for path in (root / package / "src").rglob("*.kgr"):
            data = path.read_bytes()
            size["files"] += 1
            size["lines"] += data.count(b"\n")
            size["bytes"] += len(data)
    totals = {key: sum(size[key] for size in sizes.values()) for key in ("lines", "bytes", "files")}
    return {
        **totals, "business_lines": business,
        "glue_lines": totals["lines"] - business * (2 if layout == "single" else 1),
        "manifest_lines": sum(p.read_bytes().count(b"\n") for p in root.rglob("Kagari.toml")),
        "packages": packages, "package_sizes": sizes, "roots": list(ROOTS),
        "edges": sum(map(len, packages.values())), "archetypes": meta["archetypes"],
        "seed": spec.seed, "execution_seed": meta["seed"], "controls": c,
    }


def apply_edit(root: Path, edit: str) -> list[str]:
    """Change only the intended witness, rejecting mismatched or repeated patches."""
    if edit not in EDITS:
        raise ValueError(edit)
    split = (root / "rules").is_dir()
    suppliers = ("rules",) if split else ROOTS
    changes = {}

    def replace(path: Path, old: str, new: str) -> None:
        source = path.read_text(encoding="utf8")
        if source.count(old) != 1 or old == new or path in changes:
            raise ValueError(f"unexpected {edit} input: {path}")
        changes[path] = source.replace(old, new)

    if edit in ("leaf", "additive_decl", "invalid_rollback"):
        for name in (None,) if split else ROOTS:
            leaves = (root.glob("*/src/l2/g*/m*.kgr") if split
                      else (root / name / "src/l2").glob("g*/m*.kgr"))
            index, path = max((int(p.stem[1:]), p) for p in leaves)
            salt = (index * 13 + 5) & 0xffff
            old = f"pub fn leaf_salt() -> i64 {{\n    {salt}i64\n}}"
            if edit == "leaf":
                new = old.replace(f"{salt}i64", f"{(salt + 19) & 0xffff}i64")
            elif edit == "invalid_rollback":
                new = old.replace("-> i64", "-> bool")
            else:
                if "added_helper" in path.read_text(encoding="utf8"):
                    raise ValueError("addition already present")
                new = old + "\n\npub fn added_helper(z: i64) -> i64 {\n    mix(z, 777i64)\n}"
            replace(path, old, new)
    elif edit == "fanout_l0":
        for name in suppliers:
            replace(root / name / "src/l0/core.kgr", "    17i64\n", "    46i64\n")
    elif edit == "specialization":
        replace(root / "viewer/src/lib.kgr", "probe::apply::<i64>(2i64, acc + 2i64)",
                "probe::apply::<bool>(true, acc + 3i64)")
    else:
        old, new = {
            "private": ("private_bonus() -> i64 { 11i64 }", "private_bonus() -> i64 { 19i64 }"),
            "constant": ("RATE: i64 = 7;", "RATE: i64 = 29;"),
            "generic": ("value + 13i64", "value + 23i64"),
            "trait": ("pub fn selected() -> i64 {\n    val picked: Choice = First {};",
                      "impl Choice for Second { fn score(self) -> i64 { 31i64 } }\n"
                      "pub fn selected() -> i64 {\n    val picked: Choice = Second {};"),
            "signature": ("adjust(seed: i64) -> i64 { seed + private_bonus() }",
                          "adjust(seed: i64, delta: i64) -> i64 { seed + private_bonus() + delta }"),
        }[edit]
        for name in suppliers:
            replace(root / name / "src/probe.kgr", old, new)
        if edit == "signature":
            for path in root.glob("*/src/trace*.kgr"):
                if split and path.parent.parent.name not in ("combat", "inventory"):
                    continue
                replace(path, "probe::adjust(seed)", "probe::adjust(seed, 5i64)")

    for path, body in changes.items():
        write_text(path, body)
    return sorted(path.relative_to(root).as_posix() for path in changes)
