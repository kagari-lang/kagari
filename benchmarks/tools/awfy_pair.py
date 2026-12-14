"""Interleave two saved Kagari workers on identical full-size AWFY inputs."""
import hashlib
import json
from datetime import datetime, timezone
from pathlib import Path
from statistics import geometric_mean, median
import sys

import awfy
from awfy_results import observation, summarize
from environment import ROOT, run_metadata


def run(before: Path, after: Path, argv: list[str]) -> None:
    args, cases = awfy.options("run", argv)
    if args.scale != "full" or args.baseline or set(args.engines) - {"vm", "jit"}:
        raise ValueError("use --full with vm, jit or both and two saved workers")
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%S.%fZ")
    out = ROOT / "target/bench/runs" / f"{stamp}-awfy-pair"
    out.mkdir(parents=True)
    print(f"Output: {out}", flush=True)
    workers = {"A": before.resolve(), "B": after.resolve()}
    # Capture the driving checkout separately. Neither worker is built here.
    meta = {"driver": run_metadata(stamp), "settings": vars(args), "cases": cases}
    artifacts = {}
    for label, worker in workers.items():
        info = {"path": str(worker), "binary_sha256": hashlib.sha256(worker.read_bytes()).hexdigest(),
                "cases": cases}
        artifacts[label] = awfy.prepare(worker, info, args)
        meta[label] = info
    mismatches = [name for name in artifacts["A"] if
                  meta["A"]["cache"][name]["artifact_sha256"] != meta["B"]["cache"][name]["artifact_sha256"]]
    (out / "metadata.json").write_text(json.dumps(meta, indent=2), encoding="utf-8")
    if mismatches:
        raise ValueError(f"different artifacts for {mismatches}, compare compiler changes separately")

    records = {"A": [], "B": []}
    for process in range(args.runs):
        for ordinal, case in enumerate(cases):
            name = case["name"]
            for engine in args.engines:
                order = "AB" if (ordinal + process) % 2 == 0 else "BA"
                for label in order:
                    probe = engine == "jit" or process == 0
                    print(f"{process + 1}/{args.runs} {name} {engine} {label}", flush=True)
                    text, = awfy.rust_worker(workers[label], engine, [case], args, artifacts[label], probe)
                    (out / f"{name}-{engine}-{process}-{label}.log").write_text(text, encoding="utf-8")
                    row = observation(text, name, engine, case["input"], args.samples, probe=probe)
                    records[label].append(row | {"process": process})
                    if row["route"] not in {"vm", "full-native"}:
                        raise ValueError(f"{name} {engine} {label} used {row['route']}")
    names = [case["name"] for case in cases]
    summaries = [summarize(rows, names, args.engines, args.runs)[0] for rows in records.values()]
    print("engine,case,A_ms,B_ms,B_over_A,min,max")
    ratios = {engine: [] for engine in args.engines}
    for a, b in zip(*summaries, strict=True):
        paired = [y / x for x, y in zip(a["process_ns"], b["process_ns"], strict=True)]
        ratios[a["engine"]].append(median(paired))
        print(a["engine"], a["name"], a["median_ns"] / 1e6, b["median_ns"] / 1e6,
              median(paired), min(paired), max(paired), sep=",")
    if len(names) == 14:
        for engine, values in ratios.items():
            print(engine, "all", "", "", geometric_mean(values), "", "", sep=",")
    (out / "results.json").write_text(json.dumps(records, indent=2), encoding="utf-8")


if __name__ == "__main__":
    if len(sys.argv) < 3:
        raise SystemExit("awfy_pair.py WORKER_A WORKER_B --full [--engines vm,jit] [--only ...]")
    run(Path(sys.argv[1]), Path(sys.argv[2]), sys.argv[3:])
