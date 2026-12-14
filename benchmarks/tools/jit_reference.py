"""Compare matched native workers with the strongest observed CLIF by kernel."""
import argparse
from datetime import datetime, timezone
import json
from pathlib import Path
from statistics import geometric_mean, median

import jit_pair
from baseline import digest_inputs, kbc_hashes, native_harness_digest, workload_digest
from environment import ROOT, run_metadata
from results import MICRO_CASES, require

ORDER = ("none", "original", "speed-latch", "speed", "forms", "speed_and_size-latch",
         "speed_and_size", "micro", "none-latch")
LEVELS = tuple(label for label in ORDER if label not in ("original", "forms", "micro"))
RECURRENCE = ("forms_direct", "forms_helper", "forms_specialized", "forms_specialized_bounded")
# One row per distinct workload. A missing target marks a diagnostic contrast.
CASES = {
    "arithmetic": (1.10, ("arithmetic", "arithmetic_unsigned", "arithmetic_unsigned_bounded")),
    "float_f64_loop": (1.10, ("float_f64_loop",)),
    "branches": (1.10, ("branches", "branches_specialized", "branches_specialized_bounded")),
    "nested_loop": (1.10, ("nested_loop", "nested_loop_bounded")),
    "calls": (1.10, ("calls", "calls_inline", "calls_specialized", "calls_specialized_bounded")),
    "forms_concrete_generic": (1.10, RECURRENCE),
    "forms_interface": (1.10, RECURRENCE),
    "array_i32_rw": (1.15, ("array_i32_rw", "array_i32_rw_proven")),
    "array_ref_rw": (1.15, ("array_ref_rw",)),
    "struct_field_flat_rw": (1.15, ("struct_field_flat_rw", "struct_field_scalarized")),
    "struct_field_rw": (1.15, ("struct_field_rw", "struct_field_scalarized")),
    "fibonacci": (1.30, ("fibonacci", "fib_inline", "fib_inline_bounded",
                         *(f"fib_depth_{d}_bounded" for d in range(3, 7)))),
    "switch_call": (1.30, ("switch_call", "switch_call_table", "switch_call_bounded")),
    "switch_dispatch": (None, ("switch_dispatch", "switch_dispatch_table", "switch_dispatch_bounded")),
    "forms_direct": (None, RECURRENCE),
    "forms_helper": (None, RECURRENCE),
    "array_ref_rw_host": (None, ("array_ref_rw",)),
    "interface_poly": (None, ("interface_poly", "interface_poly_scalarized")),
}


def compare(times, contracts):
    comparisons = []
    for name, (limit, variants) in CASES.items():
        inputs = contracts["execute", name]
        for variant in variants:
            require(contracts["execute", variant] == inputs, f"mismatch for {name}/{variant}")
        kg = [row["jit", name] for row in times]
        controls = {f"{level}/{variant}": [row[level, variant] for row in times]
                    for level in LEVELS for variant in variants}
        # Choose one fixed level and algorithm for the series, never the best sample per round.
        winner = min(controls, key=lambda label: median(controls[label]))
        raw = controls[winner]
        ratios = [t / control for t, control in zip(kg, raw, strict=True)]
        comparisons.append(dict(workload=name, limit=limit, size=inputs[0], checksum=inputs[1],
                                jit_ns=kg, controls_ns=controls, reference=winner, raw_ns=median(raw),
                                ratio=median(ratios), min_ratio=min(ratios), max_ratio=max(ratios)))
    return comparisons


def prepare(args, label, out):
    raw = label in LEVELS
    only = ",".join(n for n in CASES if n in MICRO_CASES) if label == "micro" else None
    config = argparse.Namespace(suite="raw" if raw else label, worker=args.raw if raw else args.jit,
                                compare_overflow=False, overflow_checks=args.overflow_checks, only=only,
                                level=label.removesuffix("-latch") if raw else None, collections=False)
    info = jit_pair.prepare(config, "worker", out / label)
    if label.endswith("-latch"):
        info["argv"].append("--latch")
    return info


def evidence(label, path, policy):
    lines = path.read_text(encoding="utf-8").splitlines()
    expected = (f"(overflow checks {str(policy == 'on').lower()})" if label in LEVELS
                else f"BENCH_OVERFLOW_CHECKS,{policy}")
    require(sum(expected in line for line in lines) == 1, f"missing overflow policy at {path}")
    if label in LEVELS:
        latch = str(label.endswith("-latch")).lower()
        require(lines.count(f"RAW_LOOP_LATCH,{latch}") == 1, f"missing loop layout at {path}")
    if label == "micro":
        calls = [line.split(",") for line in lines if line.startswith("UNOBSERVED_JIT_ENTRIES,switch_call,")]
        require(len(calls) == 1 and len(calls[0]) == 4, f"missing switch_call route at {path}")
        outer, entries = map(int, calls[0][2:])
        require(outer == 14 and entries % outer == 0, f"irregular switch_call count at {path}")
        return entries // outer


def run(args):
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%S.%fZ")
    out = ROOT / "target/bench/runs" / f"{stamp}-jit-reference"
    out.mkdir(parents=True)
    print(f"Output: {out}", flush=True)
    raw = Path("benchmarks/examples/raw_cranelift")
    metadata = dict(driver=run_metadata(stamp), settings=vars(args), native_harness=native_harness_digest(),
                    source={s: workload_digest(s) for s in ORDER if s not in LEVELS},
                    raw_source=digest_inputs([raw / "main.rs", raw / "kernels.rs"]),
                    cache="fresh processes, micro KBC prepared once, setup excluded")
    workers = {label: prepare(args, label, out) for label in ORDER}
    (out / "metadata.json").write_text(json.dumps(dict(metadata, workers=workers), indent=2, default=str),
                                       encoding="utf-8")
    contracts, times, runs, counts = {}, [], [], []
    for i in range(args.rounds):
        offset = 4 * i % len(ORDER)
        flags = ["--reverse"] if i % 2 else []
        row = {}
        for label in ORDER[offset:] + ORDER[:offset]:
            suite = "raw" if label in LEVELS else label
            data, code = jit_pair.process(suite, workers[label], out / label, f"run-{i}", flags, contracts)
            count = evidence(label, out / label / f"run-{i}.stderr.log", args.overflow_checks)
            if count is not None:
                counts.append(count)
            runs.append(dict(round=i, label=label, flags=flags, code_bytes=code, processes=data))
            for item in data:
                if item["phase"] == "execute" and item["engine"] in ("raw", "kagari_jit"):
                    key = label if suite == "raw" else "jit", item["workload"]
                    require(key not in row and item["median_ns"] > 0, f"invalid cost {key}")
                    row[key] = item["median_ns"]
        times.append(row)
    for label, info in workers.items():
        require(jit_pair.digest(Path(info["worker"])) == info["binary_sha256"], f"worker changed: {label}")
    micro = workers["micro"]
    require(kbc_hashes(out / "micro/kbc", micro["micro_cases"]) == micro["kbc_sha256"], "micro bytes changed")
    comparisons = compare(times, contracts)
    # Entry counts exclude eliminated sites but cannot distinguish a direct call from a Runtime bridge.
    n = MICRO_CASES["switch_call"]
    survives = all(c in (n + 1, n + 2) for c in counts)
    mean = geometric_mean(r["ratio"] for r in comparisons if r["limit"]) if survives else None
    result = dict(runs=runs, comparison=comparisons, switch_call_entries=counts, diagnostic_geomean=mean)
    (out / "results.json").write_text(json.dumps(result, indent=2), encoding="utf-8")
    print("workload,reference,jit_ns,raw_ns,ratio,min_ratio,max_ratio,limit")
    for r in comparisons:
        print(r["workload"], r["reference"], median(r["jit_ns"]), r["raw_ns"], r["ratio"],
              r["min_ratio"], r["max_ratio"], r["limit"], sep=",")
    print("Diagnostic only. Confirm the direct edge and cost boundaries separately.", mean)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("jit", type=Path)
    parser.add_argument("raw", type=Path)
    parser.add_argument("--rounds", type=int, default=6)
    parser.add_argument("--overflow-checks", choices=("on", "off"), default="on")
    args = parser.parse_args()
    if args.rounds < 1:
        parser.error("use positive --rounds")
    run(args)
