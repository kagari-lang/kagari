"""Validate one worker before aggregating AWFY process medians."""
from statistics import geometric_mean, median

from results import AOT_SETUP, FRAME_PHASES, EvidenceError

KAGARI = {"vm", "jit", "aot"}


def observation(text: str, name: str, engine: str, size: int, samples: int, *,
                probe: bool = True, batch_ms: int = 0) -> dict:
    lines = text.splitlines()
    result = {"name": name, "engine": engine, "size": size, "ns": [], "frames": {}, "route": engine}
    if not lines or lines[-1] not in {"OK", "UNSUPPORTED"}:
        raise EvidenceError(f"{name}/{engine}: incomplete worker")
    frames = result["frames"]
    batch = None
    for line in lines[:-1]:
        phase, *fields = line.split(",")
        if phase == "BATCH":
            if batch is not None or len(fields) != 1 or not 1 <= int(fields[0]) <= (1024 if batch_ms else 1):
                raise EvidenceError(f"invalid AWFY batch: {line}")
            batch = int(fields[0])
            result["batch"] = batch
            continue
        if phase == "SAMPLE":
            if batch is None:
                raise EvidenceError("sample without a calibrated batch")
            index, ns, verified = fields
            if int(index) != len(result["ns"]) or int(ns) <= 0 or verified != "1":
                raise EvidenceError(f"invalid AWFY sample: {line}")
            result["ns"].append(int(ns) / batch)
            continue
        if engine not in KAGARI or fields[:5] != [name, f"kagari_{engine}", str(size), "1", "0"]:
            raise EvidenceError(f"unexpected worker record: {line}")
        if phase in FRAME_PHASES.values():
            key = phase.removeprefix("execution_frames_")
            if key in frames or int(fields[6]) < 0:
                raise EvidenceError(f"invalid frame evidence: {line}")
            frames[key] = int(fields[6])
        elif not (engine == "aot" and phase in AOT_SETUP or phase == "native_unsupported_probe"):
            raise EvidenceError(f"unknown worker record: {line}")
    if lines[-1] == "UNSUPPORTED":
        if engine != "aot" or frames or batch is not None:
            raise EvidenceError("only an unavailable AOT deployment may omit its probe")
        result["route"] = "unsupported"
        return result
    if engine == "vm" and not probe:
        if frames or not samples:
            raise EvidenceError("unexpected VM probe or missing samples")
    elif engine in KAGARI:
        if frames.keys() != FRAME_PHASES.keys() or not sum(frames.values()):
            raise EvidenceError(f"{name}/{engine}: missing script frames")
        if any(frames[tier] for tier in ("jit", "aot") if tier != engine):
            raise EvidenceError("wrong native engine")
        if engine != "vm":
            if not frames[engine]:
                result["route"] = "fallback"
                samples = 0
            else:
                result["route"] = "mixed" if frames["interpreted"] else "full-native"
    if len(result["ns"]) != samples or (samples == 0 and batch is not None):
        raise EvidenceError(f"{name}/{engine}: expected {samples} measurements")
    return result


def summarize(records: list[dict], names: list[str], engines: list[str], runs: int) -> tuple[list, dict]:
    rows = []
    ratios = {engine: [] for engine in engines}
    for name in names:
        medians = {}
        for engine in engines:
            group = sorted((r for r in records if r["name"] == name and r["engine"] == engine),
                           key=lambda r: r["process"])
            if [r["process"] for r in group] != list(range(runs)) or len({r["route"] for r in group}) != 1:
                raise EvidenceError(f"{name}/{engine}: incomplete or inconsistent runs")
            medians[engine] = [median(r["ns"]) for r in group if r["ns"]]
            if medians[engine] and len(medians[engine]) != runs:
                raise EvidenceError(f"{name}/{engine}: missing samples")
        for engine in engines:
            route = next(r["route"] for r in records if r["name"] == name and r["engine"] == engine)
            times = medians[engine]
            row = {"name": name, "engine": engine, "route": route,
                   "median_ns": median(times) if times else None, "process_ns": times}
            if times and medians.get("lua") and route != "mixed":
                paired = [lua / elapsed for lua, elapsed in zip(medians["lua"], times, strict=True)]
                row["lua_over_engine"] = median(paired)
                ratios[engine].append(row["lua_over_engine"])
            rows.append(row)
    scores = {engine: {"eligible": len(values), "geomean": geometric_mean(values) if len(values) == 14 else None}
              for engine, values in ratios.items()}
    return rows, scores


def render(report: dict) -> str:
    meta = report["metadata"]
    lines = [f"# AWFY — {meta['action']} ({meta['scale']} inputs)", "",
             f"Revision `{meta['revision']}` ({'dirty' if meta['git_status'] else 'clean'}); {meta['profile']}; "
             f"{meta['machine'].get('cpu') or meta['machine']['platform']}", "",
             f"Rounds: {meta['runs']}; warmups: {meta['warmups']}; samples: {meta['samples']}. "
             "Times exclude setup and frame probes. Java JIT means JVM defaults, not proven compilation.", ""]
    if "overflow_checks" in meta and set(meta["engines"]).intersection(KAGARI):
        lines.append(f"Kagari integer overflow checks are {meta['overflow_checks']}.\n")
    if meta.get("checkpoint"):
        lines.append(f"**Interim checkpoint: {meta['runs']}/{meta['requested_runs']} complete rounds.**\n")
    if meta["action"] == "check":
        lines.append("Correctness only; no performance score.\n")
    elif "scores" in report:
        lines.append("Lua / engine, higher is faster. Only complete, unmixed 14-case sets score.\n")
        for engine, score in report["scores"].items():
            value = f"{score['geomean']:.4f}×" if score["geomean"] else "not scored"
            lines.append(f"- {engine}: {value} ({score['eligible']}/14 Lua pairs)")
    elif meta["scale"] != "full":
        lines.append("Reduced inputs; not an official AWFY score. Times are ms per verified invocation.")
    comparisons = report.get("comparisons", {})
    refs = comparisons.get("references", {})
    baseline = comparisons.get("baseline")
    if baseline:
        lines.append(f"VM baseline: `{baseline['name']}` ({baseline['timestamp_utc']}); positive change is slower.")
    if refs:
        lines.append("Historical reference / VM (not paired): " + ", ".join(
            f"{engine} {source['timestamp_utc']}" for engine, source in refs.items()))
    header = ["Case", "Engine", "Route", "ms"]
    if "lua" in meta["engines"] and meta["samples"]:
        header.append("Live Lua / engine")
    if baseline:
        header.extend(["Before ms", "Change"])
    header.extend(f"{engine} ref / VM" for engine in refs)
    lines.extend(["", "| " + " | ".join(header) + " |", "|---|---|---|" + "---:|" * (len(header) - 3)])
    for row in report["summary"]:
        ms = f"{row['median_ns'] / 1e6:.3f}" if row["median_ns"] else "—"
        cells = [row["name"], row["engine"], row["route"], ms]
        if "lua" in meta["engines"] and meta["samples"]:
            cells.append(f"{row['lua_over_engine']:.3f}×" if "lua_over_engine" in row else "—")
        if baseline:
            cells.extend([f"{row['baseline_ns'] / 1e6:.3f}", f"{row['change_percent']:+.2f}%"]
                         if "baseline_ns" in row else ["—", "—"])
        cells.extend(f"{row['reference_ratios'][e]:.3f}×" if row["engine"] == "vm" else "—" for e in refs)
        lines.append("| " + " | ".join(cells) + " |")
    vm = [row for row in report["summary"] if row["engine"] == "vm"]
    if baseline and len(vm) == 14:
        ratio = geometric_mean(row["median_ns"] / row["baseline_ns"] for row in vm)
        lines.append(f"\nVM elapsed change vs frozen results (14-case geometric mean): {(ratio - 1) * 100:+.2f}%")
    return "\n".join(lines) + "\n"
