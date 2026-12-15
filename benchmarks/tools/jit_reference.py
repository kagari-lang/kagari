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
SWITCH = ("switch_dispatch", "switch_dispatch_table", "switch_dispatch_bounded")
RAMP_CALLS = ("delta_pair", "delta_window")
CALLS = (*RAMP_CALLS, "palette_call")
# A /suffix compares the same JIT samples with a different raw boundary.
# Only one row for each workload gets a vote in the diagnostic mean.
CASES = {
    "arithmetic": (1.10, ("arithmetic", "arithmetic_unsigned", "arithmetic_unsigned_bounded")),
    "float_f64_loop": (1.10, ("float_f64_loop",)),
    "branches": (1.10, ("branches", "branches_specialized", "branches_specialized_bounded",
                        "branches_divisible", "branches_divisible_bounded")),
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
    "switch_call": (1.10, ("switch_call", "switch_call_table", "switch_call_bounded", *SWITCH)),
    "switch_dispatch": (None, SWITCH),
    "delta_call": (1.10, ("delta_call", "delta_call_bounded", "delta_flat", "delta_flat_bounded",
                          "delta_scalarized", "delta_scalarized_bounded")),
    **{name: (1.30, (name, f"{name}_bounded")) for name in RAMP_CALLS},
    **{f"{name}/inline": (None, (f"{name}_flat", f"{name}_flat_bounded",
                                f"{name}_scalarized", f"{name}_scalarized_bounded")) for name in RAMP_CALLS},
    "palette_call": (1.30, ("palette_call", "palette_call_bounded",
                            "palette_call_switch", "palette_call_switch_bounded")),
    "palette_call/inline": (None, ("palette_flat", "palette_flat_bounded",
                                   "palette_flat_switch", "palette_flat_switch_bounded")),
    "forms_direct": (None, RECURRENCE),
    "forms_helper": (None, RECURRENCE),
    "forms_field": (None, RECURRENCE),
    "forms_capture_cell": (None, RECURRENCE),
    "array_ref_rw_host": (None, ("array_ref_rw",)),
    "interface_poly": (None, ("interface_poly", "interface_poly_scalarized")),
}


def call_screen(counts):
    # The entry count is a screen, never proof of a direct machine edge.
    require(counts, "missing call evidence")
    boundaries = {}
    for name in CALLS:
        n = MICRO_CASES[name]
        if all(c[name] in (n + 1, n + 2) for c in counts):
            boundaries[name] = "candidate"
        elif all(c[name] in (1, 2) for c in counts):
            boundaries[name] = "folded"
        else:
            boundaries[name] = "ambiguous"
    return boundaries


def compare(times, contracts, *, boundaries):
    comparisons = []
    for workload, (limit, variants) in CASES.items():
        name = workload.partition("/")[0]
        if workload in CALLS and boundaries[workload] != "candidate":
            # A folded or ambiguous edge loses the ordinary-call allowance.
            limit, variants = 1.10, (*variants, *CASES[f"{name}/inline"][1])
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
        comparisons.append(dict(workload=workload, limit=limit, size=inputs[0], checksum=inputs[1],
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


def counter_worker(path, micro):
    # Reuse the exact selection and KBC directory. Only the executable changes.
    worker = path.resolve(strict=True)
    digest = jit_pair.digest(worker)
    require(digest != micro["binary_sha256"], "timing and entry counts require distinct workers")
    return dict(worker=str(worker), binary_sha256=digest, argv=[str(worker), *micro["argv"][1:]],
                micro_cases=micro["micro_cases"], fixture_sha256=micro["fixture_sha256"],
                kbc_sha256=micro["kbc_sha256"], overflow_checks=micro["overflow_checks"])


def evidence(label, path, info):
    lines = path.read_text(encoding="utf-8").splitlines()
    policy = info["overflow_checks"]
    expected = (f"(overflow checks {str(policy == 'on').lower()})" if label in LEVELS
                else f"BENCH_OVERFLOW_CHECKS,{policy}")
    require(sum(expected in line for line in lines) == 1, f"missing overflow policy at {path}")
    if label in LEVELS:
        latch = str(label.endswith("-latch")).lower()
        require(lines.count(f"RAW_LOOP_LATCH,{latch}") == 1, f"missing loop layout at {path}")
    if label in ("micro", "entry_counts"):
        scope = "physical" if label == "entry_counts" else "runtime"
        counts = {}
        cancellation = set()
        for line in lines:
            if not line.startswith("UNOBSERVED_JIT_ENTRIES,"):
                continue
            fields = line.split(",")
            require(len(fields) == 8 and fields[2] == scope and fields[3] in ("true", "false")
                    and all(x.isdecimal() for x in fields[4:]), f"invalid {scope} entry evidence at {path}")
            name = fields[1]
            require(name not in counts, f"duplicate {name} route at {path}")
            cancellation.add(fields[3])
            warmups, cold, outer, entries = map(int, fields[4:])
            require(warmups == 3 and cold >= warmups, f"invalid {name} warmup count at {path}")
            require(outer == 11 and entries >= outer, f"invalid {name} count at {path}")
            if scope == "physical" and name in ("switch_dispatch", "switch_call"):
                require(entries % outer == 0, f"irregular {name} count at {path}")
            # Keep the post-warmup count exact. Do not round ambiguous cases.
            counts[name] = entries / outer
        require(counts.keys() == set(info["micro_cases"]), f"incomplete micro entry evidence at {path}")
        require(len(cancellation) == 1, f"inconsistent cancellation at {path}")
        return counts, cancellation.pop() == "true"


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
    micro = workers["micro"]
    workers["entry_counts"] = counter_worker(args.entry_counts, micro)
    counters = out / "entry_counts"
    counters.mkdir()
    (out / "metadata.json").write_text(json.dumps(dict(metadata, workers=workers), indent=2, default=str),
                                       encoding="utf-8")
    contracts, times, runs = {}, [], []
    runtime, physical, cancellation = [], [], set()
    orders = [["--reverse"] if i % 2 else [] for i in range(args.rounds)]
    for i, flags in enumerate(orders):
        offset = 4 * i % len(ORDER)
        row = {}
        for label in ORDER[offset:] + ORDER[:offset]:
            suite = "raw" if label in LEVELS else label
            data, code = jit_pair.process(suite, workers[label], out / label, f"run-{i}", flags, contracts)
            route = evidence(label, out / label / f"run-{i}.stderr.log", workers[label])
            if route is not None:
                counts, polled = route
                runtime.append(counts)
                cancellation.add(polled)
            runs.append(dict(round=i, label=label, flags=flags, code_bytes=code, processes=data))
            for item in data:
                if item["phase"] == "execute" and item["engine"] in ("raw", "kagari_jit"):
                    key = label if suite == "raw" else "jit", item["workload"]
                    require(key not in row and item["median_ns"] > 0, f"invalid cost {key}")
                    row[key] = item["median_ns"]
        times.append(row)
    # Finish all timed rounds before collecting matching unobserved machine counts.
    require(kbc_hashes(out / "micro/kbc", micro["micro_cases"]) == micro["kbc_sha256"], "micro bytes changed")
    for i, flags in enumerate(orders):
        jit_pair.process("micro", workers["entry_counts"], counters, f"run-{i}", flags, contracts,
                         entry_counts=True)
        counts, polled = evidence("entry_counts", counters / f"run-{i}.stderr.log", workers["entry_counts"])
        physical.append(counts)
        cancellation.add(polled)
    for label, info in workers.items():
        require(jit_pair.digest(Path(info["worker"])) == info["binary_sha256"], f"worker changed: {label}")
    require(kbc_hashes(out / "micro/kbc", micro["micro_cases"]) == micro["kbc_sha256"], "micro bytes changed")
    require(len(cancellation) == 1, "different cancellation policies")
    require(len(runtime) == len(physical) == args.rounds, "incomplete call evidence")
    boundaries = call_screen(physical)
    comparisons = compare(times, contracts, boundaries=boundaries)
    mean = None
    if "candidate" in boundaries.values() and "ambiguous" not in boundaries.values():
        mean = geometric_mean(r["ratio"] for r in comparisons if r["limit"])
    result = dict(runs=runs, comparison=comparisons, physical_entries_per_invocation=physical,
                  runtime_entries_per_invocation=runtime, cancellation=cancellation.pop(),
                  call_screen=boundaries, diagnostic_geomean=mean)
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
    parser.add_argument("--entry-counts", type=Path, required=True,
                        help="matching untimed kagari-bench built with --features kagari/jit-entry-counts")
    parser.add_argument("--rounds", type=int, default=6)
    parser.add_argument("--overflow-checks", choices=("on", "off"), default="on")
    args = parser.parse_args()
    if args.rounds < 1:
        parser.error("use positive --rounds")
    run(args)
