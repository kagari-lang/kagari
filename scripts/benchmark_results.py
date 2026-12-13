"""Validate frozen benchmark evidence and aggregate at the process/pair boundary."""
from __future__ import annotations

from collections import defaultdict
import math
from pathlib import PurePosixPath, PureWindowsPath
import re
from statistics import median

ORIGINAL = ("entry", "arithmetic", "branches", "calls", "fibonacci", "arrays", "maps")

FORMS = ("direct", "helper", "concrete_generic", "interface", "capture_cell", "field",
         "native", "byte_state", "host_callback", "string_constants", "string_calls")
COST_CASES = ("numeric_control", "numeric_casts", "numeric_bits", "array_control",
              "array_read", "array_write_read", "call_inline", "call_script", "call_closure",
              "call_host", "ref_inline", "ref_script")
COST_ITERATIONS = 5_000
COST_CONTRASTS = (
    ("numeric_casts", "numeric_control", "cast round trip"),
    ("numeric_bits", "numeric_control", "shift/XOR pair"),
    ("array_read", "array_control", "indexed read"),
    ("array_write_read", "array_control", "write/read pair"),
    ("array_write_read", "array_read", "added write (different read values)"),
    ("call_script", "call_inline", "script call"),
    ("call_closure", "call_inline", "closure call"),
    ("call_closure", "call_script", "closure vs. named call"),
    ("call_host", "call_inline", "host call plus moved computation"),
    ("ref_script", "ref_inline", "reference identity call"),
)
MICRO_GROUPS = {
    "dispatch": ("switch_dispatch", "nested_loop"),
    "calls": ("tail_recursion", "call_one_arg_scalar", "call_multi_arg_scalar",
              "call_one_arg_ref", "call_multi_arg_ref"),
    "aggregate": ("array_i32_rw", "array_ref_rw", "array_ref_rw_host", "struct_field_flat_rw",
                  "struct_field_rw"),
    "enum": ("enum_match", "enum_construct_match", "option_chain", "result_chain"),
    "dynamic": ("interface_poly", "closure_stateless", "closure_captured_read", "closure_captured_cell"),
    "string": ("string_eq_equal_length", "string_eq_different_length", "string_eq_same_ref",
               "string_eq_equal_distinct", "string_concat"),
    "allocation": ("alloc_short_lived_struct", "alloc_struct_reuse_control", "alloc_short_lived_enum"),
    "numeric": ("float_f64_loop",),
}
MICRO_CASES = {name: 50_003 for group in MICRO_GROUPS.values() for name in group}
MICRO_CASES.update(tail_recursion=1_000, nested_loop=3_127)
MIGRATIONS = ("legacy", "fixed")
NATIVE_SUITES = ("original", "forms", "micro")
SCRIPT_ENGINES = ("kagari_vm", "kagari_jit", "kagari_aot")
FRAME_PHASES = {name: f"execution_frames_{name}" for name in ("interpreted", "jit", "aot")}

JIT_SETUP = ("native_backend_init", "native_prepare")
AOT_SETUP = ("aot_emit", "aot_link", "aot_load", "program_link")
CONTROLS = tuple(f"roots_{population}_{order}_{mode}"
                 for population, order in ((1, "tail"), (32, "tail"), (256, "forward"), (256, "random"))
                 for mode in ("complete", "cancel"))
MATCHED_CONFIG = ("rustc", "cargo", "machine", "profile", "features", "parallelism",
                  "environment", "workload_sha256", "lock_sha256", "suite", "workload",
                  "samples_per_process", "warmups_per_route", "setup_samples_per_workload",
                  "setup_scope", "interpreter_only", "check")
IMAGE_PATHS = ("candidate_executable", "baseline_executable")


class EvidenceError(ValueError):
    """Missing or inconsistent evidence must not produce a passing comparison."""


def require(condition: bool, message: str) -> None:
    if not condition:
        raise EvidenceError(message)


def row_key(row: dict) -> tuple[str, str, str]:
    return row["phase"], row["workload"], row["engine"]


def fixture_names(suite: str, migration: str | None = None) -> tuple[str, ...]:
    if suite == "forms":
        require(migration is None, "strict forms cannot select a migration fixture")
        return "source_forms.kgr", "source_forms_numeric.kgr"
    if suite == "forms-migration":
        require(migration in MIGRATIONS, "missing or unknown migration variant")
        return (f"source_forms_shared_generic_{migration}.kgr",)
    if suite == "cost":
        return "cost_breakdown.kgr", "cost_breakdown.lua", "source_forms_numeric.kgr"
    if suite == "micro":
        return tuple(f"micro_ops/{family}.{ext}" for family in ("control", "data", "dynamic", "values")
                     for ext in ("kgr", "lua"))
    return ()


def micro_cases(metadata: dict) -> list[str]:
    names = metadata.get("micro_cases", list(MICRO_CASES))
    require(isinstance(names, list) and names and all(isinstance(n, str) and n in MICRO_CASES for n in names)
            and len(set(names)) == len(names), "unknown, empty or duplicate micro selection")
    return names


def expected_rows(metadata: dict) -> dict[tuple[str, str, str], int]:
    """Keep the finite timing schema explicit so an entirely absent row is detected."""
    require(metadata["interpreter_only"], "acceptance requires interpreter-only evidence")
    return _timing_rows(metadata)


def _timing_rows(metadata: dict, *, native: bool = False) -> dict[tuple[str, str, str], int]:
    samples = metadata["samples_per_process"]
    setup = metadata["setup_samples_per_workload"]
    require(type(samples) is int and samples > 0, "invalid execution sample count")
    require(type(setup) is int and setup == 1, "one preparation per workload is required")
    if any(k in metadata for k in ("micro_cases", "kagari_only", "precompiled")):
        require(metadata["suite"] == "micro" and not native, "micro options require interpreter-only micro runs")
        require(all(type(metadata.get(k, False)) is bool for k in ("kagari_only", "precompiled")),
                "invalid micro mode")
    result = {}
    if metadata["suite"] == "original":
        inventory = tuple(metadata.get("original_inventory", ORIGINAL))
        # That subset identifies existing reports recorded while collections were withdrawn.
        require(inventory in (ORIGINAL, ORIGINAL[:5]), "unknown original inventory")
        names = (metadata["workload"],) if metadata["workload"] else inventory
        require(all(name in inventory for name in names), "unknown original workload")
        for name in names:
            for engine, phases in (
                ("kagari_vm", ("engine_init", "source_to_artifact", "artifact_prepare",
                               "runtime_init", "program_link")),
                ("lua54", ("engine_init", "source_to_chunk", "module_init")),
            ):
                result["execute", name, engine] = samples
                for phase in phases:
                    result[phase, name, engine] = setup
    elif metadata["suite"] in ("forms", "forms-migration", "cost"):
        require(not metadata["workload"], "a matrix cannot select an original workload")
        migration = metadata["suite"] == "forms-migration"
        require(not migration or not metadata["paired"], "migration is not a strict pair")
        prefix, names, module = {
            "forms": ("forms", FORMS, "forms_module"),
            "forms-migration": ("forms", ("shared_generic",), "forms_migration_module"),
            "cost": ("cost", COST_CASES, "cost_module"),
        }[metadata["suite"]]
        for name in names:
            for engine in ("kagari_vm", "lua54"):
                result["execute", f"{prefix}_{name}", engine] = samples
        for phase in ("source_to_artifact", "artifact_prepare", "program_link"):
            result[phase, module, "kagari_vm"] = setup
        if native:
            for name in names:
                result["runtime_init", f"{prefix}_{name}", "kagari_vm"] = setup
        else:
            result["runtime_init", module, "kagari_vm"] = setup
    elif metadata["suite"] == "micro":
        require(not metadata["workload"], "micro cannot select an original workload")
        source = "artifact_read" if metadata.get("precompiled") else "source_to_artifact"
        for name in micro_cases(metadata):
            result["execute", name, "kagari_vm"] = samples
            if not metadata.get("kagari_only"):
                result["execute", name, "lua54"] = samples
            for phase in (source, "artifact_prepare", "runtime_init", "program_link"):
                result[phase, name, "kagari_vm"] = setup
    elif metadata["suite"] == "controls":
        require(not metadata["workload"], "controls cannot select an original workload")
        model = metadata.get("controls_model")
        require(model in (None, "compact-async"), "unknown execution controls model")
        phases = ("admit", "retire") if model else ("admit", "retire", "collect")
        for name in CONTROLS:
            for phase in phases:
                result[phase, name, "kagari_vm"] = samples
    else:
        raise EvidenceError("numeric diagnostics cannot establish interpreter acceptance")
    return result


def validate_report(report: dict) -> dict[tuple[int, str, str, str], list[dict]]:
    """Validate every process before comparing times, including setup and controls."""
    metadata = report["metadata"]
    for key in (*MATCHED_CONFIG, "binary_sha256", "revision", "runs", "paired"):
        require(key in metadata, f"missing metadata: {key}")
    require(isinstance(metadata["machine"], dict) and metadata["machine"], "missing machine evidence")
    for value in (metadata["binary_sha256"], metadata["lock_sha256"], metadata["workload_sha256"]):
        require(isinstance(value, str) and re.fullmatch("[0-9a-f]{64}", value), "invalid SHA-256 evidence")
    require(type(metadata["runs"]) is int and metadata["runs"] > 0, "invalid process count")
    require(type(metadata["paired"]) is bool, "invalid paired mode")
    if metadata["paired"]:
        for key in IMAGE_PATHS:
            path = metadata.get(key)
            require(isinstance(path, str) and bool(path)
                    and (PurePosixPath(path).is_absolute() or PureWindowsPath(path).is_absolute()),
                    f"missing absolute image path: {key}")
    schema = expected_rows(metadata)
    variants = 2 if metadata["paired"] else 1
    validate_fixture_evidence(report, metadata["runs"] * variants)
    if metadata.get("precompiled"):
        names = set(micro_cases(metadata))
        for key in ("kbc_sha256", "baseline_kbc_sha256")[:variants]:
            digests = metadata.get(key)
            require(isinstance(digests, dict) and digests.keys() == names and all(
                isinstance(v, str) and re.fullmatch("[0-9a-f]{64}", v) for v in digests.values()),
                f"invalid micro artifact manifest: {key}")
    grouped = defaultdict(list)
    contracts = {}
    process_ids = set()
    for row in report["raw"]:
        for field in ("size", "batch", "sample", "ns", "checksum", "run", "pair"):
            require(type(row[field]) is int, f"non-integer {field}")
        run = row["run"]
        require(0 <= run < metadata["runs"] * variants, "unexpected process identity")
        pair = run // variants
        order = ("baseline", "candidate") if pair % 2 == 0 else ("candidate", "baseline")
        expected_variant = order[run % 2] if metadata["paired"] else "candidate"
        require(row["pair"] == pair and row["variant"] == expected_variant,
                "process pair/order mismatch")
        key = row_key(row)
        require(key in schema, f"unexpected row {key}")
        require(row["batch"] > 0 and row["ns"] >= 0 and row["size"] >= 0,
                "invalid timing/batch/size")
        if metadata["suite"] == "cost":
            require(row["size"] == COST_ITERATIONS and row["batch"] == 1,
                    "cost workload must cover one complete fixed-size loop")
        if metadata["suite"] == "micro":
            require(row["size"] == MICRO_CASES[row["workload"]] and row["batch"] == 1,
                    "micro workload must cover one complete fixed-size entry")
        contract = row["size"], row["batch"], row["checksum"]
        require(contracts.setdefault(key, contract) == contract,
                f"changed size/batch/checksum for {key}")
        if row["phase"] not in ("execute", "retire"):
            require(row["batch"] == 1 and row["checksum"] == 0, "invalid setup contract")
        grouped[run, *key].append(row)
        process_ids.add(run)
    require(process_ids == set(range(metadata["runs"] * variants)), "missing process")
    for run in sorted(process_ids):
        for key, count in schema.items():
            rows = grouped.get((run, *key), [])
            require(len(rows) == count, f"missing/duplicate samples: process {run} {key}")
            require(sorted(row["sample"] for row in rows) == list(range(count)),
                    f"invalid sample identities: process {run} {key}")
    for key, contract in contracts.items():
        if key[0] == "execute" and not metadata.get("kagari_only"):
            peer = key[0], key[1], "lua54" if key[2] == "kagari_vm" else "kagari_vm"
            require(contracts.get(peer) == contract, f"engine checksum mismatch: {key}")
    return dict(grouped)


def validate_fixture_evidence(report: dict, runs: int) -> None:
    metadata = report["metadata"]
    names = fixture_names(metadata["suite"], metadata.get("migration"))
    if not names:
        return
    expected = metadata.get("fixture_sha256")
    require(isinstance(expected, dict) and expected.keys() == set(names), "wrong fixture manifest")
    for digest in expected.values():
        require(isinstance(digest, str) and re.fullmatch("[0-9a-f]{64}", digest),
                "invalid fixture SHA-256 evidence")
    observed = report.get("process_fixtures")
    require(isinstance(observed, list) and len(observed) == runs, "missing process fixture evidence")
    for run, fixtures in enumerate(observed):
        require(fixtures == expected, f"fixture bytes differ in process {run}")


def process_summary(report: dict) -> list[dict]:
    return _summarize_processes(validate_report(report))


def diagnostic_process_summary(rows: list[dict]) -> list[dict]:
    """Summarize diagnostics without admitting them as timing gates."""
    grouped = defaultdict(list)
    for row in rows:
        grouped[row["run"], *row_key(row)].append(row)
    return _summarize_processes(grouped)


def _summarize_processes(grouped: dict) -> list[dict]:
    result = []
    for (run, phase, workload, engine), rows in sorted(grouped.items()):
        values = [row["ns"] / row["batch"] for row in rows]
        result.append(dict(run=run, pair=rows[0]["pair"], variant=rows[0]["variant"],
                           phase=phase, workload=workload, engine=engine, samples=len(rows),
                           median_ns=median(values), min_ns=min(values), max_ns=max(values)))
    return result


def summarize(processes: list[dict]) -> list[dict]:
    grouped = defaultdict(list)
    for row in processes:
        grouped[row["variant"], *row_key(row)].append(row["median_ns"])
    return [
        dict(variant=variant, phase=phase, workload=workload, engine=engine, processes=len(values),
             median_ns=median(values), min_ns=min(values), max_ns=max(values))
        for (variant, phase, workload, engine), values in sorted(grouped.items())
    ]


def native_status(engine: str, counts: dict, deployed: bool, context: str) -> str:
    if engine == "kagari_vm":
        require(counts["interpreted"] > 0 and counts["jit"] == counts["aot"] == 0,
                f"invalid interpreter frame evidence: {context}")
        return "interpreted"
    native, other = ("jit", "aot") if engine == "kagari_jit" else ("aot", "jit")
    require(counts[other] == 0, f"unexpected backend observed: {context}")
    if not deployed:
        require(not any(counts.values()), f"frames without a deployed image: {context}")
    else:
        require(any(counts.values()), f"no script frames observed: {context}")
    if not counts[native]:
        return "unsupported"
    return "mixed" if counts["interpreted"] else "full-native"


def validate_native_process(grouped: dict, schema: dict, images: dict, engines: tuple[str, ...],
                            contracts: dict, run: int) -> tuple[dict, dict, dict]:
    """Consume a process's timing and metric rows separately; metrics never become samples."""
    timings, probes, code_bytes = {}, {}, {}

    def take(key, count):
        rows = grouped.pop(key, [])
        require(sorted(row["sample"] for row in rows) == list(range(count)),
                f"missing/duplicate samples: process {run} {key}")
        return rows

    def metric(phase, name, engine):
        key = phase, name, engine
        row, = take(key, 1)
        require(row["batch"] == 1 and row["ns"] == 0 and row["checksum"] >= 0,
                f"invalid observation: process {run} {key}")
        return row["checksum"]

    def timing(key, count):
        phase, name, _ = key
        rows = take(key, count)
        for row in rows:
            contract = row["size"], row["batch"], row["checksum"]
            if phase == "execute":
                require(contracts.setdefault(name, contract) == contract,
                        f"changed execution size/batch/checksum: process {run} {key}")
            else:
                require(row["batch"] == 1 and row["checksum"] == 0, f"invalid setup contract: {key}")
        timings[run, *key] = rows

    for key, count in schema.items():
        timing(key, count)

    deployed_aot = {}
    for image in dict.fromkeys(images.values()):
        values = code_bytes[image] = {engine: metric("code_bytes", image, engine) for engine in engines}
        require(values["kagari_vm"] == 0, f"interpreter image has native text: {image}")
        for phase in JIT_SETUP:
            timing((phase, image, "kagari_jit"), 1)
        if "kagari_aot" in engines:
            stages = tuple(phase for phase in AOT_SETUP if (phase, image, "kagari_aot") in grouped)
            require(stages in ((), AOT_SETUP[:1], AOT_SETUP), f"incomplete AOT preparation: {image}")
            deployed_aot[image] = stages == AOT_SETUP
            require(deployed_aot[image] or values["kagari_aot"] == 0,
                    f"AOT text without a deployed image: {image}")
            for phase in stages:
                timing((phase, image, "kagari_aot"), 1)

    for name, image in images.items():
        for engine in engines:
            context = f"process {run} {name}/{engine}"
            frames = {backend: metric(phase, name, engine) for backend, phase in FRAME_PHASES.items()}
            deployed = engine != "kagari_aot" or deployed_aot[image]
            status = native_status(engine, frames, deployed, context)
            probes[name, engine] = dict(run=run, status=status, frames=frames, deployed=deployed)
            if status == "unsupported":
                require(metric("native_unsupported_probe", name, engine) == 0,
                        f"invalid unsupported marker: {context}")
            elif engine != "kagari_vm":
                require(code_bytes[image][engine] > 0, f"native frames without compiled text: {context}")
                timing(("execute", name, engine), schema["execute", name, "kagari_vm"])
    require(not grouped, f"unexpected rows: process {run} {list(grouped)}")
    return timings, probes, code_bytes


def native_report(report: dict) -> dict:
    """Validate and report native comparisons without admitting them as interpreter timing gates."""
    metadata = report["metadata"]
    require(metadata["suite"] in NATIVE_SUITES and not metadata["interpreter_only"]
            and not metadata["paired"], "native evidence requires an ordinary matched suite")
    runs = metadata["runs"]
    require(type(runs) is int and runs > 0, "invalid process count")
    validate_fixture_evidence(report, runs)
    schema = _timing_rows(metadata, native=True)
    workloads = [name for phase, name, engine in schema if (phase, engine) == ("execute", "kagari_vm")]
    images = {name: "forms_module" if metadata["suite"] == "forms" else name for name in workloads}
    engines = SCRIPT_ENGINES if metadata["aot"] else SCRIPT_ENGINES[:2]
    grouped = [defaultdict(list) for _ in range(runs)]
    sizes = {}
    for row in report["raw"]:
        for field in ("size", "batch", "sample", "ns", "checksum", "run", "pair"):
            require(type(row[field]) is int, f"non-integer {field}")
        run, name = row["run"], row["workload"]
        require(0 <= run < runs and row["pair"] == run and row["variant"] == "candidate",
                "native evidence has invalid process identity")
        require(row["batch"] > 0 and row["ns"] >= 0 and row["size"] >= 0, "invalid timing/batch/size")
        require(sizes.setdefault(name, row["size"]) == row["size"], f"changed workload size: {name}")
        if metadata["suite"] == "micro":
            require(row["size"] == MICRO_CASES.get(name) and row["batch"] == 1,
                    "micro workload must cover one complete fixed-size entry")
        grouped[run][row_key(row)].append(row)

    timings, contracts = {}, {}
    probes, image_bytes = defaultdict(list), defaultdict(lambda: defaultdict(list))
    for run, group in enumerate(grouped):
        measured, observed, compiled = validate_native_process(group, schema, images, engines, contracts, run)
        timings.update(measured)
        for key, probe in observed.items():
            probes[key].append(probe)
        for image, values in compiled.items():
            for engine, value in values.items():
                image_bytes[image][engine].append(value)

    processes = _summarize_processes(timings)
    summary = summarize(processes)
    hot = {(row["workload"], row["engine"]): row["median_ns"]
           for row in summary if row["phase"] == "execute"}
    preparation = defaultdict(list)
    for row in summary:
        if row["phase"] != "execute" and row["engine"] in engines[1:]:
            preparation[row["workload"]].append(row)
    comparison = []
    for name, image in images.items():
        routes = {"lua54": {"hot_median_ns": hot[name, "lua54"]}}
        for engine in engines:
            evidence = probes[name, engine]
            statuses = {probe["status"] for probe in evidence}
            require(len(statuses) == 1, f"inconsistent backend status across processes: {name}/{engine}")
            routes[engine] = dict(status=evidence[0]["status"], probes=evidence,
                                  hot_median_ns=hot.get((name, engine)))
        comparison.append(dict(workload=name, routes=routes, image=image))
    return dict(processes=processes, summary=summary, native_comparison=comparison,
                native_images=[dict(image=name, code_bytes=dict(image_bytes[name]), preparation=preparation[name])
                               for name in image_bytes])


def compare_lua_routes(processes: list[dict], counts: dict | None = None) -> list[dict]:
    """Compare interpreters within each candidate process, never across revisions."""
    engines = ("kagari_vm", "lua54")
    groups = defaultdict(lambda: defaultdict(dict))
    for row in processes:
        engine = row["engine"]
        if row["phase"] != "execute" or row["variant"] != "candidate" or engine not in engines:
            continue
        routes = groups[row["workload"]][row["run"]]
        require(engine not in routes, f"duplicate Lua comparison route: {row['workload']}")
        routes[engine] = row["median_ns"]

    result = []
    for workload, runs in groups.items():
        require(all(len(routes) == len(engines) for routes in runs.values()),
                f"missing same-process interpreter timing: {workload}")
        vm, lua = ([routes[engine] for routes in runs.values()] for engine in engines)
        require(all(0 < time < math.inf for time in vm + lua), f"invalid interpreter time: {workload}")
        ratios = [a / b for a, b in zip(vm, lua, strict=True)]
        row = dict(workload=workload, kagari_ns=median(vm), lua_ns=median(lua), processes=len(ratios),
                   ratio=median(ratios), ratio_min=min(ratios), ratio_max=max(ratios),
                   processes_over_1_3=sum(ratio > 1.3 for ratio in ratios))
        if counts is not None and workload in counts:
            count = counts[workload]
            row["compact_per_unit"] = count["kagari_total"] / count["units"]
        result.append(row)
    return sorted(result, key=lambda row: (-row["ratio"], row["workload"]))


def cost_deltas(processes: list[dict]) -> list[dict]:
    """Subtract controls inside each process before taking suite medians."""
    engines = ("kagari_vm", "lua54")
    groups = defaultdict(dict)
    for row in processes:
        if row["phase"] == "execute":
            groups[row["variant"]][row["run"], row["workload"], row["engine"]] = row["median_ns"]

    def distribution(values):
        return {"median_ns": median(values), "min_ns": min(values), "max_ns": max(values)}

    result = []
    for variant, values in sorted(groups.items()):
        runs = sorted({run for run, _, _ in values})
        for case, control, unit in COST_CONTRASTS:
            def increments(engine):
                return [(values[run, f"cost_{case}", engine] - values[run, f"cost_{control}", engine])
                        / COST_ITERATIONS for run in runs]

            vm, lua = (increments(engine) for engine in engines)
            result.append(dict(variant=variant, case=case, control=control, unit=unit,
                               count=COST_ITERATIONS, processes=len(runs),
                               kagari_vm=distribution(vm), lua54=distribution(lua),
                               gap=distribution([a - b for a, b in zip(vm, lua)])))
    return result


def validate_baseline(current: dict, baseline: dict) -> None:
    require(current["suite"] != "forms-migration", "migration is not a strict pair")
    validate_report(baseline)
    require(not baseline["metadata"]["paired"], "baseline report must be a frozen single variant")
    frozen = baseline["metadata"]
    cutover = current.get("runtime_cutover")
    if cutover is not None:
        require(current["suite"] in ("original", "forms"), "invalid runtime cutover suite")
        require(cutover["baseline_revision"] == frozen["revision"], "cutover revision mismatch")
        for key in ("workload_sha256", "lock_sha256"):
            require(cutover[f"baseline_{key}"] == frozen[key], f"cutover baseline {key} mismatch")
            require(cutover[f"candidate_{key}"] == current[key], f"cutover candidate {key} mismatch")
        for key in ("input_sha256", "registry_sha256"):
            require(re.fullmatch("[0-9a-f]{64}", cutover[key]) is not None, f"invalid cutover {key}")
    require(current.get("controls_model") == frozen.get("controls_model"),
            "execution controls model mismatch")
    for key in MATCHED_CONFIG:
        if (key == "workload" and current["suite"] == "original"
                and current["workload"] in ORIGINAL and baseline["metadata"]["workload"] is None):
            continue  # A focused run can select a row from the validated full frozen matrix.
        if cutover is not None and key in ("workload_sha256", "lock_sha256"):
            continue  # The runner checked exact workload inputs and external package identities.
        require(current[key] == baseline["metadata"][key], f"baseline configuration mismatch: {key}")
    if current["suite"] == "micro":
        for key in ("precompiled", "kagari_only"):
            require(current.get(key, False) == frozen.get(key, False), f"baseline configuration mismatch: {key}")
        names = micro_cases(current)
        require(set(names) <= set(micro_cases(frozen)), "micro selection absent from frozen baseline")
        if current.get("precompiled"):
            require(current.get("baseline_kbc_sha256") == {n: frozen["kbc_sha256"][n] for n in names},
                    "baseline KBC does not match frozen report")
    if current["suite"] in ("forms", "cost", "micro"):
        require(current.get("fixture_sha256") == baseline["metadata"]["fixture_sha256"],
                "baseline fixture manifest differs")
    require(current["baseline_binary_sha256"] == baseline["metadata"]["binary_sha256"],
            "baseline binary does not match its frozen report")


def compare(report: dict, targets: dict[str, float] | None = None,
            minimum_pairs: int = 7) -> dict:
    """Check timing gates only; correctness and allocation acceptance remain separate."""
    targets = targets or {}
    for limit in targets.values():
        require(math.isfinite(limit) and 0 < limit <= 1.05, "invalid target ratio")
    metadata = report["metadata"]
    require(metadata["paired"], "comparison requires paired evidence")
    require(not metadata["check"] and metadata["runs"] >= minimum_pairs,
            "insufficient ordinary process pairs")
    require(metadata["samples_per_process"] == 11 and metadata["warmups_per_route"] == 3,
            "acceptance requires three warmups and eleven execution samples")
    baseline = report["baseline"]
    validate_baseline(metadata, baseline)
    summaries = process_summary(report)
    frozen = {row_key(row): (row["size"], row["batch"], row["checksum"]) for row in baseline["raw"]}
    for row in report["raw"]:
        require(frozen[row_key(row)] == (row["size"], row["batch"], row["checksum"]),
                "measurement differs from frozen workload contract")
    measured, diagnostics = [], []
    for row in summaries:
        selected = (row["engine"] == "kagari_vm"
                    and row["phase"] in ("execute", "admit", "retire", "collect"))
        (measured if selected else diagnostics).append(row)
    target_names = {row["workload"] for row in measured
                    if row["phase"] in ("execute", "retire") and row["engine"] == "kagari_vm"}
    require(targets.keys() <= target_names, "target absent from selected matrix")
    gates = timing_comparisons(measured, metadata["runs"], targets)
    scope = "Kagari execution/lifecycle timing only"
    if metadata["suite"] == "micro":
        scope = f"Micro interpreter: {len(micro_cases(metadata))}/{len(MICRO_CASES)} workloads"
        if metadata.get("kagari_only"):
            scope += ", Kagari only"
    return dict(scope=scope,
                passed=all(row["status"] == "pass" for row in gates), gates=gates,
                diagnostics=timing_comparisons(diagnostics, metadata["runs"]), processes=summaries)


def timing_comparisons(summaries: list[dict], pairs: int, targets: dict[str, float] | None = None) -> list[dict]:
    groups = defaultdict(dict)
    for row in summaries:
        key = row_key(row)
        groups[key][row["pair"], row["variant"]] = row["median_ns"]
    gates = []
    for (phase, workload, engine), values in sorted(groups.items()):
        before = [values[i, "baseline"] for i in range(pairs)]
        after = [values[i, "candidate"] for i in range(pairs)]
        comparison = dict(phase=phase, workload=workload, engine=engine,
                          baseline_ns=median(before), candidate_ns=median(after),
                          baseline_process_medians_ns=before, candidate_process_medians_ns=after)
        ratios = [c / b for b, c in zip(before, after)] if min(before + after) > 0 else []
        ratio = median(ratios) if ratios else None
        comparison.update(ratio=ratio, pair_ratios=ratios,
                          min_ratio=min(ratios) if ratios else None,
                          max_ratio=max(ratios) if ratios else None)
        if targets is not None:
            limit = targets.get(workload, 1.05) if phase in ("execute", "retire") else 1.05
            comparison.update(limit=limit, status="inconclusive" if ratio is None else
                              "pass" if ratio <= limit else "fail")
        gates.append(comparison)
    return gates
