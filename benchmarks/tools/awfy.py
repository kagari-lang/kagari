"""Schedule isolated AWFY workers. The manifest owns sizes and SOM dependencies."""
import argparse
import csv
from datetime import datetime, timezone
import hashlib
import json
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
import time

from awfy_results import KAGARI, observation, render, summarize
from baseline import digest_inputs
from environment import ROOT, build_benchmark, run_metadata
import java_awfy

SUITE = Path("benchmarks/suites/awfy")
ENGINES = ("vm", "lua", "jit", "aot", "java-int", "java-jit")


def select(value: str, allowed) -> list[str]:
    names = value.split(",")
    if len(names) != len(set(names)) or set(names).difference(allowed):
        raise ValueError(f"select unique values from {', '.join(allowed)}")
    return names


def options(action: str, argv: list[str]):
    with (ROOT / SUITE / "cases.csv").open(encoding="utf-8", newline="") as stream:
        cases = list(csv.DictReader(stream))
    names = [case["name"] for case in cases]
    if len(set(names)) != 14 or len(names) != 14:
        raise ValueError("AWFY requires exactly 14 distinct cases")
    parser = argparse.ArgumentParser(prog=f"bench.py {action} awfy", allow_abbrev=False)
    parser.set_defaults(runs=1, warmups=0, samples=0, engines="vm", reduced=False)
    group = parser.add_mutually_exclusive_group()
    group.add_argument("--group", choices=("micro", "macro"))
    group.add_argument("--only", help="comma-separated case names")
    group.add_argument("--quick", action="store_true", help="six representative cases")
    if action in ("check", "run"):
        parser.add_argument("--engines", default="vm,lua", help=", ".join(ENGINES))
    if action == "run":
        parser.add_argument("--runs", type=int, default=2, help="independent processes per case and engine")
        parser.add_argument("--warmups", type=int, default=2)
        parser.add_argument("--samples", type=int, default=3)
    if action == "count":
        parser.add_argument("--reduced", action="store_true", help="observe check inputs instead of full inputs")
    args = parser.parse_args(argv)
    if action == "run" and min(args.runs, args.samples, args.warmups) < 1:
        parser.error("runs, samples and warmups must be positive")
    args.engines = select(args.engines, ENGINES)
    args.scale = "check" if action == "check" or args.reduced else "full"
    selected = select(args.only, names) if args.only is not None else names
    cases = [c for c in cases if c["name"] in selected and (not args.quick or c["quick"] == "1")
             and (not args.group or c["group"] == args.group)]
    return args, cases


def prepare(exe: Path, binary: str, case: dict, scale: str) -> tuple[Path, dict]:
    name = case["name"]
    sources = [SUITE / "som" / f"{helper}.kgr" for helper in case["helpers"].split()]
    sources.append(SUITE / case["group"] / f"{name}.kgr")
    source = digest_inputs([SUITE / "cases.csv", *sources])
    key = hashlib.sha256(f"{binary}:{source}:{scale}".encode()).hexdigest()
    directory = ROOT / "target/bench/cache/awfy" / key
    artifact = directory / f"{name}.kbc"
    hit = directory.exists()
    if not hit:
        directory.parent.mkdir(parents=True, exist_ok=True)
        with TemporaryDirectory(dir=directory.parent) as tmp:
            staging = Path(tmp) / "program"
            staging.mkdir()
            path = staging / artifact.name
            subprocess.run([exe, "awfy", "compile", name, scale, path], cwd=ROOT, check=True)
            (staging / "sha256").write_text(hashlib.sha256(path.read_bytes()).hexdigest(), encoding="ascii")
            try:
                staging.rename(directory)
            except OSError:
                if not directory.exists():
                    raise
    digest = hashlib.sha256(artifact.read_bytes()).hexdigest()
    if (directory / "sha256").read_text(encoding="ascii") != digest:
        raise ValueError(f"invalid cached program: remove {directory}")
    return artifact, {"hit": hit, "input_sha256": source, "artifact_sha256": digest, "key": key}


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


def write_results(out: Path, meta: dict, records: list, counts: dict) -> None:
    action, cases, engines = meta["action"], meta["cases"], meta["engines"]
    report = {"metadata": meta}
    if action == "count":
        report["counts"] = counts
    else:
        summary, scores = summarize(records, [c["name"] for c in cases], engines, meta["runs"])
        report.update(records=records, summary=summary)
        if action == "run":
            report["scores"] = scores
            with (out / "samples.csv").open("w", encoding="utf-8", newline="") as stream:
                writer = csv.writer(stream)
                writer.writerow(["name", "size", "engine", "route", "process", "sample", "ns"])
                for row in records:
                    for index, ns in enumerate(row["ns"]):
                        writer.writerow([row[k] for k in ("name", "size", "engine", "route", "process")] + [index, ns])
        markdown = render(report)
        (out / "report.md").write_text(markdown, encoding="utf-8")
        if not meta.get("checkpoint"):
            print(markdown)
    (out / "results.json").write_text(json.dumps(report, indent=2), encoding="utf-8")


def main(action: str, argv: list[str]) -> int:
    args, cases = options(action, argv)
    if action == "list":
        for case in cases:
            print("{group:5} {name:12} full={size:>6} check={check:>2} quick={quick}".format(**case))
        return 0
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%S.%fZ")
    out = ROOT / "target/bench/runs" / f"{stamp}-awfy-{action}"
    out.mkdir(parents=True)
    print(f"Output: {out}", flush=True)
    engines = args.engines
    meta = run_metadata(stamp) | vars(args) | {"suite": "awfy", "action": action, "cases": cases}
    meta["upstream_sha256"] = digest_inputs(sorted(p.relative_to(ROOT) for p in
        (ROOT / "benchmarks/upstream/awfy").rglob("*") if p.suffix in (".lua", ".java", ".conf")))
    artifacts, cache = {}, {}
    if set(engines).intersection(KAGARI | {"lua"}):
        exe = build_benchmark(out, meta)
    if set(engines).intersection(KAGARI):
        start = time.perf_counter()
        for case in cases:
            name = case["name"]
            artifacts[name], cache[name] = prepare(exe, meta["binary_sha256"], case, args.scale)
        meta.update(cache=cache, precompile_wall_seconds=time.perf_counter() - start)
    if set(engines).intersection(java_awfy.FLAGS):
        classes, meta["java"] = java_awfy.prepare()
    (out / "metadata.json").write_text(json.dumps(meta, indent=2), encoding="utf-8")
    records, counts = [], {}
    for process in range(args.runs):
        for i, case in enumerate(cases):
            name = case["name"]
            size = int(case["size" if args.scale == "full" else "check"])
            offset = (i + process) % len(engines)
            for engine in engines[offset:] + engines[:offset]:
                if action == "count":
                    cmd = [exe, "awfy", "count", name, args.scale, artifacts[name]]
                elif engine in java_awfy.FLAGS:
                    cmd = java_awfy.worker(classes, engine, case["java"], size, args.warmups, args.samples)
                else:
                    cmd = [exe, "awfy", engine, name, args.scale, str(args.warmups), str(args.samples)]
                    if engine in KAGARI:
                        cmd.append(artifacts[name])
                stem = f"{name}-{engine}-{process}"
                print(stem, flush=True)
                text = subprocess.check_output(cmd, cwd=ROOT, text=True, encoding="utf-8")
                (out / f"{stem}.log").write_text(text, encoding="utf-8")
                if action == "count":
                    counts[name] = count(text)
                    print(name, counts[name]["total"], list(counts[name]["opcodes"].items())[:5])
                else:
                    records.append(observation(text, name, engine, size, args.samples) | {"process": process})
        if action == "run" and process + 1 < args.runs:
            checkpoint = out / f"checkpoint-{process + 1}"
            checkpoint.mkdir()
            write_results(checkpoint, meta | {"checkpoint": True, "requested_runs": args.runs,
                                              "runs": process + 1}, records, counts)
    write_results(out, meta, records, counts)
    return 0
