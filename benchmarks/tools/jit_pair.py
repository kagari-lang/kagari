"""Pair saved native benchmark workers. Keep the Rust oracles and sampling loops."""
import argparse
from collections import defaultdict
import csv
from datetime import datetime, timezone
import hashlib
import json
from pathlib import Path
from statistics import median

import matched
from baseline import fixture_hashes, kbc_hashes
from environment import ROOT, run_metadata
from results import (
    NATIVE_SUITES, ORIGINAL, diagnostic_process_summary, fixture_names, micro_cases, native_report, native_status,
    require, row_key, timing_comparisons,
)


def options(argv=None):
    p = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    p.add_argument("suite", choices=(*NATIVE_SUITES, "collections", "embedding", "raw"))
    p.add_argument("baseline", type=Path)
    p.add_argument("candidate", type=Path)
    p.add_argument("--pairs", type=int, default=4)
    p.add_argument("--only", help="comma-separated micro cases, one original workload or one collection key")
    p.add_argument("--level", choices=("none", "speed", "speed_and_size"))
    p.add_argument("--collections", action="store_true", help="raw collection kernels only")
    mode = p.add_mutually_exclusive_group()
    mode.add_argument("--compare-producers", action="store_true")
    mode.add_argument("--compare-overflow", action="store_true")
    mode.add_argument("--overflow-checks", choices=("on", "off"), default="on")
    a = p.parse_args(argv)
    if a.pairs < 1 or (a.only is not None and (not a.only or a.suite not in ("original", "micro", "collections"))):
        p.error("use positive --pairs and select cases only for original, micro or collections")
    if a.suite == "original" and a.only and a.only not in ORIGINAL:
        p.error("unknown original workload")
    if a.suite != "raw" and (a.level or a.collections):
        p.error("--level and --collections select raw controls")
    if a.compare_producers and a.suite != "micro":
        p.error("only micro emits KBC for each worker")
    if a.suite in ("collections", "embedding") and (a.compare_overflow or a.overflow_checks != "on"):
        p.error("only the matched and raw workers expose overflow policy")
    return a


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def prepare(a, variant, out):
    worker = getattr(a, variant).resolve(strict=True)
    out.mkdir()
    policy = "off" if a.compare_overflow and variant == "candidate" else a.overflow_checks
    args = ["--overflow-checks=off"] if policy == "off" else []
    info = dict(worker=str(worker), binary_sha256=digest(worker), overflow_checks=policy)
    if names := fixture_names(a.suite):
        info["fixture_sha256"] = fixture_hashes(names)
    if a.suite == "original" and a.only:
        info["workload"] = a.only
        args.append("--workload=" + a.only)
    elif a.suite == "forms":
        args.extend(["--source-forms", "--fixture-evidence"])
    elif a.suite == "micro":
        if a.only:
            args.append("--only=" + a.only)
            info["micro_cases"] = a.only.split(",")
        info["micro_cases"] = micro_cases(info)
        directory = matched.precompile_micro(worker, out, info, args)
        args.extend(["--micro-ops", "--fixture-evidence", f"--load-kbc={directory}"])
    elif a.suite == "raw":
        args.insert(0, a.level or "speed")
        if a.collections:
            args.append("--collections")
    elif a.suite == "collections" and a.only:
        args.extend(["--only", a.only])
    info["argv"] = [str(worker), *args]
    return info


def examples(suite, rows, stderr, check):
    """Normalize units only. A collections row already holds the process median."""
    samples = defaultdict(list)
    routes = defaultdict(set)
    for r in rows:
        if suite == "collections":
            engine = r["backend"]
            frames = dict(interpreted=int(r["vm_frames"]), jit=int(r["jit_frames"]), aot=0)
            require(engine in ("vm", "jit", "rust", "lua54") and min(frames.values()) >= 0,
                    f"unsupported collection route {r}")
            if engine in ("vm", "jit"):
                status = native_status("kagari_" + engine, frames, True, str(r))
                require(status in ("full-native", "interpreted"), f"mixed collection route {r}")
                routes[r["entry"], r["phase"]].add(engine)
            else:
                require(not any(frames.values()), f"unexpected script frames {r}")
            r.update(workload=r["entry"], engine=engine, batch=1, sample=0, ns=int(r["median_ns"]))
        elif suite == "embedding":
            require(r["cancellation"] in ("true", "false") and int(r["jit_entries"]) >= int(r["batch"]),
                    f"missing embedding evidence {r}")
            r.update(workload=r["installation"] + "/" + r["kernel"], engine="jit", size=int(r["n"]))
        else:
            r.update(phase="execute", engine="raw", size=int(r["size"]))
        samples[row_key(r)].append(int(r["sample"]))
    if suite == "collections":
        require(routes and all(pair == {"vm", "jit"} for pair in routes.values()), "missing collection route")
    count = 1 if check or suite == "collections" else 11
    require(samples and all(sorted(s) == list(range(count)) for s in samples.values()), "missing or duplicate samples")
    if suite == "embedding":
        with stderr.open(encoding="utf-8", newline="") as log:
            setup = list(csv.DictReader(log))
        keys = {(r["installation"], r["phase"]) for r in setup}
        require(setup and len(keys) == len(setup), "missing or duplicate embedding setup")
        for r in setup:
            rows.append(dict(workload=r["installation"], phase=r["phase"], engine="setup", batch=1, ns=int(r["ns"])))


def process(suite, info, out, stem, flags, contracts, *, entry_counts=False):
    native = suite in NATIVE_SUITES
    check = "--check" in flags
    fields = {} if native else {"numeric": ()}
    rows, _, fixtures = matched.run_csv(info["argv"] + flags, out, stem, info.get("fixture_sha256"), **fields)
    if not native:
        examples(suite, rows, out / f"{stem}.stderr.log", check)
    entries = defaultdict(list)
    for r in rows:
        r.update(run=0, pair=0, variant="candidate", ns=int(r["ns"]), batch=int(r["batch"]))
        require(r["batch"] > 0 and r["ns"] >= 0 and r.get("size", 1) >= 0, f"invalid size or cost {r}")
        if r["phase"] == "entry_check":
            require(entry_counts and r["ns"] == 0, "private entry counts cannot supply timings")
            # Share the complete sample, route and result contract with the timed worker.
            r["phase"] = "execute"
        elif r["phase"] == "execute":
            require(not entry_counts, "entry checks require a private entry count worker")
        if r["phase"] == "execute" or (not native and r["engine"] != "setup"):
            require(r["ns"] > 0 or check or entry_counts, f"missing duration {r}")
            value, remainder = divmod(int(r["checksum"]), r["batch"])
            key = r["phase"], r["workload"]
            contract = r.get("size"), value, r.get("cancellation")
            require(not remainder and contracts.setdefault(key, contract) == contract, f"changed input or result {key}")
            if suite == "embedding":
                entries[row_key(r)].append(int(r["jit_entries"]) / r["batch"])
    if not native:
        data = diagnostic_process_summary(rows)
        for item in data:
            if values := entries.get(row_key(item)):
                item["jit_entries_per_call"] = values
        return data, {}
    # Validate a single worker invocation before assigning its position in the pair.
    meta = dict(suite=suite, workload=info.get("workload"), fixture_sha256=info.get("fixture_sha256"),
                samples_per_process=11, setup_samples_per_workload=1, runs=1, paired=False,
                aot=False, interpreter_only=False)
    if suite == "micro":
        meta.update(micro_cases=info["micro_cases"], precompiled=True)
    report = native_report(dict(metadata=meta, raw=rows, process_fixtures=[fixtures]))
    for case in report["native_comparison"]:
        require(case["routes"]["kagari_jit"]["status"] == "full-native", f"not full native {case['workload']}")
    if entry_counts:
        return
    text = {row["image"]: row["code_bytes"]["kagari_jit"][0] for row in report["native_images"]}
    return report["processes"], text


def run(a):
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%S.%fZ")
    out = ROOT / "target/bench/runs" / f"{stamp}-{a.suite}-pair"
    out.mkdir(parents=True)
    print(f"Output: {out}", flush=True)
    sides = ("baseline", "candidate")
    meta = dict(driver=run_metadata(stamp), settings=vars(a))
    workers = {side: prepare(a, side, out / side) for side in sides}
    (out / "metadata.json").write_text(json.dumps(dict(meta, workers=workers), indent=2, default=str), encoding="utf-8")
    before, after = workers.values()
    if a.compare_overflow:
        require(before["binary_sha256"] == after["binary_sha256"], "overflow comparison requires the same binary")
    if a.suite == "micro":
        different = [n for n, h in before["kbc_sha256"].items() if after["kbc_sha256"][n] != h]
        require(before["fixture_sha256"] == after["fixture_sha256"], "different micro sources")
        if a.compare_overflow:
            require(len(different) == len(before["micro_cases"]), "policy must change all artifacts")
        elif not a.compare_producers:
            require(not different, f"different KBC: {different}. Use --compare-producers for compiler changes")
        print("Different KBC:", different)
    contracts, processes, runs = {}, [], []
    expected = None
    if a.suite == "embedding":
        for side in sides:
            checked, _ = process(a.suite, workers[side], out / side, "check", ["--check"], contracts)
            keys = set(map(row_key, checked))
            require(expected is None or expected == keys, "check inventory changed")
            expected = keys
    for pair in range(a.pairs):
        flags = ["--reverse"] if pair % 4 in (1, 2) else []
        order = reversed(sides) if pair % 2 else sides
        for side in order:
            print(f"{pair + 1}/{a.pairs} {side} {flags}", flush=True)
            data, text = process(a.suite, workers[side], out / side, f"run-{pair}", flags, contracts)
            keys = set(map(row_key, data))
            require(expected is None or expected == keys, f"inventory changed in pair {pair} {side}")
            expected = keys
            index = len(runs)
            processes.extend(dict(r, run=index, pair=pair, variant=side) for r in data)
            runs.append(dict(run=index, pair=pair, variant=side, flags=flags, code_bytes=text))
    for side, info in workers.items():
        require(digest(Path(info["worker"])) == info["binary_sha256"], f"worker changed: {side}")
        if a.suite == "micro":
            require(kbc_hashes(out / side / "kbc", info["micro_cases"]) == info["kbc_sha256"], f"KBC changed: {side}")
    comparison = timing_comparisons(processes, a.pairs)
    report = dict(runs=runs, processes=processes, comparison=comparison)
    (out / "results.json").write_text(json.dumps(report, indent=2), encoding="utf-8")
    print("phase,workload,engine,baseline_ns,candidate_ns,ratio,min_ratio,max_ratio")
    for row in comparison:
        print(*row_key(row), row["baseline_ns"], row["candidate_ns"], row["ratio"],
              row["min_ratio"], row["max_ratio"], sep=",")
    if a.suite in NATIVE_SUITES:
        for side in sides:
            images = [r["code_bytes"] for r in runs if r["variant"] == side]
            total_ns = sum(r[side + "_ns"] for r in comparison if r["phase"] == "native_prepare")
            total_bytes = sum(median(image[n] for image in images) for n in images[0])
            print(f"{side} sum of per-image medians: native_prepare_ns={total_ns} code_bytes={total_bytes}")


if __name__ == "__main__":
    run(options())
