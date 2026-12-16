"""Probe cold storage widths or call-site placement outside the AWFY score."""
import argparse
from datetime import datetime, timezone
from itertools import product
import json
from pathlib import Path
from statistics import median
import subprocess
from textwrap import indent
import time

import awfy
from awfy_results import observation
from environment import ROOT, run_metadata
from jit_pair import digest


def source(width: int, rare: bool, scalars: bool = False) -> str:
    root = ROOT / awfy.SUITE
    text = (root / "som/random.kgr").read_text(encoding="utf-8") + "\n"
    text += (root / "micro/storage.kgr").read_text(encoding="utf-8")
    repeat = "val slots = [Tree::Empty; (random.next() % 10 + 1) as u64];"
    build = "self.build_tree_depth(7, random);"
    if any(text.count(piece) != 1 for piece in (repeat, build)):
        raise ValueError("Storage source changed, review the diagnostic transformation")
    # Keep the diagnostic's literal windows and cold branch independent of
    # the official workload's dynamic repeat.
    match = "val slots = match random.next() % 10 + 1 {"
    arms = [f"                {n if n < 10 else '_'} => [{', '.join(['e'] * n)}]" for n in range(1, 11)]
    text = text.replace(repeat, "val e = Tree::Empty;\n            " + match + "\n" +
                        ",\n".join(arms) + "\n            };")
    arm = arms[0] + ","
    if rare:
        # Count seven is the first leaf. Preserve every RNG update.
        text = text.replace(match, """val pick = random.next() % 10 + 1;
            val index = if self.count == 7 { 0 } else { pick };
            val slots = match index {""")
        # Check the actual first leaf after construction. Doing this in the
        # recursive function would perturb the local window being measured.
        text = text.replace(build, f"""var node = self.build_tree_depth(7, random);
        var level = 7;
        while level > 1 {{
            node = match node {{
                Tree::Array(children) => children[0],
                Tree::Empty => {{ return 0; }}
            }};
            level -= 1;
        }}
        val leaf = match node {{
            Tree::Array(slots) => slots,
            Tree::Empty => {{ return 0; }}
        }};
        val length = leaf.len();
        if length != {1 if scalars else width}u64 {{
            return 0;
        }}
        var i = 0u64;
        while i < length {{
            if val Tree::Array(_) = leaf[i] {{
                return 0;
            }}
            i += 1u64;
        }}""")
    helper = ""
    if width and scalars:
        params = ", ".join(f"x{i}: i32" for i in range(width))
        args = ", ".join("pick" if rare and i % 2 else "depth" for i in range(width))
        text = text.replace(arm, f"                0 => cold({args}),\n" + arm)
        # The first draw is 7 and the leaf depth is 1. Check every staged
        # argument, including the ones in the middle of a wide window.
        body = f"if x0 == x{width - 1} {{ [Tree::Empty] }} else {{ [Tree::Empty, Tree::Empty] }}"
        if rare:
            # Keep inference depth independent of the argument count.
            checks = (f"if x{i} != {7 if i % 2 else 1} {{ return []; }}" for i in range(width))
            body = "\n    ".join([*checks, "return [Tree::Empty];"])
        helper = f"\nfn cold({params}) -> [Tree] {{ {body} }}\n"
    elif width:
        cold = "                0 => [" + ", ".join(["e"] * width) + "],\n"
        text = text.replace(arm, cold + arm)
    return text + "\nfn main() -> i32 { run(200) }\n" + helper


def sites_source(width: int, placement: str, rare: bool) -> str:
    """Keep the required call first or last in one function with N call sites."""
    arms = "\n".join(f"    if marker == -{i} {{ value = op(value, delta); }}" for i in range(1, width))
    if placement == "last":
        body = f"""fn run(marker: i32, delta: i32) -> i32 {{
    var value = 0;
{arms}
    var i = 0;
    while i < 15000 {{
        // Required site, 15000 calls.
        value = op(value, delta);
        i += 1;
    }}
    value
}}"""
    else:
        # The required call is outside the loop. A policy favouring every
        # loop would prioritize the cold sites on this placement.
        body = f"""fn step(input: i32, delta: i32, initial: i32) -> i32 {{
    // Required site, 15000 calls.
    var value = op(input, delta);
    var marker = initial;
    while marker < 0 {{
{indent(arms, '    ')}
        marker += 1;
    }}
    value
}}

fn run(initial: i32, delta: i32) -> i32 {{
    var value = 0;
    var marker = initial;
    var i = 0;
    while i < 15000 {{
        value = step(value, delta, marker);
        marker = 0;
        i += 1;
    }}
    value
}}"""
    return f"""fn op(a: i32, b: i32) -> i32 {{ a + b }}

{body}

fn main() -> i32 {{
    if run({-1 if rare else 0}, 3) == {45003 if rare else 45000} {{ 1 }} else {{ 0 }}
}}
"""


def run() -> None:
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("compiler", type=Path, help="release kg")
    parser.add_argument("worker", type=Path, help="saved normal release kagari-bench")
    parser.add_argument("--baseline", type=Path, help="optional second worker on the very same KBC")
    parser.add_argument("--widths", type=int, nargs="+")
    kind = parser.add_mutually_exclusive_group()
    kind.add_argument("--scalars", action="store_true", help="vary cold call arity instead of array length")
    kind.add_argument("--sites", choices=("first", "last"), help="position of the required call among N sites")
    parser.add_argument("--rare", action="store_true", help="take one cold arm per tree or per 15000 required calls")
    parser.add_argument("--check", action="store_true", help="run each observed oracle once without timing")
    parser.add_argument("--pairs", type=int, default=4)
    args = parser.parse_args()
    if args.sites and args.widths is None:
        args.widths = [128, 129]
    if args.widths is None:
        args.widths = [26, 27, 33, 64] if args.scalars else [16, 17, 24, 25, 64]
    if args.pairs < 1 or len(set(args.widths)) != len(args.widths):
        parser.error("provide positive pairs and distinct widths")
    if args.sites and min(args.widths) < 2:
        parser.error("--sites requires a hot and at least one cold call")
    if min(args.widths) < int(args.rare):
        parser.error("width zero omits the arm and is only valid without --rare")
    settings, cases = awfy.options("run", ["--only", "storage", "--full", "--engines", "jit",
                                         "--warmups", "2", "--samples", "5"])
    if args.sites:
        settings.batch_ms = 10
    if args.check:
        args.pairs = 1
        settings.warmups = settings.samples = settings.batch_ms = 0
    # Borrow only the worker's protocol and return-1 oracle. Its size
    # field is the official label, never the diagnostic iteration count.
    iterations = 15000 if args.sites else 200
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%S.%fZ")
    out = ROOT / "target/bench/runs" / f"{stamp}-storage-windows"
    out.mkdir(parents=True)
    print(f"Output: {out}", flush=True)
    workers = {"candidate": args.worker.resolve(strict=True)}
    if args.baseline:
        workers = {"baseline": args.baseline.resolve(strict=True), **workers}
    compiler = args.compiler.resolve(strict=True)
    meta = run_metadata(stamp) | {
        "compiler": str(compiler), "compiler_sha256": digest(compiler),
        "workers": {label: {"path": str(p), "sha256": digest(p)} for label, p in workers.items()},
        "rare": args.rare, "scalars": args.scalars, "sites": args.sites, "iterations": iterations,
        "pairs": args.pairs, "artifacts": {}, "batch_ms": settings.batch_ms,
        "warmups": settings.warmups, "samples": settings.samples, "overflow_checks": "on",
    }
    for width in args.widths:
        path = out / f"{width}.kgr"
        program = sites_source(width, args.sites, args.rare) if args.sites else source(width, args.rare, args.scalars)
        path.write_text(program, encoding="utf-8", newline="\n")
        artifact = path.with_suffix(".kbc")
        start = time.perf_counter()
        subprocess.run([compiler, "build", path, "-o", artifact], cwd=ROOT, check=True)
        elapsed = time.perf_counter() - start
        meta["artifacts"][width] = {"build_seconds": elapsed, "source_sha256": digest(path),
                                    "kbc_sha256": digest(artifact)}
    (out / "metadata.json").write_text(json.dumps(meta, indent=2), encoding="utf-8")

    order = list(product(args.widths, workers))
    rows = []
    times = {key: [] for key in order}
    frames = None
    for pair in range(args.pairs):
        for width, label in order if pair % 2 == 0 else reversed(order):
            artifact = {"storage": out / f"{width}.kbc"}
            text, = awfy.rust_worker(workers[label], "jit", cases, settings, artifact, probe=True)
            row = observation(text, "storage", "jit", cases[0]["input"], settings.samples, batch_ms=settings.batch_ms)
            if args.sites:
                # main and run, the required and rare op calls, and one
                # extra step per iteration when the first site is hot.
                expected = 2 + iterations + int(args.rare) + (iterations if args.sites == "first" else 0)
                if row["frames"]["jit"] != expected:
                    raise ValueError(f"expected {expected} observed JIT frames, got {row['frames']}")
            if frames is None:
                frames = row["frames"]
            if row["route"] != "full-native" or row["frames"] != frames:
                raise ValueError(f"changed logical route at {label} width {width}: {row['frames']}")
            rows.append(row | {"pair": pair, "worker": label, "width": width, "iterations": iterations})
            if not args.check:
                times[width, label].append(median(row["ns"]))
    (out / "results.json").write_text(json.dumps(rows, indent=2), encoding="utf-8")
    if args.check:
        print(f"Checked {len(rows)} observed invocations, frames: {frames}")
        return
    print("worker,width,ms,vs_first,min,max,vs_baseline")
    for (width, label), ns in times.items():
        reference = times[args.widths[0], label]
        ratios = [t / ref for t, ref in zip(ns, reference, strict=True)]
        relative = ""
        if args.baseline and label == "candidate":
            relative = median(t / b for t, b in zip(ns, times[width, "baseline"], strict=True))
        print(label, width, median(ns) / 1e6, median(ratios), min(ratios), max(ratios), relative, sep=",")


if __name__ == "__main__":
    run()
