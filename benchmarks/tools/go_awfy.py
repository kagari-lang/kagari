"""Compare checked Kagari JIT, Go and optional HotSpot at official AWFY sizes."""
import argparse
from datetime import datetime, timezone
import hashlib
import json
import os
import re
from pathlib import Path
from statistics import geometric_mean, median
import subprocess
import time

import awfy
import java_awfy
from awfy_results import observation, summarize
from environment import ROOT, run_metadata

SOURCE = ROOT / awfy.SUITE / "go"


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def rap_document():
    source = (java_awfy.JAVA / "Json.java").read_text(encoding="utf-8")
    literal, = re.findall(r'rapBenchmarkMinified\s*=\s*(".*");', source)
    document = json.loads(literal)
    kagari = (SOURCE.parent / "macro/json.kgr").read_text(encoding="utf-8")
    parts = re.findall(r'val part\d+ = r##"(.*)"##;', kagari)
    if document != "".join(parts) or len(json.loads(document)["operations"]) != 156:
        raise ValueError("review the pinned Java and Kagari RAP inputs")
    return document.encode("ascii")


def build(out, label, width, metadata):
    directory = out / label
    directory.mkdir()
    rap = directory / "rap.json"
    rap.write_bytes(rap_document())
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
    metadata[label] = dict(files=files, rap_sha256=digest(rap), cold_width=width, build=cmd,
                           build_seconds=time.perf_counter() - start, sha256=digest(exe))
    return exe


def report(records, cases, engines, runs):
    rows, _ = summarize(records, [c["name"] for c in cases], engines, runs)
    times = {(row["name"], row["engine"]): row["process_ns"] for row in rows}
    target = engines[-1]
    for ref in engines[:-1]:
        ratios = {"micro": [], "macro": []}
        print(f"case,{ref}_ms,{target}_ms,{target}_over_{ref},min,max")
        for case in cases:
            name = case["name"]
            left, right = times[name, ref], times[name, target]
            pairs = [y / x for x, y in zip(left, right, strict=True)]
            ratios[case["group"]].append(median(pairs))
            print(name, median(left) / 1e6, median(right) / 1e6,
                  median(pairs), min(pairs), max(pairs), sep=",")
        ratios["all"] = ratios["micro"] + ratios["macro"]
        for group, count in (("micro", 9), ("macro", 5), ("all", 14)):
            if len(ratios[group]) == count:
                print(f"local-{group}", "", "", geometric_mean(ratios[group]), "", "", sep=",")


def main():
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("worker", nargs="?", type=Path, help="saved release kagari-bench")
    parser.add_argument("--check", action="store_true", help="one full oracle check and Go memory counters")
    parser.add_argument("--runs", type=int, help="fresh rounds (4 for pairs, 3 with Java)")
    parser.add_argument("--java", action="store_true", help="include HotSpot, 30 warmups and 11 samples")
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument("--refs", action="store_true", help="pair pointer-slot Storage with Kagari only")
    modes.add_argument("--windows", action="store_true", help="Go-only 16/17 cold branches with run(200)")
    modes.add_argument("--group", choices=("micro", "macro"), help="limit comparisons to one group")
    args = parser.parse_args()
    if args.java and (not args.worker or args.refs or args.windows):
        parser.error("--java requires a Kagari worker and ordinary layouts")
    if (args.windows and args.worker) or not (args.worker or args.windows or args.check):
        parser.error("provide a saved Kagari worker for timed pairs, omit it for --windows")
    if os.getenv("GOGC", "").lower() == "off":
        parser.error("use normal Go collection")
    selected = ["--only", "storage"] if args.windows or args.refs else []
    if args.group:
        selected = ["--group", args.group]
    runs = args.runs if args.runs is not None else (3 if args.java else 4)
    timing = ["--warmups", "30", "--samples", "11"] if args.java else []
    if args.windows:
        timing = ["--samples", "5"]
    settings, cases = awfy.options("run", ["--full", "--engines", "jit", "--runs", str(runs),
                                          *timing, *selected])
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
    if args.java:
        workers["java-jit"], meta["java"] = java_awfy.prepare()
    if args.worker:
        exe = args.worker.resolve(strict=True)
        meta["jit"] = dict(cases=cases, path=str(exe), binary_sha256=digest(exe))
        artifacts = awfy.prepare(exe, meta["jit"], settings)
        workers["jit"] = exe
    engines = list(workers)
    meta["engines"] = engines
    (out / "metadata.json").write_text(json.dumps(meta, indent=2), encoding="utf-8")

    start = time.perf_counter()
    records = []
    for process in range(settings.runs):
        for engine, group in awfy.schedule(cases, engines, process, settings.scale):
            case, = group
            name, size = case["name"], case["input"]
            print(process + 1, name, engine, flush=True)
            stem = out / f"{process}-{name}-{engine}"
            if engine == "jit":
                text, = awfy.rust_worker(workers[engine], engine, [case], settings, artifacts, probe=True)
            elif engine == "java-jit":
                cmd = java_awfy.worker(workers[engine], engine, case["java"], size, settings.warmups,
                                       settings.samples, settings.batch_ms, case["passes"])
                text = subprocess.check_output(cmd, cwd=ROOT, text=True, encoding="utf-8")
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
    meta["worker_wall_seconds"] = time.perf_counter() - start
    (out / "metadata.json").write_text(json.dumps(meta, indent=2), encoding="utf-8")
    (out / "results.json").write_text(json.dumps(records, indent=2), encoding="utf-8")
    if not args.check:
        report(records, cases, engines, settings.runs)


if __name__ == "__main__":
    main()
