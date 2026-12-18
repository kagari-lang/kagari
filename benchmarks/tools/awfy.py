"""Run a calibrated development suite or an isolated official-size AWFY comparison."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import csv
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
import time

from awfy_results import KAGARI, observation, render, summarize
import awfy_snapshots as snapshots
from baseline import digest_inputs
from environment import ROOT, build_benchmark, run_metadata
import java_awfy

SUITE = Path("benchmarks/suites/awfy")
ENGINES = ("vm", "lua", "jit", "aot", "java-int", "java-jit")
# Process rounds, warmups, samples, target ms per batch, additional Havlak passes.
# Zero passes means use the original upstream driver, not zero graph walks.
MODES = {"dev": (1, 1, 3, 50, 1), "bench": (1, 1, 5, 100, 5), "full": (2, 2, 3, 0, 0)}


def select(value: str, allowed) -> list[str]:
    names = value.split(",")
    if len(names) != len(set(names)) or set(names).difference(allowed):
        raise ValueError(f"select unique values from {', '.join(allowed)}")
    return names


def options(action: str, argv: list[str], *, pair=False):
    with (ROOT / SUITE / "cases.csv").open(encoding="utf-8", newline="") as stream:
        cases = list(csv.DictReader(stream))
    names = [case["name"] for case in cases]
    if len(set(names)) != 14 or len(names) != 14:
        raise ValueError("AWFY requires exactly 14 distinct cases")
    parser = argparse.ArgumentParser(prog=f"bench.py {action} awfy", allow_abbrev=False)
    parser.set_defaults(engines="vm", reduced=False, baseline=None, name=None)
    if action != "reference":
        group = parser.add_mutually_exclusive_group()
        group.add_argument("--group", choices=("micro", "macro"))
        group.add_argument("--only", help="comma-separated case names")
    if action in ("check", "run", "reference"):
        default = {"check": "vm,lua", "run": "vm", "reference": ",".join(snapshots.EXTERNAL)}[action]
        parser.add_argument("--engines", default=default, help=f"default: {default}")
    if action not in ("list", "reference"):
        policy = parser.add_mutually_exclusive_group()
        policy.add_argument("--overflow-checks", choices=("on", "off"), default="on")
        if pair:
            policy.add_argument("--compare-overflow", action="store_true",
                                help="compare checked (A) and wrapping (B) builds from one worker")
            policy.add_argument("--compare-producers", action="store_true",
                                help="compare checked end-to-end builds including different emitted code")
    if action == "run":
        parser.add_argument("--baseline", metavar="NAME")
    if action == "freeze":
        parser.add_argument("--name", required=True)
    timing = action in ("run", "reference", "freeze")
    if timing:
        scale = parser.add_mutually_exclusive_group()
        for mode in MODES:
            scale.add_argument(f"--{mode}", action="store_const", const=mode, dest="scale")
        parser.set_defaults(scale="dev")
        parser.add_argument("--runs", type=int, help="independent rounds")
        parser.add_argument("--warmups", type=int)
        parser.add_argument("--samples", type=int)
    if action == "count":
        parser.add_argument("--reduced", action="store_true", help="observe check inputs instead of full inputs")
    args = parser.parse_args(argv)
    args.engines = select(args.engines, snapshots.EXTERNAL if action == "reference" else ENGINES)
    if getattr(args, "overflow_checks", "on") == "off" and not set(args.engines).intersection(KAGARI):
        parser.error("--overflow-checks=off requires a Kagari engine")
    if args.baseline and "vm" not in args.engines:
        parser.error("--baseline requires vm")
    if timing:
        runs, warmups, samples, args.batch_ms, passes = MODES[args.scale]
        args.runs = runs if args.runs is None else args.runs
        args.warmups = warmups if args.warmups is None else args.warmups
        args.samples = samples if args.samples is None else args.samples
        if min(args.runs, args.samples, args.warmups) < 1:
            parser.error("runs, samples and warmups must be positive")
    else:
        args.scale = "check" if action == "check" or args.reduced else "full"
        args.runs, args.warmups, args.samples, args.batch_ms, passes = 1, 0, 0, 0, 0
    if action != "reference":
        selected = select(args.only, names) if args.only is not None else names
        cases = [c for c in cases if c["name"] in selected and (not args.group or c["group"] == args.group)]
    for case in cases:
        case["input"] = int(case["size" if args.scale == "full" else args.scale])
        case["passes"] = passes if case["name"] == "havlak" else 0
    return args, cases


def remaining(deadline):
    if deadline is None:
        return None
    seconds = deadline - time.monotonic()
    if seconds <= 0:
        raise TimeoutError("AWFY measurement budget exhausted")
    return seconds


def rust_worker(exe, mode, cases, args, artifacts, probe=False, *, deadline=None):
    cmd = [exe, "awfy", mode, args.scale, str(args.warmups), str(args.samples),
           str(args.batch_ms), str(probe).lower()]
    if mode != "lua" and args.overflow_checks == "off":
        cmd.append("--overflow-checks=off")
    for case in cases:
        cmd.extend([case["name"], str(case["passes"])])
        if mode != "lua":
            cmd.append(artifacts[case["name"]])
    text = subprocess.check_output(cmd, cwd=ROOT, text=True, encoding="utf-8", timeout=remaining(deadline))
    chunks = text.split("CASE,")
    if chunks[0] or len(chunks) != 1 + len(cases):
        raise ValueError("incomplete AWFY worker output")
    output = []
    for case, chunk in zip(cases, chunks[1:], strict=True):
        key, _, rows = chunk.partition("\n")
        if key != f"{case['name']},{case['input']}":
            raise ValueError(f"incorrect AWFY worker case: {key}")
        output.append(rows)
    return output


def prepare(exe: Path, meta: dict, args, *, deadline=None) -> dict:
    """Bound cold compiler memory; all compilers exit before the first timing."""
    root = ROOT / "target/bench/cache/awfy"
    root.mkdir(parents=True, exist_ok=True)
    artifacts, cache, missing = {}, {}, []
    for case in meta["cases"]:
        name = case["name"]
        sources = [SUITE / "som" / f"{helper}.kgr" for helper in case["helpers"].split()]
        sources.append(SUITE / case["group"] / f"{name}.kgr")
        source = digest_inputs([SUITE / "cases.csv", *sources])
        inputs = f"{meta['binary_sha256']}:{source}:{args.scale}:{case['passes']}:{args.overflow_checks}"
        key = hashlib.sha256(inputs.encode()).hexdigest()
        directory = root / key
        artifacts[name] = directory / f"{name}.kbc"
        cache[name] = {"hit": directory.exists(), "input_sha256": source, "key": key}
        if not cache[name]["hit"]:
            missing.append(case)
    jobs = min(len(missing), os.cpu_count() or 1, 4)
    meta["compile_workers"] = jobs
    if missing:
        with TemporaryDirectory(dir=root) as tmp:
            paths = {c["name"]: Path(tmp) / c["name"] / artifacts[c["name"]].name for c in missing}
            for path in paths.values():
                path.parent.mkdir()
            with ThreadPoolExecutor(max_workers=jobs) as pool:
                builds = [pool.submit(rust_worker, exe, "compile", missing[i::jobs], args, paths, deadline=deadline)
                          for i in range(jobs)]
                for build in builds:
                    build.result()
            for name, path in paths.items():
                digest = hashlib.sha256(path.read_bytes()).hexdigest()
                (path.parent / "sha256").write_text(digest, encoding="ascii")
                directory = artifacts[name].parent
                try:
                    path.parent.rename(directory)
                except OSError:
                    if not directory.is_dir():
                        raise
    for name, path in artifacts.items():
        digest = hashlib.sha256(path.read_bytes()).hexdigest()
        if (path.parent / "sha256").read_text(encoding="ascii") != digest:
            raise ValueError(f"invalid cached program: remove {path.parent}")
        cache[name]["artifact_sha256"] = digest
    meta["cache"] = cache
    return artifacts


def count(text: str) -> dict:
    counts = {}
    total = None
    for line in text.splitlines():
        match line.split(","):
            case ["INSTRUCTION_TOTAL", n] if total is None:
                total = int(n)
            case ["INSTRUCTION", opcode, n] if opcode not in counts and int(n) > 0:
                counts[opcode] = int(n)
            case _:
                raise ValueError(f"invalid instruction count: {line}")
    if not total or total != sum(counts.values()):
        raise ValueError("incomplete instruction observation")
    return {"total": total, "opcodes": counts}


def write_results(out: Path, meta: dict, records: list, counts: dict, loaded=None) -> None:
    action, cases, engines = meta["action"], meta["cases"], meta["engines"]
    report = {"metadata": meta}
    if action == "count":
        report["counts"] = counts
    else:
        summary, scores = summarize(records, [c["name"] for c in cases], engines, meta["runs"])
        report.update(records=records, summary=summary)
        if action != "check":
            if meta["scale"] == "full" and action == "run" and "lua" in engines:
                report["scores"] = scores
            with (out / "samples.csv").open("w", encoding="utf-8", newline="") as stream:
                writer = csv.writer(stream)
                writer.writerow(["name", "size", "engine", "route", "process", "sample", "batch", "ns_per_invocation"])
                for row in records:
                    for index, ns in enumerate(row["ns"]):
                        writer.writerow([row[k] for k in ("name", "size", "engine", "route", "process")] + [index, row["batch"], ns])
            if not meta.get("checkpoint"):
                snapshots.compare(report, loaded or {})
                snapshots.save(report, meta.get("name"))
        markdown = render(report)
        (out / "report.md").write_text(markdown, encoding="utf-8")
        if not meta.get("checkpoint"):
            print(markdown)
    (out / "results.json").write_text(json.dumps(report, indent=2), encoding="utf-8")


def schedule(cases, engines, process, scale):
    # Preserve official per-case isolation and rotation. Short runs share setup,
    # but JVM benchmarks still need independent process-local compilation state.
    groups = [[case] for case in cases] if scale == "full" else [cases]
    for i, group in enumerate(groups):
        offset = (i + process) % len(engines)
        for engine in engines[offset:] + engines[:offset]:
            if engine in java_awfy.FLAGS:
                for case in group:
                    yield engine, [case]
            else:
                yield engine, group


def main(action: str, argv: list[str]) -> int:
    start = time.perf_counter()
    args, cases = options(action, argv)
    if action == "list":
        for case in cases:
            print("{group:5} {name:12} dev={dev:>5} bench={bench:>6} full={size:>6} check={check:>2}".format(**case))
        return 0
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%S.%fZ")
    out = ROOT / "target/bench/runs" / f"{stamp}-awfy-{action}"
    out.mkdir(parents=True)
    print(f"Output: {out}", flush=True)
    engines = args.engines
    meta = run_metadata(stamp) | vars(args) | {"suite": "awfy", "action": action, "cases": cases}
    meta["upstream_sha256"] = digest_inputs(sorted(p.relative_to(ROOT) for p in
        (ROOT / "benchmarks/upstream/awfy").rglob("*") if p.suffix in (".lua", ".java", ".conf")))
    meta["workload_sha256"] = digest_inputs([
        SUITE / "cases.csv", *sorted(p.relative_to(ROOT) for p in (ROOT / SUITE).rglob("*.kgr")),
        Path("benchmarks/src/awfy.rs"), Path("benchmarks/src/artifact.rs"), Path("benchmarks/tools/AwfyRunner.java"),
        Path("benchmarks/tools/awfy.py"), Path("benchmarks/tools/awfy_results.py"),
        Path("benchmarks/tools/java_awfy.py")])
    loaded = snapshots.validate(meta, args.name, args.baseline)
    artifacts = {}
    if set(engines).intersection(KAGARI | {"lua"}):
        exe = build_benchmark(out, meta)
    if set(engines).intersection(KAGARI):
        before = time.perf_counter()
        artifacts = prepare(exe, meta, args)
        meta["precompile_wall_seconds"] = time.perf_counter() - before
    if set(engines).intersection(java_awfy.FLAGS):
        classes, meta["java"] = java_awfy.prepare()
    (out / "metadata.json").write_text(json.dumps(meta, indent=2), encoding="utf-8")
    records, counts = [], {}
    ready = time.perf_counter()
    for process in range(args.runs):
        for engine, group in schedule(cases, engines, process, args.scale):
            print(f"{args.scale}: {engine} round {process + 1}/{args.runs}: " + ", ".join(c["name"] for c in group), flush=True)
            probe = engine in ("jit", "aot") or (engine == "vm" and process == 0 and args.scale in ("check", "full"))
            if engine in java_awfy.FLAGS:
                case, = group
                cmd = java_awfy.worker(classes, engine, case["java"], case["input"], args.warmups,
                                       args.samples, args.batch_ms, case["passes"])
                outputs = [subprocess.check_output(cmd, cwd=ROOT, text=True, encoding="utf-8")]
            else:
                outputs = rust_worker(exe, "count" if action == "count" else engine, group, args, artifacts, probe)
            for case, text in zip(group, outputs, strict=True):
                name = case["name"]
                (out / f"{name}-{engine}-{process}.log").write_text(text, encoding="utf-8")
                if action == "count":
                    counts[name] = count(text)
                    print(name, counts[name]["total"], list(counts[name]["opcodes"].items())[:5])
                else:
                    row = observation(text, name, engine, case["input"], args.samples, probe=probe, batch_ms=args.batch_ms)
                    records.append(row | {"process": process})
        if action == "run" and process + 1 < args.runs:
            checkpoint = out / f"checkpoint-{process + 1}"
            checkpoint.mkdir()
            write_results(checkpoint, meta | {"checkpoint": True, "requested_runs": args.runs,
                                              "runs": process + 1}, records, counts)
    meta["worker_wall_seconds"] = time.perf_counter() - ready
    meta["wall_seconds"] = time.perf_counter() - start
    write_results(out, meta, records, counts, loaded)
    print(f"Wall {meta['wall_seconds']:.2f}s: setup {ready-start:.2f}s, workers {meta['worker_wall_seconds']:.2f}s")
    if artifacts:
        hits = sum(c["hit"] for c in meta["cache"].values())
        print(f"Setup includes Cargo {meta['build_wall_seconds']:.2f}s, KBC {meta['precompile_wall_seconds']:.2f}s "
              f"({hits}/{len(cases)} cached, {meta['compile_workers']} compiler processes)")
    return 0
