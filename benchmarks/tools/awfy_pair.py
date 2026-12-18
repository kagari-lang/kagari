"""Interleave two saved Kagari workers on identical full-size AWFY inputs."""
import hashlib
import json
from copy import copy
from datetime import datetime, timezone
from pathlib import Path
from statistics import geometric_mean, median
import sys
import time

import awfy
from awfy_results import observation, summarize
from environment import ROOT, run_metadata


def run(before: Path, after: Path, argv: list[str]) -> None:
    args, cases = awfy.options("run", argv, pair=True)
    if args.scale != "full" or args.baseline or set(args.engines) - {"vm", "jit"}:
        raise ValueError("use --full with vm, jit or both and two saved workers")
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%S.%fZ")
    out = ROOT / "target/bench/runs" / f"{stamp}-awfy-pair"
    out.mkdir(parents=True)
    print(f"Output: {out}", flush=True)
    workers = {"A": before.resolve(), "B": after.resolve()}
    settings = {"A": args, "B": copy(args)}
    if args.compare_overflow:
        settings["B"].overflow_checks = "off"
    # Capture the driving checkout separately. Neither worker is built here.
    meta = {"driver": run_metadata(stamp), "settings": vars(args), "cases": cases}
    artifacts = {}
    for label, worker in workers.items():
        info = {"path": str(worker), "binary_sha256": hashlib.sha256(worker.read_bytes()).hexdigest(),
                "cases": cases, "overflow_checks": settings[label].overflow_checks}
        if args.compare_overflow and label == "B" and info["binary_sha256"] != meta["A"]["binary_sha256"]:
            raise ValueError("--compare-overflow requires identical worker binaries")
        artifacts[label] = awfy.prepare(worker, info, settings[label])
        meta[label] = info
    mismatches = [name for name in artifacts["A"] if
                  meta["A"]["cache"][name]["artifact_sha256"] != meta["B"]["cache"][name]["artifact_sha256"]]
    (out / "metadata.json").write_text(json.dumps(meta, indent=2), encoding="utf-8")
    if any(meta["A"]["cache"][n]["input_sha256"] != meta["B"]["cache"][n]["input_sha256"]
           for n in artifacts["A"]):
        raise ValueError("different sources between builds")
    if args.compare_overflow:
        if len(mismatches) != len(cases):
            raise ValueError("expected distinct checked and wrapping artifacts for every case")
        print("Same worker with overflow checks on (A) and off (B)", flush=True)
    elif args.compare_producers:
        print(f"Checked producer comparison. Different artifacts for {mismatches}", flush=True)
    elif mismatches:
        raise ValueError(f"different artifacts for {mismatches}, compare compiler changes separately")

    records = collect(out, cases, settings, workers, artifacts)
    paired_summary(records, cases, args)
    (out / "results.json").write_text(json.dumps(records, indent=2), encoding="utf-8")


def collect(out, cases, settings, workers, artifacts, *, deadline=None):
    """Run each official input in isolation. Reverse each live pair in the next round."""
    args = settings["B"]
    records = {label: [] for label in workers}
    for process in range(args.runs):
        for ordinal, case in enumerate(cases):
            name = case["name"]
            for engine in args.engines:
                order = list(workers)
                if (ordinal + process) % 2:
                    order.reverse()
                for label in order:
                    probe = engine == "jit" or process == 0
                    print(f"{process + 1}/{args.runs} {name} {engine} {label}", flush=True)
                    start = time.monotonic()
                    text, = awfy.rust_worker(workers[label], engine, [case], settings[label], artifacts[label],
                                             probe, deadline=deadline)
                    elapsed = time.monotonic() - start
                    (out / f"{name}-{engine}-{process}-{label}.log").write_text(text, encoding="utf-8")
                    row = observation(text, name, engine, case["input"], args.samples, probe=probe)
                    records[label].append(row | {"process": process, "wall_seconds": elapsed})
                    if row["route"] not in {"vm", "full-native"}:
                        raise ValueError(f"{name} {engine} {label} used {row['route']}")
    return records


def paired_summary(records, cases, args):
    names = [case["name"] for case in cases]
    summaries = [summarize(records[k], names, args.engines, args.runs)[0] for k in ("A", "B")]
    print("engine,case,A_ms,B_ms,B_over_A,min,max")
    ratios = {engine: [] for engine in args.engines}
    rows = []
    for a, b in zip(*summaries, strict=True):
        paired = [y / x for x, y in zip(a["process_ns"], b["process_ns"], strict=True)]
        ratios[a["engine"]].append(median(paired))
        rows.append(dict(name=a["name"], engine=a["engine"], before_ns=a["median_ns"],
                         after_ns=b["median_ns"], ratios=paired, ratio=median(paired)))
        print(a["engine"], a["name"], a["median_ns"] / 1e6, b["median_ns"] / 1e6,
              median(paired), min(paired), max(paired), sep=",")
    if len(names) == 14:
        for engine, values in ratios.items():
            print(engine, "all", "", "", geometric_mean(values), "", "", sep=",")
    return rows


if __name__ == "__main__":
    if len(sys.argv) < 3:
        raise SystemExit("awfy_pair.py WORKER_A WORKER_B --full [--engines vm,jit] [--only ...] "
                         "[--compare-overflow | --compare-producers]")
    run(Path(sys.argv[1]), Path(sys.argv[2]), sys.argv[3:])
