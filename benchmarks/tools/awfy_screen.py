"""Bounded full-input VM and JIT checks, with separate opt-in precision runs."""
import argparse
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import shutil
from statistics import geometric_mean
import subprocess
from tempfile import TemporaryDirectory
import time

import awfy
import awfy_pair
from awfy_results import observation, summarize
import awfy_snapshots as snapshots
from baseline import digest_inputs, named_executable
from environment import ROOT, build_benchmark, run_metadata
from results import require

BUDGET = {"quick": 180, "accept": 600, "precise": None}
SAMPLING = {"quick": (1, 2, 3), "accept": (2, 2, 5), "precise": (4, 30, 11)}
WORKER = "kagari-bench.exe" if os.name == "nt" else "kagari-bench"


def options(action, argv):
    parser = argparse.ArgumentParser(prog=f"bench.py {action} awfy", allow_abbrev=False)
    parser.add_argument("--baseline", required=action == "accept", type=directory, metavar="NAME",
                        help="name saved by quick awfy --save")
    parser.add_argument("--compare-producers", action="store_true",
                        help="compare the same inputs compiled by different workers")
    parser.set_defaults(save=None, references=None, only=None, engines="vm,jit")
    if action == "quick":
        parser.add_argument("--save", type=directory, metavar="NAME",
                            help="freeze a named worker and checked VM/JIT samples")
    if action == "accept":
        parser.add_argument("--references", type=Path, help="historical go_awfy.py --java result directory")
    if action == "precise":
        parser.add_argument("--only", help="comma-separated cases")
        parser.add_argument("--engines", choices=("vm", "jit", "vm,jit"), default="vm,jit")
    flags = parser.parse_args(argv)
    if flags.compare_producers and not flags.baseline:
        parser.error("--compare-producers requires --baseline")
    runs, warmups, samples = SAMPLING[action]
    args, cases = awfy.options("run", ["--full", "--engines", flags.engines, "--runs", str(runs),
                                      "--warmups", str(warmups), "--samples", str(samples),
                                      *(["--only", flags.only] if flags.only is not None else [])])
    return flags, args, cases


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def directory(name):
    path = named_executable(name).parent / "awfy-screen"
    require(not path.is_symlink(), "a saved AWFY worker cannot redirect to another directory")
    return path


def freeze(path, out, meta, worker):
    """Publish one immutable directory only after all 28 verified workers finished."""
    path.parent.mkdir(parents=True, exist_ok=True)
    with TemporaryDirectory(dir=path.parent) as tmp:
        stage = Path(tmp) / "screen"
        stage.mkdir()
        shutil.copy2(worker, stage / WORKER)
        require(digest(stage / WORKER) == meta["B"]["binary_sha256"], "worker changed during timing")
        logs = {}
        for file in out.glob("*-0-B.log"):
            shutil.copyfile(file, stage / file.name)
            logs[file.name] = digest(file)
        require(len(logs) == 28, "incomplete quick run")
        (stage / "metadata.json").write_text(json.dumps(meta | {"logs": logs}, indent=2), encoding="utf-8")
        stage.rename(path)


def load(path, current):
    meta = json.loads((path / "metadata.json").read_bytes())
    try:
        require(meta["action"] == "quick" and meta["status"] == "complete", "incomplete baseline")
        require(meta["settings"] == vars(options("quick", [])[1]), "different baseline protocol")
        for key in (*snapshots.BUILD, "machine", "profile", "environment", "parallelism", "workload_sha256"):
            require(meta["driver"][key] == current["driver"][key], f"incompatible baseline {key}")
        worker = path / WORKER
        require(not worker.is_symlink() and digest(worker) == meta["B"]["binary_sha256"], "changed baseline worker")
        cases = {c["name"]: c for c in meta["cases"]}
        require(len(cases) == 14 and all(cases[c["name"]] == c for c in current["cases"]), "different AWFY inputs")
        records = []
        for case in current["cases"]:
            name = case["name"]
            for engine in current["settings"]["engines"]:
                log = path / f"{name}-{engine}-0-B.log"
                raw = log.read_bytes()
                require(hashlib.sha256(raw).hexdigest() == meta["logs"][log.name], "changed baseline samples")
                row = observation(raw.decode(), name, engine, case["input"], meta["settings"]["samples"])
                require(row["route"] in ("vm", "full-native"), "invalid saved route")
                records.append(row | {"process": 0})
        return meta, records
    except (KeyError, TypeError) as error:
        raise ValueError(f"invalid AWFY freeze {path}") from error


def compare_inputs(cases, before, candidate, *, producers=False):
    """Always require the frozen inputs and each producer's own stripped product."""
    changed = []
    for case in cases:
        name = case["name"]
        left, right = before["cache"][name], candidate["cache"][name]
        require(left["input_sha256"] == right["input_sha256"], f"{name} differs in input_sha256")
        if left["artifact_sha256"] != right["artifact_sha256"]:
            require(producers and before["binary_sha256"] != candidate["binary_sha256"],
                    f"{name} differs in artifact_sha256")
            changed.append(name)
    return changed


def investigation(report):
    """Keep the NA05-E follow-up list separate from correctness and the reload gate."""
    rows = {(r["engine"], r["name"]): r for r in report.get("pairs", [])}
    vm = []
    for row in report["summary"]:
        engine, case = row["engine"], row["name"]
        pair = rows.get((engine, case))
        if not pair and "historical_ratio" not in row:
            continue
        ratios = pair["ratios"] if pair else [row["historical_ratio"]]
        if max(ratios) / min(ratios) > 1.05 or min(ratios) > 1.05:
            yield f"{engine}/{case}"
        if engine == "vm":
            vm.append(ratios)
    if len(vm) == 14 and all(geometric_mean(run) > 1.03 for run in zip(*vm, strict=True)):
        yield "vm/all"


def measure(out, meta, args, workers, previous, controls, deadline):
    cases = meta["cases"]
    start = time.monotonic()
    artifacts = {}
    for label, worker in workers.items():
        info = {"path": str(worker), "binary_sha256": digest(worker), "cases": cases}
        artifacts[label] = awfy.prepare(worker, info, args, deadline=deadline)
        meta[label] = info
    if refs := meta.get("historical_references"):
        require(refs["inputs"] == {n: item["input_sha256"] for n, item in meta["B"]["cache"].items()},
                "different workload in historical reference")
        print(f"Historical Go and HotSpot medians from {refs['timestamp_utc']} (unpaired)")
    if previous:
        saved, _ = previous
        if "A" in workers:
            require(meta["A"]["binary_sha256"] == saved["B"]["binary_sha256"], "changed baseline worker")
            compare_inputs(cases, saved["B"], meta["A"])
        changed = compare_inputs(cases, saved["B"], meta["B"], producers=meta["compare_producers"])
        if meta["compare_producers"]:
            meta["changed_artifacts"] = changed
            print(f"Checked producer comparison. Different artifacts for {changed}", flush=True)
    meta["precompile_wall_seconds"] = time.monotonic() - start
    start = time.monotonic()
    records = awfy_pair.collect(out, cases, dict.fromkeys(workers, args), workers, artifacts, deadline=deadline)
    meta["worker_wall_seconds"] = time.monotonic() - start
    for label, worker in workers.items():
        require(digest(worker) == meta[label]["binary_sha256"], "worker changed during timing")
    names = [c["name"] for c in cases]
    summary, _ = summarize(records["B"], names, args.engines, args.runs)
    report = {"records": records, "summary": summary}
    if "A" in workers:
        report["pairs"] = awfy_pair.paired_summary(records, cases, args)
    else:
        if previous:
            before, _ = summarize(previous[1], names, args.engines, 1)
            for old, new in zip(before, summary, strict=True):
                new["historical_ratio"] = new["median_ns"] / old["median_ns"]
        print("engine,case,ms,historical_unpaired_ratio")
        for row in summary:
            print(row["engine"], row["name"], row["median_ns"] / 1e6, row.get("historical_ratio", ""), sep=",")
        if previous and len(names) == 14:
            for engine in args.engines:
                ratio = geometric_mean(r["historical_ratio"] for r in summary if r["engine"] == engine)
                print(engine, "all", "", ratio, sep=",")
    report["investigate"] = list(investigation(report))
    if report["investigate"]:
        print("Review separately", ", ".join(report["investigate"]), flush=True)
    if controls:
        import awfy_controls
        report["controls"] = awfy_controls.measure(out, controls, deadline)
    awfy.remaining(deadline)
    return report


def main(action, argv):
    flags, args, cases = options(action, argv)
    start = time.monotonic()
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%S.%fZ")
    out = ROOT / "target/bench/runs" / f"{stamp}-awfy-{action}"
    out.mkdir(parents=True)
    print(f"Output: {out}", flush=True)
    overrides = [k for k in os.environ if k.startswith(("KAGARI_JIT_", "KAGARI_CALL_", "KAGARI_NO_"))]
    require(not overrides, f"unset benchmark overrides {overrides}")
    driver = run_metadata(stamp)
    driver["workload_sha256"] = digest_inputs(Path("benchmarks") / name for name in (
        "src/awfy.rs", "src/artifact.rs", "src/main.rs", "src/comparison.rs", "suites/awfy/cases.csv",
        "tools/awfy.py", "tools/awfy_pair.py", "tools/awfy_results.py"))
    meta = dict(action=action, driver=driver, cases=cases, settings=vars(args), budget_seconds=BUDGET[action],
                compare_producers=flags.compare_producers)
    saved = flags.save
    if saved:
        require(not saved.exists(), f"baseline already exists at {saved}")
    workers, previous, controls = {}, None, None
    if flags.baseline is not None:
        path = flags.baseline
        previous = load(path, meta)
        baseline = previous[0]
        meta["baseline"] = dict(name=path.parent.name, driver=baseline["driver"], sha256=baseline["B"]["binary_sha256"])
        if action != "quick":
            workers["A"] = path / WORKER
    if flags.references:
        meta["historical_references"] = snapshots.external(flags.references, driver, cases)
    workers["B"] = build_benchmark(out, driver)
    if action == "accept":
        import awfy_controls
        # Building the no-inline control replaces the default Cargo output.
        workers["B"] = Path(shutil.copy2(workers["B"], out / WORKER))
        controls = awfy_controls.build(out)
        meta["control_sha256"] = {name: digest(exe) for name, exe in controls.items()}
    require(digest(workers["B"]) == driver["binary_sha256"], "candidate changed during setup")
    ready = time.monotonic()
    meta["setup_wall_seconds"] = ready - start
    deadline = ready + BUDGET[action] if BUDGET[action] else None
    try:
        report = measure(out, meta, args, workers, previous, controls, deadline)
    except (TimeoutError, subprocess.TimeoutExpired) as error:
        meta.update(status="inconclusive", error="measurement budget exhausted")
        raise ValueError(f"{action} exceeded {BUDGET[action]}s, inconclusive") from error
    except Exception as error:
        meta.update(status="failed", error=str(error))
        raise
    else:
        meta["status"] = "complete"
    finally:
        meta["measurement_wall_seconds"] = time.monotonic() - ready
        (out / "metadata.json").write_text(json.dumps(meta, indent=2), encoding="utf-8")
    (out / "results.json").write_text(json.dumps(report, indent=2), encoding="utf-8")
    if flags.references:
        print("case,vm_ms,jit_ms,historical_go_ms,historical_java_ms")
        rows = meta["historical_references"]["summary"] + report["summary"]
        times = {(r["name"], r["engine"]): r["median_ns"] / 1e6 for r in rows}
        for case in cases:
            print(case["name"], *(times[case["name"], e] for e in ("vm", "jit", "go", "java-jit")), sep=",")
    if saved:
        freeze(saved, out, meta, workers["B"])
    print(f"{action} measured {meta['measurement_wall_seconds']:.2f}s, setup {ready-start:.2f}s, "
          f"total {time.monotonic()-start:.2f}s")
    return 0
