"""Measure a local reference or scalar window on checked Storage without changing AWFY."""
import argparse
from datetime import datetime, timezone
from itertools import product
import json
from pathlib import Path
from statistics import median
import subprocess
import time

import awfy
from awfy_results import observation
from environment import ROOT, run_metadata
from jit_pair import digest


def source(width: int, rare: bool, scalars: bool = False) -> str:
    root = ROOT / awfy.SUITE
    text = (root / "som/random.kgr").read_text(encoding="utf-8") + "\n"
    text += (root / "micro/storage.kgr").read_text(encoding="utf-8")
    arm = "                1 => [e],"
    match = "val slots = match random.next() % 10 + 1 {"
    if text.count(arm) != 1 or text.count(match) != 1:
        raise ValueError("Storage source changed, review the diagnostic transformation")
    if rare:
        # Count seven is the first leaf. Preserve every RNG update.
        text = text.replace(match, """val pick = random.next() % 10 + 1;
            val index = if self.count == 7 { 0 } else { pick };
            val slots = match index {""")
    helper = ""
    if width and scalars:
        params = ", ".join(f"x{i}: i32" for i in range(width))
        args = ", ".join(["depth"] * width)
        text = text.replace(arm, f"                0 => cold({args}),\n" + arm)
        helper = (f"\nfn cold({params}) -> [Tree] {{ if x0 == x{width - 1} "
                  "{ [Tree::Empty] } else { [Tree::Empty, Tree::Empty] } }\n")
    elif width:
        cold = "                0 => [" + ", ".join(["e"] * width) + "],\n"
        text = text.replace(arm, cold + arm)
    return text + "\nfn main() -> i32 { run(200) }\n" + helper


def run() -> None:
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("compiler", type=Path, help="release kg")
    parser.add_argument("worker", type=Path, help="saved normal release kagari-bench")
    parser.add_argument("--baseline", type=Path, help="optional second worker on the very same KBC")
    parser.add_argument("--widths", type=int, nargs="+")
    parser.add_argument("--scalars", action="store_true", help="vary cold call arity instead of array length")
    parser.add_argument("--rare", action="store_true", help="take the extra arm once per tree")
    parser.add_argument("--pairs", type=int, default=4)
    args = parser.parse_args()
    if args.widths is None:
        args.widths = [26, 27, 33, 64] if args.scalars else [16, 17, 24, 25, 64]
    if args.pairs < 1 or len(set(args.widths)) != len(args.widths):
        parser.error("provide positive pairs and distinct widths")
    if min(args.widths) < int(args.rare):
        parser.error("width zero omits the arm and is only valid without --rare")
    settings, cases = awfy.options("run", ["--only", "storage", "--full", "--engines", "jit",
                                         "--warmups", "2", "--samples", "5"])
    # Only borrow the worker's protocol and oracle. Its label is the
    # official size, while all diagnostic KBC files call run(200).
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
        "rare": args.rare, "scalars": args.scalars, "iterations": 200, "pairs": args.pairs, "artifacts": {},
        "warmups": settings.warmups, "samples": settings.samples, "overflow_checks": "on",
    }
    for width in args.widths:
        path = out / f"{width}.kgr"
        path.write_text(source(width, args.rare, args.scalars), encoding="utf-8", newline="\n")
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
            row = observation(text, "storage", "jit", cases[0]["input"], settings.samples)
            if frames is None:
                frames = row["frames"]
            if row["route"] != "full-native" or row["frames"] != frames:
                raise ValueError(f"changed logical route at {label} width {width}: {row['frames']}")
            rows.append(row | {"pair": pair, "worker": label, "width": width, "iterations": 200})
            times[width, label].append(median(row["ns"]))
    (out / "results.json").write_text(json.dumps(rows, indent=2), encoding="utf-8")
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
