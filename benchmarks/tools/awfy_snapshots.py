"""Historical AWFY process results, never paired measurements or executable freezes."""
from functools import cache
import hashlib
import json
import math
import os
from pathlib import Path
import subprocess
import sys
from tempfile import NamedTemporaryFile

from awfy_results import summarize
import baseline as baselines
from environment import ROOT
import java_awfy
from results import EvidenceError, require

EXTERNAL = ("lua", "java-int", "java-jit")
CONFIG = ("scale", "workload_sha256", "upstream_sha256", "machine", "profile", "environment",
          "parallelism", "runs", "warmups", "samples", "batch_ms")
BUILD = ("rustc", "cargo", "features", "lock_sha256")
JVM_ENV = ("JAVA_TOOL_OPTIONS", "JDK_JAVA_OPTIONS", "_JAVA_OPTIONS", "JDK_JAVAC_OPTIONS")


def _reference(scale: str, engine: str) -> Path:
    return ROOT / "target/bench/references/awfy" / scale / f"{engine}.json"


def _frozen(name: str) -> Path:
    return baselines.named_executable(name).parent / "awfy.json"


def _jvm_environment() -> dict:
    return {key: os.environ[key] for key in JVM_ENV if key in os.environ}


def _positive(value) -> bool:
    return type(value) in (int, float) and value > 0 and math.isfinite(value)


def _cases(meta: dict) -> dict:
    require(meta["suite"] == "awfy" and meta["scale"] in ("dev", "bench", "full"), "invalid AWFY suite or scale")
    require(not meta.get("checkpoint") and meta.get("requested_runs", meta["runs"]) == meta["runs"],
            "cannot use an interim AWFY checkpoint")
    require(all(type(meta[k]) is int and meta[k] > 0 for k in ("runs", "samples"))
            and all(type(meta[k]) is int and meta[k] >= 0 for k in ("warmups", "batch_ms")),
            "invalid AWFY sampling configuration")
    engines = meta["engines"]
    require(isinstance(engines, list) and len(set(engines)) == len(engines), "invalid or duplicate AWFY engines")
    if "vm" in engines:
        require(meta.get("overflow_checks") in ("on", "off"), "missing AWFY overflow policy")
    require(isinstance(meta.get("machine"), dict) and isinstance(meta.get("environment"), dict),
            "missing AWFY machine or environment")
    identity = ["workload_sha256", "upstream_sha256", "profile"]
    if "vm" in engines or "lua" in engines:
        identity.extend(("rustc", "cargo", "features"))
    if "lua" in engines:
        identity.append("lua_version")
    for key in identity:
        require(meta.get(key), f"missing AWFY {key}")
    cases = {}
    for case in meta["cases"]:
        name = case["name"]
        require(isinstance(name, str) and name and name not in cases
                and type(case["input"]) is int and case["input"] > 0
                and type(case["passes"]) is int and case["passes"] >= 0,
                f"invalid or duplicate AWFY case: {name}")
        cases[name] = (case["input"], case["passes"])
    require(0 < len(cases) <= 14, "invalid AWFY case count")
    if meta["action"] == "reference":
        require(len(cases) == 14, "AWFY references require all 14 cases")
        require(engines and set(engines) <= set(EXTERNAL), "select only external AWFY engines")
    else:
        require(meta["action"] in ("run", "freeze") and "vm" in engines, "AWFY baseline requires a VM run")
    return cases


def _records_digest(records: list) -> str:
    # A changed batch or non-median sample can leave every summary value intact.
    return hashlib.sha256(json.dumps(records, sort_keys=True, allow_nan=False).encode()).hexdigest()


def _times(snapshot: dict, engine: str, cases: dict) -> dict:
    """Reject incomplete workers and summaries not supported by their raw observations."""
    meta, records, rows = snapshot["metadata"], snapshot["records"], snapshot["summary"]
    require(meta["engines"] == [engine] and (meta["action"] == "reference") == (engine != "vm"),
            f"wrong snapshot for {engine}")
    require(isinstance(meta.get("timestamp_utc"), str) and meta["timestamp_utc"], "missing original timestamp")
    if engine in java_awfy.FLAGS:
        java = meta["java"]
        require(isinstance(java["java_version"], str) and java["java_version"] and isinstance(java["environment"], dict)
                and isinstance(java["flags"][engine], list), "missing Java runtime metadata")
    require(isinstance(records, list) and len(records) == len(cases) * meta["runs"], "wrong AWFY process count")
    for record in records:
        name, ns = record["name"], record["ns"]
        require(name in cases and record["engine"] == record["route"] == engine
                and type(record["size"]) is int and record["size"] == cases[name][0]
                and type(record["process"]) is int, f"invalid {name}/{engine} worker")
        require(type(record["batch"]) is int and 0 < record["batch"] <= (1024 if meta["batch_ms"] else 1)
                and isinstance(ns, list) and len(ns) == meta["samples"] and all(map(_positive, ns)),
                f"invalid {name}/{engine} batch or samples")
        frames = record["frames"]
        if engine == "vm" and meta["scale"] == "full" and record["process"] == 0:
            require(isinstance(frames, dict) and frames.keys() == {"interpreted", "jit", "aot"}
                    and all(type(n) is int for n in frames.values())
                    and frames["interpreted"] > 0 and frames["jit"] == frames["aot"] == 0, f"invalid {name}/vm probe")
        else:
            require(frames == {}, f"unexpected {name}/{engine} probe")

    # summarize also verifies exactly one worker per process index, in every case.
    expected, _ = summarize(records, list(cases), [engine], meta["runs"])
    require(isinstance(rows, list) and len(rows) == len(cases), "wrong AWFY summary count")
    by_name = {row["name"]: row for row in rows}
    for result in expected:
        row = by_name[result["name"]]
        require(row["engine"] == row["route"] == engine and _positive(row["median_ns"])
                and all(map(_positive, row["process_ns"])) and row["process_ns"] == result["process_ns"]
                and row["median_ns"] == result["median_ns"], f"inconsistent {result['name']}/{engine} summary")
    return {row["name"]: row["median_ns"] for row in expected}


def _load(path: Path, engine: str, current: dict, selected: dict, java_version) -> dict:
    snapshot = json.loads(path.read_text(encoding="utf-8"))
    meta = snapshot["metadata"]
    cases = _cases(meta)
    keys = CONFIG if engine in java_awfy.FLAGS else CONFIG + BUILD
    if engine == "lua":
        keys += ("lua_version",)
    if engine == "vm":
        keys += ("overflow_checks",)
    for key in keys:
        require(meta.get(key) == current.get(key), f"{key} mismatch")
    for name, inputs in selected.items():
        require(cases.get(name) == inputs, f"missing case or different input/passes: {name}")
    times = _times(snapshot, engine, cases)
    require(snapshot["records_sha256"] == _records_digest(snapshot["records"]), "raw AWFY samples changed")
    if engine in java_awfy.FLAGS:
        java = meta["java"]
        require(java["flags"][engine] == java_awfy.FLAGS[engine], "Java flags mismatch")
        require(java["environment"] == _jvm_environment(), "JVM environment mismatch")
        version = java_version()
        require(version, "Java runtime unavailable")
        require(java["java_version"] == version, "Java runtime version mismatch")
        keys += ("java",)
    provenance = {key: meta[key] for key in ("timestamp_utc", "revision", "git_status", "binary_sha256", *keys)
                  if key in meta}
    provenance.update(path=str(path), engine=engine, records_sha256=snapshot["records_sha256"])
    return {"times": times, "source": provenance}


def validate(meta: dict, freeze: str | None, baseline: str | None) -> dict:
    """Resolve all comparisons before timing; never reread a moving reference afterwards."""
    if freeze is None and baseline is None and meta["action"] != "reference" and (
            meta["action"] != "run" or "vm" not in meta["engines"]):
        return {}
    selected = _cases(meta)
    if meta["action"] == "reference":
        require(freeze is None and baseline is None, "AWFY references cannot use a VM baseline or freeze")
        return {}
    if freeze is not None:
        require(not os.path.lexists(_frozen(freeze)), f"AWFY freeze {freeze!r} already exists")

    # Both Java modes share one runtime probe. Do not prepare classes or require javac.
    @cache
    def java_version():
        try:
            return java_awfy._version("java")
        except (OSError, subprocess.SubprocessError, UnicodeError):
            return None

    loaded = {}
    paths = {engine: _reference(meta["scale"], engine) for engine in EXTERNAL if engine not in meta["engines"]}
    if baseline is not None:
        paths = {"vm": _frozen(baseline), **paths}
    for engine, path in paths.items():
        try:
            loaded[engine] = _load(path, engine, meta, selected, java_version)
            if engine == "vm":
                loaded[engine]["source"]["name"] = baseline
        except (OSError, ValueError, KeyError, TypeError, OverflowError, RecursionError) as error:
            if engine == "vm":
                raise EvidenceError(f"invalid AWFY baseline {baseline!r}: {error}") from error
            if not isinstance(error, FileNotFoundError):
                print(f"Ignoring incompatible AWFY {engine} reference {path}: {error}", file=sys.stderr)
    return loaded


def compare(report: dict, loaded: dict) -> None:
    """Annotate VM medians only. Historical observations cannot form live process pairs."""
    if not loaded:
        return
    references = {engine: data for engine, data in loaded.items() if engine != "vm"}
    report["comparisons"] = {"references": {engine: data["source"] for engine, data in references.items()}}
    if "vm" in loaded:
        report["comparisons"]["baseline"] = loaded["vm"]["source"]
    for row in report["summary"]:
        if row["engine"] != "vm":
            continue
        name, elapsed = row["name"], row["median_ns"]
        require(_positive(elapsed), f"invalid {name}/vm median")
        if "vm" in loaded:
            before = loaded["vm"]["times"][name]
            row.update(baseline_ns=before, change_percent=100 * (elapsed - before) / before)
        row["reference_ratios"] = {engine: data["times"][name] / elapsed for engine, data in references.items()}


def _publish(path: Path, text: str, replace: bool) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    stream = NamedTemporaryFile(mode="w", encoding="utf-8", dir=path.parent, delete=False)
    staging = Path(stream.name)
    try:
        with stream:
            stream.write(text)
        if replace:
            staging.replace(path)
        else:
            # Atomic create-if-absent even if another freeze won the race after preflight.
            path.hardlink_to(staging)
    except FileExistsError as error:
        raise EvidenceError(f"AWFY freeze already exists: {path}") from error
    finally:
        staging.unlink(missing_ok=True)


def _serialize(report: dict, engine: str, cases: dict) -> str:
    source = report["metadata"] | {"engines": [engine]}
    if engine in java_awfy.FLAGS:
        source["java"] = {"environment": _jvm_environment()} | source["java"]
    records = [r for r in report["records"] if r["engine"] == engine]
    # Keep the worker evidence, not live pair ratios or annotations from an earlier comparison.
    fields = ("name", "engine", "route", "process_ns", "median_ns")
    summary = [{k: r[k] for k in fields} for r in report["summary"] if r["engine"] == engine]
    snapshot = {"metadata": source, "records": records, "summary": summary}
    _times(snapshot, engine, cases)
    snapshot["records_sha256"] = _records_digest(records)
    return json.dumps(snapshot, indent=2, allow_nan=False)


def save(report: dict, freeze: str | None) -> None:
    """Validate every selected result before publishing any of the per-engine files."""
    meta = report["metadata"]
    reference = meta["action"] == "reference"
    if not reference and freeze is None:
        return
    require(not reference or freeze is None, "cannot freeze an external reference")
    cases = _cases(meta)
    pending = {}
    for engine in meta["engines"] if reference else ["vm"]:
        path = _reference(meta["scale"], engine) if reference else _frozen(freeze)
        try:
            pending[path] = _serialize(report, engine, cases)
        except (KeyError, TypeError, OverflowError) as error:
            raise EvidenceError(f"malformed AWFY {engine} result: {error}") from error
    for path, text in pending.items():
        _publish(path, text, reference)


def external(path: Path, driver: dict, cases: list) -> dict:
    """Read a completed Go/HotSpot rotation as historical context, outside live pairs."""
    import go_awfy
    from awfy_results import observation

    meta = json.loads((path / "metadata.json").read_bytes())
    records = json.loads((path / "results.json").read_bytes())
    try:
        engines = ["go", "java-jit", "jit"]
        settings = meta["settings"]
        runs = settings["runs"]
        require(meta["cases"] == cases and len(cases) == 14 and meta["engines"] == engines
                and settings == dict(scale="full", overflow_checks="on", runs=runs, warmups=30, samples=11)
                and type(runs) is int and runs > 0 and len(records) == 42 * runs, "incomplete external rotation")
        for key in ("machine", "environment", "parallelism"):
            require(meta["driver"][key] == driver[key], f"external {key} mismatch")
        require(meta["driver_sha256"] == go_awfy.digest(Path(go_awfy.__file__)), "changed Go comparison driver")
        keys = ("GOVERSION", "GOOS", "GOARCH", "GOFLAGS", "GOEXPERIMENT", "GOAMD64", "GOARM64", "CGO_ENABLED")
        runtime = {k: os.getenv(k) for k in ("GOGC", "GOMAXPROCS", "GOMEMLIMIT", "GODEBUG")}
        require(meta["go_toolchain"] == json.loads(subprocess.check_output(["go", "env", "-json", *keys], cwd=ROOT))
                and meta["runtime"] == runtime, "Go toolchain or environment mismatch")
        go = meta["go"]
        files = {p.name: go_awfy.digest(p) for p in sorted(go_awfy.SOURCE.glob("*.go"))}
        require(go["files"] == files and go["cold_width"] == 0
                and go["rap_sha256"] == hashlib.sha256(go_awfy.rap_document()).hexdigest()
                and go["sha256"] == go_awfy.digest(path / "go" / ("worker.exe" if os.name == "nt" else "worker")),
                "Go inputs or worker changed")
        require(meta["java"] == java_awfy.identity(), "Java inputs, flags or toolchain changed")
        # Replay the original schedule and verified samples. The historical Kagari
        # rows validate the rotation but cannot enter either live comparison.
        expected = iter(records)
        for i in range(runs):
            for j, case in enumerate(cases):
                name = case["name"]
                for k in range(len(engines)):
                    engine = engines[(i + j + k) % len(engines)]
                    raw = (path / f"{i}-{name}-{engine}.log").read_text(encoding="utf-8")
                    row = observation(raw, name, engine, case["input"], settings["samples"])
                    require(row["route"] in ("go", "java-jit", "full-native") and next(expected) == row | {"process": i},
                            f"inconsistent historical samples for {name}/{engine}")
        rows, _ = summarize(records, [c["name"] for c in cases], engines[:2], runs)
        inputs = {c["name"]: meta["jit"]["cache"][c["name"]]["input_sha256"] for c in cases}
        return dict(path=str(path.resolve()), timestamp_utc=meta["driver"]["timestamp_utc"], settings=settings,
                    go_toolchain=meta["go_toolchain"], go_sha256=go["sha256"], java=meta["java"], inputs=inputs,
                    records_sha256=_records_digest(records), summary=rows)
    except (KeyError, TypeError, StopIteration) as error:
        raise EvidenceError("malformed Go/HotSpot reference") from error
