"""Build once, then run isolated matched Kagari/Lua measurements and save raw data."""
from __future__ import annotations

import argparse
from collections.abc import Sequence
import csv
from datetime import datetime, timezone
import hashlib
import json
from pathlib import Path
import re
import subprocess
import time

import environment
from baseline import (
    fixture_hashes, freeze_baseline, kbc_hashes, load_baseline, named_executable, native_harness_digest,
    workload_digest,
)
from results import (
    AOT_SETUP, COST_CASES, COST_ITERATIONS, FORMS, JIT_SETUP, MICRO_CASES, MICRO_GROUPS, NATIVE_SUITES, ORIGINAL,
    SCRIPT_ENGINES, EvidenceError, compare_lua_routes, cost_deltas, diagnostic_process_summary,
    fixture_names, is_vm_timing, micro_cases, native_report, process_summary, summarize, timing_comparisons,
)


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


def count_cost_workloads(executable: Path, output: Path, metadata: dict) -> dict:
    reports = {}
    for case in COST_CASES:
        name = f"cost_{case}"
        stdout_path = output / f"counts-{name}.log"
        stderr_path = output / f"counts-{name}.stderr.log"
        with stdout_path.open("wb") as stdout, stderr_path.open("wb") as stderr:
            subprocess.run([str(executable), "--cost-breakdown", f"--profile={name}", "--fixture-evidence",
                            f"--overflow-checks={metadata['overflow_checks']}"],
                           cwd=environment.ROOT, stdout=stdout, stderr=stderr, check=True)
        if process_fixture_hashes(stderr_path) != metadata["fixture_sha256"]:
            raise EvidenceError(f"fixture bytes differ in opcode observation for {name}")
        reports[name] = dict(parse_cost_counts(name, stdout_path.read_text(encoding="utf-8")),
                             units=COST_ITERATIONS)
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


def count_micro_workloads(executable: Path, kg: Path, output: Path, metadata: dict) -> dict:
    evidence = output / "micro-evidence"
    evidence.mkdir()
    stdout_path, stderr_path = evidence / "observer.log", evidence / "observer.stderr.log"
    with stdout_path.open("wb") as stdout, stderr_path.open("wb") as stderr:
        subprocess.run([str(executable), "--micro-ops", f"--micro-counts={evidence}", "--fixture-evidence",
                        f"--overflow-checks={metadata['overflow_checks']}"],
                       cwd=environment.ROOT, stdout=stdout, stderr=stderr, check=True)
    if process_fixture_hashes(stderr_path) != metadata["fixture_sha256"]:
        raise EvidenceError("fixture bytes differ in micro opcode observation")
    reports = {}
    for section in stdout_path.read_text(encoding="utf-8").split("PROFILE_WORKLOAD,")[1:]:
        name = section.splitlines()[0]
        if name in reports or name not in MICRO_CASES:
            raise EvidenceError(f"unexpected micro observation: {name}")
        report = parse_cost_counts(name, f"PROFILE_WORKLOAD,{section}")
        with (evidence / f"{name}.inspect").open("wb") as disassembly:
            subprocess.run([str(kg), "inspect", str(evidence / f"{name}.kbc")],
                           cwd=environment.ROOT, stdout=disassembly, check=True)
        text = (evidence / f"{name}.inspect").read_text(encoding="utf-8")
        static = set(re.findall(r"^  \d+: (\w+)", text, re.MULTILINE))
        if missing := report["kagari_opcodes"].keys() - static:
            raise EvidenceError(f"observed opcodes absent from {name} disassembly: {missing}")
        if name == "tail_recursion":
            # Observation deliberately disables frame reuse. The ordinary timed route
            # completed with 1 KiB of Scratch, and every self call is directly followed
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


def render_lua_comparison(metadata: dict, comparison: list[dict], summary: list[dict],
                          native: Sequence[dict] = (), images: Sequence[dict] = ()) -> str:
    machine = metadata["machine"]
    cpu = machine.get("cpu") or machine.get("processor") or "unknown CPU"
    jit = [row for row in summary if row["engine"] == "kagari_jit"
           and row["variant"] == "candidate" and row["phase"] == "execute"]
    jit_mode = ("disabled" if metadata["interpreter_only"] else
                "probed" if native else "measured separately" if jit else "not measured")
    aot_mode = "; Kagari AOT: probed" if metadata.get("aot") else ""
    lines = [
        "# Kagari vs. Lua execution",
        "",
        f"- Revision: `{metadata['revision']}` ({'dirty' if metadata['git_status'] else 'clean'})",
        f"- Machine: {cpu}; {machine['platform']}",
        f"- Profile: {metadata['profile']}; Lua: {metadata['lua_version']}; Kagari JIT: {jit_mode}{aot_mode}",
        f"- Run: {'checksum check, not a performance baseline' if metadata['check'] else 'timing'}; "
        f"warmups: {metadata['warmups_per_route']}; samples per process: {metadata['samples_per_process']}",
        "",
        "Times are medians of process medians, in µs per complete workload invocation, excluding setup.",
        "Lua/VM (higher is better) inverts the median within-process VM/Lua time ratio and its range.",
        "`results.json` keeps VM/Lua (lower is better). Only candidate processes contribute; this is not a regression gate.",
        "Compact counts per unit (iteration or call) are from a separate observation run, when available.",
        "",
        "| Suite / workload | Kagari VM (µs/invocation) | Lua (µs/invocation) | Lua/VM [range] | Processes | Compact/unit |",
        "| --- | ---: | ---: | ---: | ---: | ---: |",
    ]
    for row in comparison:
        count = row.get("compact_per_unit")
        compact = "" if count is None else f"{count:.2f}"
        label = f"`{row.get('suite', metadata['suite'])}` / `{row['workload']}`"
        lines.append(f"| {label} | {row['kagari_ns']/1000:.3f} | "
                     f"{row['lua_ns']/1000:.3f} | {1 / row['ratio']:.2f}× "
                     f"[{1 / row['ratio_max']:.2f}, {1 / row['ratio_min']:.2f}] | {row['processes']} | {compact} |")
    if native:
        lines.extend(render_native_comparison(metadata, native, images))
    elif jit:
        lines.extend(["", "## Separate Kagari JIT timings", "",
                      "| Workload | Kagari JIT (µs/invocation) |", "| --- | ---: |"])
        lines.extend(f"| `{row['workload']}` | {row['median_ns']/1000:.3f} |" for row in jit)
    return "\n".join(lines) + "\n"


def render_native_comparison(metadata: dict, workloads: Sequence[dict], images: Sequence[dict]) -> list[str]:
    def label(row, key):
        return f"`{row.get('suite', metadata['suite'])}` / `{row[key]}`"

    def micros(ns):
        return f"{ns / 1000:.3f}" if ns is not None else "—"

    def route_cell(routes, engine):
        if engine not in routes:
            return "not requested"
        route = routes[engine]
        status = route.get("status")
        if status == "unsupported":
            deployments = {probe["deployed"] for probe in route["probes"]}
            reason = ("no native frames" if deployments == {True} else "image not deployed" if deployments == {False}
                      else "image not deployed in every process")
            return f"unsupported ({reason})"
        timing = micros(route["hot_median_ns"])
        return f"{timing} ({status})" if status else timing

    lines = ["", "## Hot execution and observed script frames", "",
             "µs per invocation; status comes from a separate, untimed probe. Host/provider work is not counted as script frames.",
             "Full-native means only frames of the requested native backend; mixed also entered interpreter frames.",
             "Unsupported routes are not timed. Exact per-process frame counts are in `results.json`.", "",
             "| Suite / workload | Kagari Interpreter | Kagari JIT | Kagari AOT | Lua |",
             "| --- | ---: | ---: | ---: | ---: |"]
    for row in workloads:
        cells = [route_cell(row["routes"], engine) for engine in (*SCRIPT_ENGINES, "lua54")]
        lines.append(f"| {label(row, 'workload')} | {' | '.join(cells)} |")

    stages = (*((phase, "kagari_jit") for phase in JIT_SETUP),
              *((phase, "kagari_aot") for phase in AOT_SETUP))
    headers = " | ".join(f"`{phase}`" if phase != "program_link" else "AOT `program_link`"
                         for phase, _ in stages)
    lines.extend(["", "## Native preparation (µs per linked image)", "",
                  "Medians across processes for stages actually emitted; — means no timing was emitted.",
                  "These stages exclude hot execution and are not a total cold-start measurement.",
                  "Other recorded setup stages are in the per-suite timing summary.", "",
                  f"| Suite / linked image | {headers} |", "| --- |" + " ---: |" * len(stages)])
    for row in images:
        prep = {(stage["phase"], stage["engine"]): stage["median_ns"] for stage in row["preparation"]}
        lines.append(f"| {label(row, 'image')} | {' | '.join(micros(prep.get(stage)) for stage in stages)} |")

    lines.extend(["", "## Compiled machine text (bytes per linked image)", "",
                  "Compiled body text only, not artifact/DLL size, reserved memory, or RSS. Forms share one image.",
                  "Ranges show min–max across processes when sizes differ.", "",
                  "| Suite / linked image | Kagari Interpreter | Kagari JIT | Kagari AOT |",
                  "| --- | ---: | ---: | ---: |"])
    for row in images:
        sizes = []
        for engine in SCRIPT_ENGINES:
            values = row["code_bytes"].get(engine)
            sizes.append("not requested" if values is None else str(values[0]) if min(values) == max(values)
                         else f"{min(values)}–{max(values)}")
        lines.append(f"| {label(row, 'image')} | {' | '.join(sizes)} |")
    return lines


def profile_args(parser, argv, root: Path, *, defaults=()):
    """Select validated worker names before either platform creates output or builds."""
    parser.add_argument("--overflow-checks", choices=("on", "off"), default="on")
    parser.add_argument("workloads", nargs="*", help="Matched workloads, or awfy --only NAME")
    parser.add_argument("--only", help="Select one workload")
    matrices = parser.add_mutually_exclusive_group()
    matrices.add_argument("--source-forms", action="store_true")
    matrices.add_argument("--micro-ops", action="store_true")
    args = parser.parse_args(argv)
    args.awfy = args.workloads == ["awfy"]
    if args.awfy:
        if not args.only or args.micro_ops or args.source_forms:
            parser.error("AWFY profiling requires awfy --only NAME without matched flags")
        manifest = root / "benchmarks/suites/awfy/cases.csv"
        try:
            with manifest.open(encoding="utf-8", newline="") as stream:
                records = csv.DictReader(stream)
                if records.fieldnames != ["name", "java", "group", "size", "check", "dev", "bench", "helpers"]:
                    parser.error(f"invalid AWFY header: {manifest}")
                cases = [row["name"] for row in records]
        except (OSError, csv.Error) as error:
            parser.error(str(error))
        if not re.fullmatch(r"[A-Za-z0-9_-]+", args.only):
            parser.error("invalid AWFY workload name")
    else:
        cases = MICRO_CASES if args.micro_ops else FORMS if args.source_forms else ORIGINAL
        if args.only is not None and args.workloads:
            parser.error("do not mix matched workloads and --only")
    if args.only is not None:
        args.workloads = [args.only]
    if not args.workloads and defaults:
        args.workloads = list(cases if args.source_forms or args.micro_ops else defaults)
    if not args.workloads or any(name not in cases for name in args.workloads):
        parser.error(f"select workloads from {tuple(cases)}")
    if len(set(args.workloads)) != len(args.workloads):
        parser.error("select each workload once")
    return args


def profile_worker(args, name: str) -> list[str]:
    policy = ["--overflow-checks=off"] if args.overflow_checks == "off" else []
    if args.awfy:
        mode = "profile-jit" if getattr(args, "jit", False) else "profile"
        return ["awfy", mode, name, *policy]
    worker = ["--interpreter-only", f"--profile={name}", *policy]
    if args.source_forms:
        worker.append("--source-forms")
    if args.micro_ops:
        worker.append("--micro-ops")
    return worker


def parse_args(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--overflow-checks", choices=("on", "off"), default="on")
    parser.add_argument("--check", action="store_true", help="One checksum sample per route, without warmup")
    parser.add_argument("--runs", type=int,
                        help="Fixed process count per suite; default: 7 paired, 1 freeze, otherwise 2")
    parser.add_argument("--interpreter-only", action="store_true",
                        help="Skip native backend preparation and execution")
    parser.add_argument("--aot", action="store_true",
                        help="Include AOT alongside JIT in the selected ordinary suite (Windows x86_64 MSVC)")
    selection = parser.add_mutually_exclusive_group()
    selection.add_argument("--all-native", action="store_true",
                           help="Run all original, form and micro workloads with interpreter, JIT, AOT and Lua")
    selection.add_argument("--workload", choices=ORIGINAL, help="Select one original workload")
    selection.add_argument("--numeric-matrix", action="store_true",
                           help="Measure bounded numeric/bit/cast loops in every numeric domain")
    selection.add_argument("--source-forms", action="store_true",
                           help="Measure unchanged recurrence forms, byte state, strings and host callbacks")
    selection.add_argument("--cost-breakdown", action="store_true",
                           help="Compare matched numeric, array and call cases against their controls")
    selection.add_argument("--micro-ops", action="store_true",
                           help="Measure matched low-level operations")
    focus = parser.add_mutually_exclusive_group()
    focus.add_argument("--only", metavar="CASE[,CASE...]", help="Select exact micro workload names")
    focus.add_argument("--group", choices=MICRO_GROUPS, help="Select a micro workload group")
    parser.add_argument("--kagari-only", action="store_true", help="Measure micro VM execution without Lua")
    parser.add_argument("--precompile", action="store_true",
                        help="Compile selected micro KBC once per image, then verify and link in each process")
    parser.add_argument("--micro-counts", action="store_true",
                        help="Observe each micro entry separately and inspect its exact Compact artifact with kg")
    parser.add_argument("--cost-counts", action="store_true",
                        help="Collect candidate instruction counts after the cost timing runs")
    selection.add_argument("--execution-controls", action="store_true",
                           help="Measure parked owned roots and ordered retirement separately")
    baseline = parser.add_mutually_exclusive_group()
    baseline.add_argument("--baseline", type=named_executable, dest="baseline_executable", metavar="NAME",
                          help="Pair with a named freeze under target/bench/baselines")
    baseline.add_argument("--baseline-executable", type=Path,
                          help="Interleave the selected unchanged workloads with a saved release binary")
    parser.add_argument("--baseline-report", type=Path,
                        help="Defaults to BASELINE.<suite>.json beside the baseline executable")
    parser.add_argument("--freeze-baseline", type=Path,
                        help="Save this ordinary binary and matrix report after successful measurements")
    args = parser.parse_args(argv)
    suite = ("forms" if args.source_forms else
             "cost" if args.cost_breakdown else "micro" if args.micro_ops else
             "controls" if args.execution_controls else
             "numeric" if args.numeric_matrix else "all-native" if args.all_native else "original")
    if args.cost_counts and suite != "cost":
        parser.error("--cost-counts requires --cost-breakdown")
    if args.micro_counts and suite != "micro":
        parser.error("--micro-counts requires --micro-ops")
    if args.only is not None or args.group or args.kagari_only or args.precompile:
        if suite != "micro":
            parser.error("--only, --group, --kagari-only and --precompile require --micro-ops")
        if args.micro_counts and (args.kagari_only or args.precompile):
            parser.error("micro counts require both engines and source compilation")
        args.interpreter_only = True
    args.micro_cases = list(MICRO_GROUPS[args.group]) if args.group else list(MICRO_CASES)
    if args.only is not None:
        selected = [name.strip() for name in args.only.split(",")]
        if len(set(selected)) != len(selected) or not set(selected) <= MICRO_CASES.keys():
            parser.error("specify unique micro names from: " + ", ".join(MICRO_CASES))
        args.micro_cases = selected
    interpreter_required = (suite not in (*NATIVE_SUITES, "all-native") or args.baseline_executable
                            or args.freeze_baseline or args.micro_counts)
    args.aot = args.aot or args.all_native
    if args.aot and (args.interpreter_only or interpreter_required):
        parser.error("--aot/--all-native requires an ordinary original, source forms, or micro timing run "
                     "without interpreter-only, baseline, freeze, or instruction-count options")
    args.interpreter_only = bool(args.interpreter_only or interpreter_required)
    if args.runs is None:
        args.runs = 7 if args.baseline_executable else 1 if args.freeze_baseline else 2
    if args.runs < 1:
        parser.error("--runs must be positive")
    if args.baseline_report and not args.baseline_executable:
        parser.error("--baseline-report requires --baseline or --baseline-executable")
    if args.freeze_baseline and (args.baseline_executable or args.check or args.numeric_matrix):
        parser.error("freeze an ordinary unpaired timing suite")
    if args.baseline_executable and args.numeric_matrix:
        parser.error("numeric diagnostics are outside paired interpreter acceptance")
    return parser, args, suite


def main(argv: Sequence[str] | None = None) -> None:
    parser, args, suite = parse_args(argv)
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%S.%fZ")
    output = environment.ROOT / "target/bench/runs" / stamp
    output.mkdir(parents=True)
    metadata = environment.run_metadata(stamp) | {
        "cache": "Rust build reused when available; fresh process/state per run; warmed execution measured separately from setup",
        "samples_per_process": 1 if args.check else 11,
        "warmups_per_route": 0 if args.check else 3,
        "setup_samples_per_workload": 1,
        "runs": args.runs, "check": args.check, "overflow_checks": args.overflow_checks,
        "paired": bool(args.baseline_executable),
        "suite": suite,
        "workload": args.workload,
        "interpreter_only": args.interpreter_only,
    }
    suites = NATIVE_SUITES if args.all_native else (suite,)
    configs = {name: suite_metadata(args, name) for name in suites}
    if not args.interpreter_only:
        metadata["aot"] = args.aot
        metadata["features"] = "kagari source,jit,stdlib (+aot-build on x86_64 Windows MSVC); mlua lua54,vendored"
        metadata["native_harness_sha256"] = native_harness_digest()
    print(f"Output: {output}", flush=True)
    executable = environment.build_benchmark(output, metadata, micro_counts=args.micro_counts)
    reports = {}
    for name, config in configs.items():
        destination = output / name if args.all_native else output
        destination.mkdir(exist_ok=True)
        reports[name] = run_suite(parser, args, destination, metadata | config, executable)
    if args.all_native:
        combined = {"metadata": metadata,
                    "suites": {name: f"{name}/results.json" for name in suites}}
        for key in ("lua_comparison", "native_comparison", "native_images"):
            combined[key] = [row | {"suite": name} for name, report in reports.items() for row in report[key]]
        (output / "results.json").write_text(json.dumps(combined, indent=2, ensure_ascii=False), encoding="utf-8")
        markdown = write_comparison(output, combined)
        print(f"\n{markdown}", end="")
    print(f"Build wall time (excluded from execution): {metadata['build_wall_seconds']:.3f}s")


def suite_metadata(args, suite: str) -> dict:
    metadata = {
        "suite": suite,
        "workloads": {"controls": "owned execution controls", "numeric": "numeric matrix",
                      "forms": "unchanged source forms, byte state, strings and host callbacks",
                      "cost": "matched numeric, array and call cases with controls",
                      "micro": "matched control, data, dispatch, allocation, string and float operations",

                      "original": args.workload or "all seven original workloads"}[suite],
        "setup_scope": ("excluded; lifecycle only" if suite == "controls" else
                        "per workload" if suite in ("original", "micro") else
                        "one matrix image with per-export interpreter runtime init"
                        if suite == "forms" and not args.interpreter_only else "one matrix module per process"),
        "workload_sha256": workload_digest(suite),
    }
    if suite == "micro" and args.interpreter_only:
        metadata.update(micro_cases=args.micro_cases, kagari_only=args.kagari_only, precompiled=args.precompile,
                        workloads=", ".join(args.micro_cases))
        if args.precompile:
            metadata["setup_scope"] = "compile once per image; read, verify and link each workload per process"
    if suite == "original":
        metadata["original_inventory"] = ORIGINAL
    if suite == "controls":
        metadata["controls_model"] = "compact-async"
    if names := fixture_names(suite):
        metadata["fixture_sha256"] = fixture_hashes(names)
    return metadata



def run_csv(argv, output, stem, fixtures, *, numeric=("size", "batch", "sample", "ns", "checksum")):
    start = time.perf_counter()
    stderr_path = output / f"{stem}.stderr.log"
    csv_path = output / f"{stem}.csv"
    with csv_path.open("w", encoding="utf-8", newline="") as stdout, stderr_path.open("wb") as stderr:
        subprocess.run(argv, cwd=environment.ROOT, stdout=stdout, stderr=stderr, check=True)
    wall = time.perf_counter() - start
    observed = process_fixture_hashes(stderr_path) if fixtures else None
    if fixtures and observed != fixtures:
        raise EvidenceError(f"fixture bytes differ in {stem}: {stderr_path}")
    with csv_path.open(encoding="utf-8", newline="") as raw:
        rows = list(csv.DictReader(raw))
    for row in rows:
        row.update({key: int(row[key]) for key in numeric})
    return rows, wall, observed


def precompile_micro(executable, output, metadata, selection):
    directory = output / "kbc"
    directory.mkdir()
    argv = [str(executable), "--micro-ops", "--interpreter-only", "--fixture-evidence",
            f"--emit-kbc={directory}", *selection]
    rows, wall, _ = run_csv(argv, output, "precompile", metadata["fixture_sha256"])
    names = micro_cases(metadata)
    expected = {(name, MICRO_CASES[name]) for name in names}
    if (len(rows) != len(names) or {(r["workload"], r["size"]) for r in rows} != expected
            or any((r["phase"], r["engine"], r["batch"], r["sample"], r["checksum"]) !=
                   ("source_to_artifact", "kagari_vm", 1, 0, 0) or r["ns"] < 0 for r in rows)):
        raise EvidenceError("invalid micro precompile rows")
    metadata["precompile_wall_seconds"] = wall
    metadata["compile_ns"] = {row["workload"]: row["ns"] for row in rows}
    metadata["kbc_sha256"] = kbc_hashes(directory, names)
    return directory


def run_suite(parser, args, output: Path, metadata: dict, executable: Path) -> dict:
    suite = metadata["suite"]
    names = fixture_names(suite)
    selection = [f"--overflow-checks={args.overflow_checks}"]
    if args.only or args.group:
        selection.append("--only=" + ",".join(args.micro_cases))
    artifacts = {}
    if args.baseline_executable:
        args.baseline_executable = args.baseline_executable.resolve()
        baseline, directory = load_baseline(args.baseline_executable, args.baseline_report, metadata)
        if directory:
            artifacts["baseline"] = directory
    if args.precompile:
        artifacts["candidate"] = precompile_micro(executable, output, metadata, selection)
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
        if args.aot:
            argv.append("--aot")
        if args.workload:
            argv.append(f"--workload={args.workload}")
        if suite != "original":
            argv.append({"numeric": "--numeric-matrix", "forms": "--source-forms",
                         "cost": "--cost-breakdown", "micro": "--micro-ops",
                         "controls": "--execution-controls"}[suite])
        argv.extend(selection)
        if args.kagari_only:
            argv.append("--kagari-only")
        if args.precompile:
            argv.append(f"--load-kbc={artifacts[variant]}")
        if names:
            argv.append("--fixture-evidence")
        reverse = (pair // 2) % 2 if args.baseline_executable else pair % 2
        if reverse:
            argv.append("--reverse")
        measured, wall, observed = run_csv(argv, output, f"run-{run}", metadata.get("fixture_sha256"))
        metadata[f"run_{run}_wall_seconds"] = wall
        if names:
            process_fixtures.append(observed)
        for row in measured:
            row.update(run=run, pair=pair, variant=variant)
        rows.extend(measured)
        print(f"{suite}: run {run + 1}/{len(routes)} ({variant}): all checksums pass", flush=True)
    counts = None
    if args.cost_counts:
        print("Collecting candidate instruction counts outside the timing runs", flush=True)
        counts = count_cost_workloads(executable, output, metadata)
    if args.micro_counts:
        print("Observing all micro instructions and running kg inspect outside the timing runs", flush=True)
        kg = executable.with_name("kg" + executable.suffix)
        # The separate observer has no --only mode. Validate its complete evidence before selection.
        observed = count_micro_workloads(executable, kg, output, metadata)
        counts = {name: observed[name] for name in args.micro_cases}
    for variant, directory in artifacts.items():
        key = "baseline_kbc_sha256" if variant == "baseline" else "kbc_sha256"
        if kbc_hashes(directory, args.micro_cases) != metadata[key]:
            raise EvidenceError(f"{variant} KBC changed during measurement")
    images = {executable: metadata["binary_sha256"]}
    if args.baseline_executable:
        images[args.baseline_executable] = metadata["baseline_binary_sha256"]
    for path, digest in images.items():
        if hashlib.sha256(path.read_bytes()).hexdigest() != digest:
            raise ValueError(f"benchmark image changed during measurement: {path}")
    if workload_digest(suite) != metadata["workload_sha256"]:
        raise EvidenceError("benchmark inputs changed during build or measurement")
    if (harness := metadata.get("native_harness_sha256")) and native_harness_digest() != harness:
        raise EvidenceError("native benchmark harness changed during build or measurement")
    if hashlib.sha256(environment.cargo_lock()).hexdigest() != metadata["lock_sha256"]:
        raise EvidenceError("benchmark lockfile changed during build or measurement")
    report = {"metadata": metadata, "raw": rows}
    if names:
        report["process_fixtures"] = process_fixtures
    if suite in NATIVE_SUITES and not args.interpreter_only:
        report.update(native_report(report))
        processes = report["processes"]
    else:
        if args.interpreter_only and suite != "numeric":
            processes = report["processes"] = process_summary(report)
        else:
            processes = diagnostic_process_summary(rows)
        report["summary"] = summarize(processes)
    if suite == "cost":
        report["cost_deltas"] = cost_deltas(processes)
    if counts is not None:
        report["instruction_counts"] = counts
    if suite == "micro" and args.interpreter_only:
        report_micro(report)
    comparison = [] if args.kagari_only else compare_lua_routes(processes, counts)
    if comparison:
        report["lua_comparison"] = comparison
    if args.baseline_executable:
        report["baseline"] = baseline
        if not args.check:
            vm = [row for row in processes if is_vm_timing(row)]
            report["vm_comparison"] = timing_comparisons(vm, args.runs)
    markdown = write_comparison(output, report)
    (output / "results.json").write_text(json.dumps(report, indent=2, ensure_ascii=False), encoding="utf-8")
    if args.freeze_baseline:
        frozen = args.freeze_baseline.resolve()
        try:
            snapshot = freeze_baseline(frozen, executable, report, artifacts.get("candidate"))
        except EvidenceError as error:
            parser.error(str(error))
        print(f"Frozen baseline: {frozen}; report: {snapshot}")
    if not args.all_native:
        print(f"\n{markdown}", end="")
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
    return report


def report_micro(report: dict) -> None:
    """Keep cumulative timed work distinct from wall time and paired estimators."""
    meta = report["metadata"]
    count = meta["runs"] * (2 if meta["paired"] else 1)
    stages = {}
    for row in report["raw"]:
        phase = row["phase"] if row["phase"] != "execute" else f"execute_{row['engine']}"
        stages[phase] = stages.get(phase, 0) + row["ns"]
    wall = sum(meta[f"run_{i}_wall_seconds"] for i in range(count))
    report["time_seconds"] = {
        "build_wall": meta["build_wall_seconds"],
        "precompile_wall": meta.get("precompile_wall_seconds", 0),
        "measurement_wall": wall,
        "measured_phases": {key: ns / 1e9 for key, ns in stages.items()},
        "warmups_and_other": wall - sum(stages.values()) / 1e9,
    }
    mode = "checksum check" if meta["check"] else "timing"
    routes = "VM only" if meta["kagari_only"] else "VM + Lua"
    print(f"Micro {mode}: {len(micro_cases(meta))}/{len(MICRO_CASES)} workloads, {routes}, processes={count}")
    if meta["precompiled"]:
        print(f"Precompile wall: {meta['precompile_wall_seconds']:.3f}s "
              f"(candidate compile {sum(meta['compile_ns'].values()) / 1e9:.3f}s)")
    print(f"Measurement wall: {wall:.3f}s; cumulative sampled phases (excluding warmups):")
    print("  " + ", ".join(f"{key}={ns / 1e9:.4f}s" for key, ns in stages.items()))


def render_paired_comparison(rows: list[dict]) -> str:
    lines = ["", "## Paired VM timings", "",
             "Median candidate/baseline time ratio [min, max] across pairs (lower is better).",
             "Positive change means slower. Descriptive only; run `scripts/bench.py gates` for validated regression gates.", "",
             "| Workload | Phase | Baseline (µs) | Candidate (µs) | Candidate/baseline [range] | Change |",
             "| --- | --- | ---: | ---: | ---: | ---: |"]
    for row in rows:
        ratio = change = "n/a"
        if row["ratio"] is not None:
            ratio = f"{row['ratio']:.4f} [{row['min_ratio']:.4f}, {row['max_ratio']:.4f}]"
            change = f"{row['change_percent']:+.2f}%"
        lines.append(f"| `{row['workload']}` | {row['phase']} | {row['baseline_ns']/1000:.3f} | "
                     f"{row['candidate_ns']/1000:.3f} | {ratio} | {change} |")
    return "\n".join(lines) + "\n"


def write_comparison(output: Path, report: dict) -> str:
    meta = report["metadata"]
    if "lua_comparison" in report:
        markdown = render_lua_comparison(meta, report["lua_comparison"], report.get("summary", []),
                                         report.get("native_comparison", []), report.get("native_images", []))
    else:
        mode = "checksum check, not a performance baseline" if meta["check"] else "timing"
        markdown = f"# Kagari VM: {meta['suite']} ({mode})\n\nRevision: `{meta['revision']}`\n"
        if "vm_comparison" not in report:
            lines = ["", "| Workload | Phase | Median (µs) |", "| --- | --- | ---: |"]
            for row in report["summary"]:
                if is_vm_timing(row):
                    lines.append(f"| `{row['workload']}` | {row['phase']} | {row['median_ns']/1000:.3f} |")
            markdown += "\n".join(lines) + "\n"
    markdown += f"\nKagari integer overflow checks are {meta['overflow_checks']}.\n"
    if "vm_comparison" in report:
        markdown += render_paired_comparison(report["vm_comparison"])
    (output / "report.md").write_text(markdown, encoding="utf-8")
    return markdown


if __name__ == "__main__":
    main()
