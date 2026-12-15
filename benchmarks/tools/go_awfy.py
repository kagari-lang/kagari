"""Pair a saved checked Kagari JIT worker with local Go ports of all nine AWFY micro cases."""
import argparse
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
from statistics import geometric_mean, median
import subprocess
import time

import awfy
from awfy_results import observation, summarize
from environment import ROOT, run_metadata

SOURCE = ROOT / awfy.SUITE / "go"


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def build(out, label, width, metadata):
    directory = out / label
    directory.mkdir()
    files = {}
    for source in sorted(SOURCE.glob("*.go")):
        target = directory / source.name
        text = source.read_text(encoding="utf-8")
        if width and source.name == "micro.go":
            marker = "const coldWidth = 0"
            if text.count(marker) != 1:
                raise ValueError("review the Storage cold arm before rebuilding")
            text = text.replace(marker, f"const coldWidth = {width}")
        target.write_text(text, encoding="utf-8")
        files[target.name] = digest(target)
    exe = directory / ("worker.exe" if os.name == "nt" else "worker")
    cmd = ["go", "build", "-trimpath", "-o", exe.name, *files]
    start = time.perf_counter()
    subprocess.run(cmd, cwd=directory, check=True)
    metadata[label] = dict(files=files, cold_width=width, build=cmd,
                           build_seconds=time.perf_counter() - start, sha256=digest(exe))
    return exe


def report(records, names, engines, runs):
    rows, _ = summarize(records, names, engines, runs)
    pairs = []
    a, b = engines
    print(f"case,{a}_ms,{b}_ms,{b}_over_{a},min,max")
    for left, right in zip(rows[::2], rows[1::2], strict=True):
        ratios = [y / x for x, y in zip(left["process_ns"], right["process_ns"], strict=True)]
        pairs.append(median(ratios))
        print(left["name"], left["median_ns"] / 1e6, right["median_ns"] / 1e6,
              median(ratios), min(ratios), max(ratios), sep=",")
    if len(pairs) == 9:
        print("local-micro-only", "", "", geometric_mean(pairs), "", "", sep=",")


def main():
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("worker", nargs="?", type=Path, help="saved release kagari-bench")
    parser.add_argument("--check", action="store_true", help="one full oracle check and Go memory counters")
    parser.add_argument("--runs", type=int, default=4)
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument("--refs", action="store_true", help="pair pointer-slot Storage with Kagari only")
    modes.add_argument("--windows", action="store_true", help="Go-only 16/17 cold branches with run(200)")
    args = parser.parse_args()
    if (args.windows and args.worker) or not (args.worker or args.windows or args.check):
        parser.error("provide a saved Kagari worker for timed pairs, omit it for --windows")
    if os.getenv("GOGC", "").lower() == "off":
        parser.error("use normal Go collection")
    selected = ["--only", "storage"] if args.windows or args.refs else ["--group", "micro"]
    settings, cases = awfy.options("run", ["--full", "--engines", "jit", "--runs", str(args.runs),
                                          "--samples", "5" if args.windows else "3", *selected])
    if args.check:
        settings.runs, settings.warmups, settings.samples = 1, 0, 0
    if args.windows:
        cases[0]["input"] = 200
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%S.%fZ")
    out = ROOT / "target/bench/runs" / f"{stamp}-go-awfy"
    out.mkdir(parents=True)
    print(f"Output {out}", flush=True)
    go_env = ["GOVERSION", "GOOS", "GOARCH", "GOFLAGS", "GOEXPERIMENT", "GOAMD64", "GOARM64", "CGO_ENABLED"]
    meta = dict(driver=run_metadata(stamp), driver_sha256=digest(Path(__file__)), cases=cases,
                settings=dict(runs=settings.runs, warmups=settings.warmups, samples=settings.samples,
                              scale="storage-cold-200" if args.windows else "full",
                              overflow_checks=settings.overflow_checks if args.worker else None),
                go_toolchain=json.loads(subprocess.check_output(["go", "env", "-json", *go_env])),
                runtime={k: os.environ.get(k) for k in ("GOGC", "GOMAXPROCS", "GOMEMLIMIT", "GODEBUG")})
    widths = {"go16": 16, "go17": 17} if args.windows else {"go-refs" if args.refs else "go": 0}
    workers = {k: build(out, k, width, meta) for k, width in widths.items()}
    if args.worker:
        exe = args.worker.resolve(strict=True)
        meta["jit"] = dict(cases=cases, path=str(exe), binary_sha256=digest(exe))
        artifacts = awfy.prepare(exe, meta["jit"], settings)
        workers["jit"] = exe
    engines = list(workers)
    meta["engines"] = engines
    (out / "metadata.json").write_text(json.dumps(meta, indent=2), encoding="utf-8")

    records = []
    for process in range(settings.runs):
        for ordinal, case in enumerate(cases):
            name, size = case["name"], case["input"]
            for engine in engines if (process + ordinal) % 2 == 0 else reversed(engines):
                print(process + 1, name, engine, flush=True)
                stem = out / f"{process}-{name}-{engine}"
                if engine == "jit":
                    text, = awfy.rust_worker(workers[engine], engine, [case], settings, artifacts, probe=True)
                else:
                    key = "storage-refs" if args.refs or args.windows else name
                    cmd = [workers[engine], key, str(size), str(settings.warmups), str(settings.samples)]
                    with stem.with_suffix(".stderr.log").open("wb") as log:
                        text = subprocess.check_output(cmd, text=True, stderr=log, encoding="utf-8")
                stem.with_suffix(".log").write_text(text, encoding="utf-8")
                row = observation(text, name, engine, size, settings.samples)
                if engine == "jit" and row["route"] != "full-native":
                    raise ValueError(f"{name} used {row['route']}")
                records.append(row | {"process": process})
    (out / "results.json").write_text(json.dumps(records, indent=2), encoding="utf-8")
    if not args.check:
        report(records, [case["name"] for case in cases], engines, settings.runs)


if __name__ == "__main__":
    main()
