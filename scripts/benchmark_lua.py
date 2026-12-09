"""Build once, then run isolated matched Kagari/Lua measurements and save raw data."""
from __future__ import annotations

import argparse
import base64
from collections import defaultdict
import csv
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import shutil
import statistics
import subprocess
import time
import tomllib

from benchmark_results import (
    COMPACT_ORIGINAL, COST_CASES, MICRO_CASES, ORIGINAL, EvidenceError, cost_deltas,
    fixture_names, process_summary, validate_baseline,
)

ROOT = Path(__file__).resolve().parents[1]
BENCHMARK = Path("benchmarks/lua-comparison")
WORKLOADS = BENCHMARK / "workloads"


def fixture_hashes(names: tuple[str, ...]) -> dict[str, str]:
    return {name: hashlib.sha256((ROOT / WORKLOADS / name).read_bytes()).hexdigest()
            for name in names}


def process_fixture_hashes(stderr: Path) -> dict[str, str]:
    observed = {}
    for line in stderr.read_bytes().splitlines():
        if not line.startswith(b"BENCH_FIXTURE,"):
            continue
        _, name, data = line.decode("ascii").split(",", 2)
        if name in observed:
            raise EvidenceError(f"duplicate fixture {name} in {stderr}")
        observed[name] = hashlib.sha256(bytes.fromhex(data)).hexdigest()
    return observed


def count_cost_workloads(executable: Path, output: Path, expected_fixtures: dict) -> dict:
    reports = {}
    for case in COST_CASES:
        name = f"cost_{case}"
        stdout_path = output / f"counts-{name}.log"
        stderr_path = output / f"counts-{name}.stderr.log"
        with stdout_path.open("wb") as stdout, stderr_path.open("wb") as stderr:
            subprocess.run([str(executable), "--cost-breakdown", f"--profile={name}", "--fixture-evidence"],
                           cwd=ROOT, stdout=stdout, stderr=stderr, check=True)
        if process_fixture_hashes(stderr_path) != expected_fixtures:
            raise EvidenceError(f"fixture bytes differ in opcode observation for {name}")
        reports[name] = parse_cost_counts(name, stdout_path.read_text(encoding="utf-8"))
    return reports


def parse_cost_counts(name: str, output: str) -> dict:
    fields, opcodes = {}, {}
    for line in output.splitlines():
        key, *values = line.split(",")
        if key == "INSTRUCTION":
            opcode, count = values
            if opcode in opcodes or int(count) <= 0:
                raise EvidenceError(f"invalid opcode evidence for {name}: {line}")
            opcodes[opcode] = int(count)
        elif key in ("PROFILE_WORKLOAD", "INSTRUCTION_TOTAL", "LUA_INSTRUCTION_TOTAL"):
            if key in fields or len(values) != 1:
                raise EvidenceError(f"invalid observation for {name}: {line}")
            fields[key] = values[0]
    kagari = int(fields.get("INSTRUCTION_TOTAL", 0))
    lua = int(fields.get("LUA_INSTRUCTION_TOTAL", 0))
    if fields.get("PROFILE_WORKLOAD") != name or not (kagari == sum(opcodes.values()) > 0 and lua > 0):
        raise EvidenceError(f"incomplete instruction evidence for {name}")
    return {"kagari_opcodes": opcodes, "kagari_total": kagari, "lua_hook_events": lua}


def count_micro_workloads(executable: Path, kg: Path, output: Path, expected_fixtures: dict) -> dict:
    evidence = output / "micro-evidence"
    evidence.mkdir()
    stdout_path, stderr_path = evidence / "observer.log", evidence / "observer.stderr.log"
    with stdout_path.open("wb") as stdout, stderr_path.open("wb") as stderr:
        subprocess.run([str(executable), "--micro-ops", f"--micro-counts={evidence}", "--fixture-evidence"],
                       cwd=ROOT, stdout=stdout, stderr=stderr, check=True)
    if process_fixture_hashes(stderr_path) != expected_fixtures:
        raise EvidenceError("fixture bytes differ in micro opcode observation")
    reports = {}
    for section in stdout_path.read_text(encoding="utf-8").split("PROFILE_WORKLOAD,")[1:]:
        name = section.splitlines()[0]
        if name in reports or name not in MICRO_CASES:
            raise EvidenceError(f"unexpected micro observation: {name}")
        report = parse_cost_counts(name, f"PROFILE_WORKLOAD,{section}")
        with (evidence / f"{name}.inspect").open("wb") as disassembly:
            subprocess.run([str(kg), "inspect", str(evidence / f"{name}.kbc")],
                           cwd=ROOT, stdout=disassembly, check=True)
        text = (evidence / f"{name}.inspect").read_text(encoding="utf-8")
        static = set(re.findall(r"^  \d+: (\w+)", text, re.MULTILINE))
        if missing := report["kagari_opcodes"].keys() - static:
            raise EvidenceError(f"observed opcodes absent from {name} disassembly: {missing}")
        if name == "tail_recursion":
            # Observation deliberately disables frame reuse. The ordinary timed route
            # completed under eight frames, and every self call is directly followed
            # by a scalar return. Reusing that frame skips exactly that return.
            n = MICRO_CASES[name]
            counts = report["kagari_opcodes"]
            tail = re.search(r'^fn @(\d+) [^\n]+::tail_sum\([^\n]+\n(?P<body>(?:(?!\nfn @).)*)',
                             text, re.MULTILINE | re.DOTALL)
            if (not tail or not re.search(rf'^  \d+: CallDirect [^\n]+body=@{tail[1]}\n'
                                         r'(?:    [^\n]+\n)*  \d+: ReturnScalar\b',
                                         tail["body"], re.MULTILINE)
                    or counts.get("CallDirect") != n + 2 or counts.get("ReturnScalar") != n + 3):
                raise EvidenceError("tail recursion no longer has the expected self-call/return shape")
            report["kagari_observed_total"] = report["kagari_total"]
            report["kagari_total"] -= n
            counts["ReturnScalar"] -= n
        report["units"] = MICRO_CASES[name] * (16 if name == "nested_loop" else 1)
        reports[name] = report
    if reports.keys() != MICRO_CASES.keys():
        raise EvidenceError(f"missing micro observations: {MICRO_CASES.keys() - reports.keys()}")
    return reports


def compare_micro_routes(processes: list[dict], counts: dict | None) -> list[dict]:
    groups = defaultdict(dict)
    for row in processes:
        if row["phase"] == "execute" and row["variant"] == "candidate":
            groups[row["workload"]][row["run"], row["engine"]] = row["median_ns"]
    results = []
    for name, routes in groups.items():
        runs = sorted({run for run, _ in routes})
        vm, lua = ([routes[run, engine] for run in runs] for engine in ("kagari_vm", "lua54"))
        ratios = [a / b for a, b in zip(vm, lua)]
        results.append({"workload": name, "kagari_ns": statistics.median(vm),
                        "lua_ns": statistics.median(lua), "ratio": statistics.median(ratios),
                        "ratio_min": min(ratios), "ratio_max": max(ratios),
                        "processes_over_1_3": sum(ratio > 1.3 for ratio in ratios),
                        **(counts[name] if counts else {})})
    return sorted(results, key=lambda row: row["ratio"], reverse=True)


def command(*args: str) -> str:
    return subprocess.check_output(args, cwd=ROOT, text=True, encoding="utf-8").strip()


def machine() -> dict:
    info = {"platform": platform.platform(), "processor": platform.processor(),
            "logical_cpus": os.cpu_count()}
    if os.name == "nt":
        script = (
            "$cpu = Get-CimInstance Win32_Processor; "
            "$os = Get-CimInstance Win32_OperatingSystem; "
            "$infoJson = @{cpu=$cpu.Name; os=$os.Caption; version=$os.Version; "
            "memory_kib=$os.TotalVisibleMemorySize} | ConvertTo-Json -Compress; "
            "[Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($infoJson))"
        )
        encoded = command("powershell", "-NoProfile", "-Command", script)
        info.update(json.loads(base64.b64decode(encoded).decode("utf-8")))
    elif platform.system() == "Darwin":
        info.update(cpu=command("sysctl", "-n", "machdep.cpu.brand_string"),
                    memory_bytes=int(command("sysctl", "-n", "hw.memsize")),
                    os_version=command("sw_vers", "-productVersion"))
    return info


def summarize(rows: list[dict]) -> list[dict]:
    processes = defaultdict(list)
    for row in rows:
        processes[(row["phase"], row["workload"], row["engine"], row["run"])].append(row["ns"] / row["batch"])
    grouped = defaultdict(list)
    for (*key, _run), values in processes.items():
        grouped[tuple(key)].append(statistics.median(values))
    return [
        {"phase": phase, "workload": workload, "engine": engine, "processes": len(values),
         "median_ns": statistics.median(values), "min_ns": min(values), "max_ns": max(values)}
        for (phase, workload, engine), values in sorted(grouped.items())
    ]


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="One checked sample per route, without warmup")
    parser.add_argument("--runs", type=int, help="Fixed process count; default: 7 paired, 1 freeze, otherwise 2")
    parser.add_argument("--interpreter-only", action="store_true",
                        help="Skip native backend preparation and execution")
    selection = parser.add_mutually_exclusive_group()
    selection.add_argument("--workload", choices=COMPACT_ORIGINAL, help="Select one supported original workload")
    selection.add_argument("--numeric-matrix", action="store_true",
                           help="Measure bounded numeric/bit/cast loops in every numeric domain")
    selection.add_argument("--source-forms", action="store_true",
                           help="Measure unchanged recurrence forms, byte state, strings and host callbacks")
    selection.add_argument("--cost-breakdown", action="store_true",
                           help="Compare matched numeric, array and call cases against their controls")
    selection.add_argument("--micro-ops", action="store_true",
                           help="Measure matched low-level interpreter operations")
    parser.add_argument("--micro-counts", action="store_true",
                        help="Observe each micro entry separately and inspect its exact Compact artifact with kg")
    parser.add_argument("--cost-counts", action="store_true",
                        help="Collect candidate instruction counts after the cost timing runs")
    selection.add_argument("--shared-generic-migration", choices=("fixed",),
                           help="Measure the fixed-interface workload separately")
    selection.add_argument("--execution-controls", action="store_true",
                           help="Measure parked owned roots and ordered retirement separately")
    parser.add_argument("--baseline-executable", type=Path,
                        help="Interleave the selected unchanged workloads with a saved release binary")
    parser.add_argument("--baseline-report", type=Path,
                        help="Defaults to BASELINE.<suite>.json beside the baseline executable")
    parser.add_argument("--runtime-cutover", action="store_true",
                        help="Pair changed runtime adapters after verifying frozen Git inputs and external packages")
    parser.add_argument("--freeze-baseline", type=Path,
                        help="Save this ordinary binary and matrix report after successful measurements")
    args = parser.parse_args()
    migration = args.shared_generic_migration
    if migration and (args.baseline_executable or args.freeze_baseline):
        parser.error("run legacy and fixed migration variants separately, without strict pairing or freezing")
    suite = ("forms-migration" if migration else "forms" if args.source_forms else
             "cost" if args.cost_breakdown else "micro" if args.micro_ops else
             "controls" if args.execution_controls else
             "numeric" if args.numeric_matrix else "original")
    if args.cost_counts and suite != "cost":
        parser.error("--cost-counts requires --cost-breakdown")
    if args.micro_counts and suite != "micro":
        parser.error("--micro-counts requires --micro-ops")
    if suite != "original" or args.baseline_executable:
        args.interpreter_only = True
    if args.runs is None:
        args.runs = 7 if args.baseline_executable else 1 if args.freeze_baseline else 2
    if args.runs < 1:
        parser.error("--runs must be positive")
    if args.baseline_report and not args.baseline_executable:
        parser.error("--baseline-report requires --baseline-executable")
    if args.runtime_cutover and (not args.baseline_executable or suite not in ("original", "forms")):
        parser.error("--runtime-cutover requires a paired original or source forms run")
    if args.freeze_baseline and (args.baseline_executable or args.check or args.numeric_matrix):
        parser.error("freeze an ordinary unpaired timing suite")
    if args.freeze_baseline:
        args.interpreter_only = True
    if args.baseline_executable and args.numeric_matrix:
        parser.error("numeric diagnostics are outside paired interpreter acceptance")
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    suffix = f"-{suite}" if suite != "original" else ""
    if migration:
        suffix += f"-{migration}"
    if args.baseline_executable:
        suffix += "-paired"
    output = ROOT / "target/lua-comparison" / (stamp + suffix + ("-check" if args.check else ""))
    output.mkdir(parents=True, exist_ok=True)
    metadata = {"timestamp_utc": stamp, "revision": command("git", "rev-parse", "HEAD"),
                "git_status": command("git", "status", "--short"),
                "rustc": command("rustc", "-Vv"), "cargo": command("cargo", "-V"),
                "machine": machine(), "profile": "release (workspace defaults, opt-level=3)",
                "features": "kagari source,native,stdlib; mlua lua54,vendored",
                "parallelism": "Cargo default; benchmark single thread; processes sequential",
                "cache": "Rust build reused when available; fresh process/state per run; warmed execution measured separately from setup",
                "samples_per_process": 1 if args.check else 11,
                "warmups_per_route": 0 if args.check else 3,
                "setup_samples_per_workload": 1,
                "workloads": {"controls": "owned execution controls", "numeric": "numeric matrix",
                              "forms": "unchanged source forms, byte state, strings and host callbacks",
                              "cost": "matched numeric, array and call cases with controls",
                              "micro": "matched control, data, dispatch, allocation, string and float operations",
                              "forms-migration": f"shared generic migration ({migration}); not a strict pair",
                              "original": args.workload or "five available original workloads"}[suite],
                "setup_scope": "excluded; lifecycle only" if args.execution_controls else
                               "per workload" if suite in ("original", "micro") else "one matrix module per process",
                "runs": args.runs, "check": args.check,
                "paired": bool(args.baseline_executable),
                "suite": suite,
                "workload": args.workload,
                "interpreter_only": args.interpreter_only,
                "environment": {key: os.environ[key] for key in (
                    "CARGO_BUILD_JOBS", "CARGO_TARGET_DIR", "RUSTFLAGS", "CFLAGS", "CC", "DEVELOPER_DIR"
                ) if key in os.environ}}
    if suite == "original":
        metadata["original_inventory"] = COMPACT_ORIGINAL
    if suite == "controls":
        metadata["controls_model"] = "compact-async"
    names = fixture_names(suite, migration)
    if migration:
        metadata["migration"] = migration
    if names:
        metadata["fixture_sha256"] = fixture_hashes(names)
    metadata["workload_sha256"] = workload_digest(suite, migration)
    # Checkout newline conversion does not change Cargo's lockfile inputs.
    lock = read_input(Path("Cargo.lock")).replace(b"\r\n", b"\n")
    metadata["lock_sha256"] = hashlib.sha256(lock).hexdigest()
    print(f"Output: {output}", flush=True)
    start = time.perf_counter()
    with (output / "build.log").open("w", encoding="utf-8") as log:
        if args.micro_counts:
            subprocess.run(["cargo", "build", "--release", "--locked", "-p", "kagari-cli", "--bin", "kg"],
                           cwd=ROOT, stdout=log, stderr=subprocess.STDOUT, check=True)
        build = ["cargo", "build", "--release", "--locked", "-p", "kagari-lua-benchmark",
                 "--bin", "kagari-lua-benchmark"]
        subprocess.run(build, cwd=ROOT, stdout=log, stderr=subprocess.STDOUT, check=True)
    metadata["build_wall_seconds"] = time.perf_counter() - start
    executable = ROOT / "target/release" / ("kagari-lua-benchmark.exe" if os.name == "nt" else "kagari-lua-benchmark")
    executable = executable.resolve()
    metadata["candidate_executable"] = str(executable)
    metadata["binary_sha256"] = hashlib.sha256(executable.read_bytes()).hexdigest()
    if args.baseline_executable:
        args.baseline_executable = args.baseline_executable.resolve()
        metadata["baseline_executable"] = str(args.baseline_executable)
        metadata["baseline_binary_sha256"] = hashlib.sha256(args.baseline_executable.read_bytes()).hexdigest()
        metadata["process_order"] = "baseline,candidate,candidate,baseline (alternating by pair)"
        baseline_path = args.baseline_report or Path(f"{args.baseline_executable}.{metadata['suite']}.json")
        baseline = json.loads(baseline_path.read_text(encoding="utf-8"))
        if args.runtime_cutover:
            metadata["runtime_cutover"] = cutover_evidence(metadata, baseline["metadata"])
        validate_baseline(metadata, baseline)
    rows = []
    process_fixtures = []
    routes = []
    for pair in range(args.runs):
        variants = ["baseline", "candidate"] if pair % 2 == 0 else ["candidate", "baseline"]
        routes.extend((pair, variant) for variant in (variants if args.baseline_executable else ["candidate"]))
    for run, (pair, variant) in enumerate(routes):
        argv = [str(args.baseline_executable if variant == "baseline" else executable)]
        if args.check:
            argv.append("--check")
        if args.interpreter_only:
            argv.append("--interpreter-only")
        if args.workload:
            argv.append(f"--workload={args.workload}")
        if args.numeric_matrix:
            argv.append("--numeric-matrix")
        if args.source_forms:
            argv.append("--source-forms")
        if args.cost_breakdown:
            argv.append("--cost-breakdown")
        if args.micro_ops:
            argv.append("--micro-ops")
        if migration:
            argv.append(f"--shared-generic-migration={migration}")
        if names:
            argv.append("--fixture-evidence")
        if args.execution_controls:
            argv.append("--execution-controls")
        reverse = (pair // 2) % 2 if args.baseline_executable else pair % 2
        if reverse:
            argv.append("--reverse")
        start = time.perf_counter()
        stderr_path = output / f"run-{run}.stderr.log"
        with (output / f"run-{run}.csv").open("w", encoding="utf-8", newline="") as stdout, \
                stderr_path.open("wb") as stderr:
            subprocess.run(argv, cwd=ROOT, stdout=stdout, stderr=stderr, check=True)
        metadata[f"run_{run}_wall_seconds"] = time.perf_counter() - start
        if names:
            observed = process_fixture_hashes(stderr_path)
            if observed != metadata["fixture_sha256"]:
                raise EvidenceError(f"fixture bytes differ in process {run} ({variant}): {stderr_path}")
            process_fixtures.append(observed)
        with (output / f"run-{run}.csv").open(encoding="utf-8", newline="") as raw:
            measured = csv.DictReader(raw)
            for row in measured:
                row.update({key: int(row[key]) for key in ("size", "batch", "sample", "ns", "checksum")})
                row["run"] = run
                row["pair"] = pair
                row["variant"] = variant
                rows.append(row)
        print(f"Run {run + 1}/{len(routes)} ({variant}): all checksums pass", flush=True)
    counts = None
    if args.cost_counts:
        print("Collecting candidate instruction counts outside the timing runs", flush=True)
        counts = count_cost_workloads(executable, output, metadata["fixture_sha256"])
    if args.micro_counts:
        print("Observing micro instructions and running kg inspect outside the timing runs", flush=True)
        kg = executable.with_name("kg" + executable.suffix)
        counts = count_micro_workloads(executable, kg, output, metadata["fixture_sha256"])
    images = {executable: metadata["binary_sha256"]}
    if args.baseline_executable:
        images[args.baseline_executable] = metadata["baseline_binary_sha256"]
    for path, digest in images.items():
        if hashlib.sha256(path.read_bytes()).hexdigest() != digest:
            raise ValueError(f"benchmark image changed during measurement: {path}")
    if workload_digest(suite, migration) != metadata["workload_sha256"]:
        raise EvidenceError("benchmark inputs changed during build or measurement")
    if read_input(Path("Cargo.lock")).replace(b"\r\n", b"\n") != lock:
        raise EvidenceError("benchmark lockfile changed during build or measurement")
    summary = []
    for variant in sorted({row["variant"] for row in rows}):
        summary.extend(dict(row, variant=variant) for row in summarize([row for row in rows if row["variant"] == variant]))
    report = {"metadata": metadata, "summary": summary, "raw": rows}
    if names:
        report["process_fixtures"] = process_fixtures
    if args.interpreter_only and not args.numeric_matrix:
        report["processes"] = process_summary(report)
    if suite == "cost":
        report["cost_deltas"] = cost_deltas(report["processes"])
    if counts is not None:
        report["instruction_counts"] = counts
    if suite == "micro":
        report["micro_comparison"] = compare_micro_routes(report["processes"], counts)
    if args.baseline_executable:
        report["baseline"] = baseline
    (output / "results.json").write_text(json.dumps(report, indent=2, ensure_ascii=False), encoding="utf-8")
    if args.freeze_baseline:
        frozen = args.freeze_baseline.resolve()
        if frozen == executable.resolve():
            parser.error("freeze destination must be separate from the Cargo output")
        frozen.parent.mkdir(parents=True, exist_ok=True)
        if frozen.exists() and hashlib.sha256(frozen.read_bytes()).hexdigest() != metadata["binary_sha256"]:
            parser.error("freeze destination contains a different binary; use a new checkpoint path")
        snapshot = Path(str(frozen) + f".{metadata['suite']}.json")
        if snapshot.exists():
            parser.error("frozen matrix report already exists; preserve it and select another path")
        if not frozen.exists():
            shutil.copy2(executable, frozen)
        snapshot.write_text(json.dumps(report, indent=2), encoding="utf-8")
        print(f"Frozen baseline: {frozen}; report: {snapshot}")
    if args.execution_controls:
        for row in summary:
            print(f"{row['variant']} {row['workload']} {row['phase']}: {row['median_ns'] / 1000:.3f} us")
        print(f"Build wall time (excluded from execution): {metadata['build_wall_seconds']:.3f}s")
        return
    if migration:
        print(f"\nShared generic migration ({migration}); not a strict pair.")
    print("\nExecution median per complete workload (microseconds):")
    results = {(row["workload"], row["engine"]): row["median_ns"] / 1_000
               for row in summary if row["phase"] == "execute" and row["variant"] == "candidate"}
    if suite == "micro":
        for row in report["micro_comparison"]:
            print(f"{row['workload']}: Kagari VM={row['kagari_ns']/1000:.3f}; Lua={row['lua_ns']/1000:.3f}; "
                  f"paired VM/Lua={row['ratio']:.2f} [{row['ratio_min']:.2f}, {row['ratio_max']:.2f}]"
                  + (f"; Compact/entry={row['kagari_total']}; Compact/unit={row['kagari_total']/row['units']:.2f}"
                     if counts else ""))
        print(f"Build wall time (excluded from execution): {metadata['build_wall_seconds']:.3f}s")
        return
    if args.workload:
        names = (args.workload,)
    elif suite == "original":
        names = COMPACT_ORIGINAL
    else:
        names = sorted({name for name, engine in results if engine == "kagari_vm"})
    for name in names:
        vm, lua = results[name, "kagari_vm"], results[name, "lua54"]
        jit = results.get((name, "kagari_jit"))
        print(f"{name}: Kagari VM={vm:.3f}; Lua={lua:.3f}; VM/Lua={vm/lua:.2f}; "
              f"Kagari JIT={f'{jit:.3f}' if jit is not None else ('disabled' if args.interpreter_only else 'unsupported')}")
    if suite == "cost":
        print("\nIncrement over each control (ns/unit, median and process range; not an opcode latency):")
        for row in report["cost_deltas"]:
            if row["variant"] != "candidate":
                continue
            vm, lua, gap = (row[engine] for engine in ("kagari_vm", "lua54", "gap"))
            print(f"{row['case']} - {row['control']} ({row['unit']}): "
                  f"Kagari {vm['median_ns']:.2f} [{vm['min_ns']:.2f}, {vm['max_ns']:.2f}]; "
                  f"Lua {lua['median_ns']:.2f} [{lua['min_ns']:.2f}, {lua['max_ns']:.2f}]; "
                  f"extra Kagari cost {gap['median_ns']:.2f}")
    print(f"Build wall time (excluded from execution): {metadata['build_wall_seconds']:.3f}s")


def read_input(path: Path) -> bytes:
    return (ROOT / path).read_bytes()


def digest_inputs(paths, read) -> str:
    digest = hashlib.sha256()
    for path in paths:
        data = read(path)
        digest.update(path.as_posix().encode() + b"\0" + str(len(data)).encode() + b"\0" + data)
    return digest.hexdigest()


def workload_digest(suite: str, migration: str | None = None, read=read_input) -> str:
    """Hash the harness and selected suite inputs, not runtime sources."""
    source = BENCHMARK / "src"
    paths = [source / "main.rs"]
    if suite == "original":
        # Keep the full original inventory so a focused run can use a full freeze.
        paths.append(source / "workloads.rs")
        paths.extend(WORKLOADS / f"{name}.{extension}" for name in ORIGINAL for extension in ("kgr", "lua"))
    elif suite in ("cost", "micro"):
        module = "cost_breakdown.rs" if suite == "cost" else "micro_ops.rs"
        paths.extend(source / name for name in (module, "forms.rs", "profile.rs"))
        paths.extend(WORKLOADS / name for name in fixture_names(suite, migration))
    else:
        paths.append(source / {"forms": "forms.rs", "forms-migration": "forms.rs",
                               "controls": "execution_controls.rs", "numeric": "numeric.rs"}[suite])
        paths.extend(WORKLOADS / name for name in fixture_names(suite, migration))
    if suite == "controls":
        paths.append(WORKLOADS / "execution_controls.kgr")
    return digest_inputs(paths, read)


def cutover_inputs(suite: str, read) -> str:
    if suite == "original":
        paths = [BENCHMARK / "src/workloads.rs"]
        paths.extend(WORKLOADS / f"{name}.{ext}" for name in ORIGINAL for ext in ("kgr", "lua"))
        return digest_inputs(paths, read)

    forms_path = BENCHMARK / "src/forms.rs"
    forms = read(forms_path)

    def section(first, last):
        _, start, remainder = forms.partition(first)
        body, end, _ = remainder.partition(last)
        if not (start and end):
            raise EvidenceError("source-form workload definitions could not be located")
        # Visibility of the following helper is not part of the workload.
        return start + body.removesuffix(b"pub(super) ")

    end_constants = b"#[derive(Clone, Copy)]" if b"enum Migration" in forms else b"fn emit_fixture("
    constants = section(b"const N: i32", end_constants)
    recurrence = section(b"fn reference(", b"fn compile_forms(")
    paths = [WORKLOADS / name for name in fixture_names(suite)]
    return digest_inputs([forms_path, *paths],
                         lambda path: constants + recurrence if path == forms_path else read(path))


def registry_digest(lock: bytes) -> str:
    packages = tomllib.loads(lock.decode("utf-8"))["package"]
    external = sorted((p["name"], p["version"], p["source"], p.get("checksum"))
                      for p in packages if "source" in p)
    return hashlib.sha256(json.dumps(external).encode()).hexdigest()


def cutover_evidence(current: dict, frozen: dict) -> dict:
    revision = frozen["revision"]
    if not isinstance(revision, str) or not re.fullmatch("[0-9a-f]{40}", revision):
        raise EvidenceError("cutover baseline requires an exact Git commit")
    if frozen.get("git_status") != "":
        raise EvidenceError("cutover baseline requires a clean frozen checkout")

    def read_frozen(path: Path) -> bytes:
        return subprocess.check_output(["git", "show", f"{revision}:{path.as_posix()}"], cwd=ROOT)

    suite = current["suite"]
    frozen_lock = read_frozen(Path("Cargo.lock")).replace(b"\r\n", b"\n")
    if (workload_digest(suite, read=read_frozen) != frozen["workload_sha256"] or
            hashlib.sha256(frozen_lock).hexdigest() != frozen["lock_sha256"]):
        raise EvidenceError("frozen harness or lockfile does not match the baseline commit")
    input_sha = cutover_inputs(suite, read_input)
    if input_sha != cutover_inputs(suite, read_frozen):
        raise EvidenceError("runtime cutover changed measured workload input")
    registry_sha = registry_digest(read_input(Path("Cargo.lock")))
    if registry_sha != registry_digest(frozen_lock):
        raise EvidenceError("runtime cutover changed external package identities")
    return {"baseline_revision": revision, "input_sha256": input_sha, "registry_sha256": registry_sha,
            **{f"{variant}_{key}": metadata[key]
               for variant, metadata in (("baseline", frozen), ("candidate", current))
               for key in ("workload_sha256", "lock_sha256")}}


if __name__ == "__main__":
    main()
