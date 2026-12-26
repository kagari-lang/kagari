"""Run saved GC frame workers serially on a common input, alternating each pair."""
from collections import defaultdict
import argparse
import csv
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
from statistics import median
import subprocess
import sys

from environment import ROOT, run_metadata


def distribution(samples):
    """Nearest rank. Require at least twenty observations in each reported tail."""
    values = sorted(samples)
    n = len(values)
    row = dict(n=n, total=sum(values), p50=median(values), maximum=values[-1])
    for denominator in (20, 100, 1000):
        if n >= 20 * denominator:
            row[{20: "p95", 100: "p99", 1000: "p999"}[denominator]] = values[-1 - n // denominator]
    return row


def read_run(output, log, frames, warmups):
    values = []
    checksum = hashlib.sha256()
    with output.open() as data:
        for i, row in enumerate(csv.DictReader(data)):
            if int(row["frame"]) != i:
                raise ValueError(f"invalid frame number in {output}")
            values.append(int(row["ns"]))
            if i:
                checksum.update(b",")
            checksum.update(row["checksum"].encode())
    if len(values) != frames:
        raise ValueError(f"incomplete worker output in {output}")
    samples = defaultdict(list)
    meta = {"checksum": checksum.hexdigest()}
    current = None
    ended = False
    pending = []
    poll = None

    def record_pause(ns, major):
        samples["gc_frame"][-1] += ns
        samples["major_pause" if major else "minor_pause"].append(ns)

    def flush():
        # An explicit full request can first drain a committed sweep.
        # Its two transactions form a single pause outside the VM poll.
        drain = None
        for phase, ns in pending:
            if phase == "drain_sweep" and drain is None:
                drain = ns
            elif phase == "full":
                record_pause(ns + (drain or 0), True)
                drain = None
            else:
                raise ValueError("missing rooted poll for a GC transaction")
        if drain is not None:
            raise ValueError("missing full trace after explicit sweep drain")
        pending.clear()

    with log.open() as data:
        for line in data:
            tag, *fields = line.rstrip().split(",")
            measured = not ended and current is not None and current >= warmups
            if tag == "JIT_ENTRIES":
                flush()
                meta.setdefault("jit_entries", []).append(int(fields[0]))
                ended = True
            elif tag == "FRAME":
                flush()
                poll = None
                index, skip = map(int, fields)
                if ended or skip != warmups or index != (0 if current is None else current + 1):
                    raise ValueError("invalid frame boundary")
                current = index
                if index >= skip:
                    samples["gc_frame"].append(0)
            elif tag == "GC" and measured:
                poll = None
                phase, duration, roots, trace, weak, sweep, before, after, *extra = fields
                ns = int(duration)
                samples[phase].append(ns)
                pending.append((phase, ns))
                for key, cost in zip(("roots", "trace", "weak", "sweep"), (roots, trace, weak, sweep)):
                    meta[key] = meta.get(key, 0) + int(cost)
                meta["peak_charge_at_stop"] = max(int(before), meta.get("peak_charge_at_stop", 0))
                meta["last_charge"] = int(after)
            elif tag == "GC_RELEASES" and measured:
                releases = int(fields[0])
                meta["sweep_releases"] = meta.get("sweep_releases", 0) + releases
                meta["max_releases"] = max(releases, meta.get("max_releases", 0))
            elif tag == "GC_POLL" and measured:
                duration, liveness, stops = map(int, fields)
                if not 0 < stops <= len(pending):
                    raise ValueError("missing transaction in a rooted GC pause")
                group = pending[-stops:]
                del pending[-stops:]
                flush()
                if liveness + sum(ns for _, ns in group) > duration:
                    raise ValueError("inconsistent pause accounting")
                record_pause(duration, any(phase != "minor" for phase, _ in group))
                samples["liveness"].append(liveness)
                poll = duration
            elif tag == "GC_PACE" and measured:
                debt, steps, _credit, live, wakeup = map(int, fields)
                if poll is None or steps < 1 or live != meta["last_charge"]:
                    raise ValueError("inconsistent pacing sample")
                meta["peak_debt"] = max(debt, meta.get("peak_debt", 0))
                meta["max_steps"] = max(steps, meta.get("max_steps", 0))
                meta["still_due"] = meta.get("still_due", 0) + int(wakeup <= live)
                if steps > 1:
                    samples["catchup"].append(poll)
                poll = None
            elif tag == "GC_END" and ended:
                meta.setdefault("shutdown_charge", []).append(int(fields[0]))
            elif tag in {"GC_DETAIL", "GC_SURVIVORS"}:
                raise ValueError("run intrusive object counts separately")
            elif tag in {"SETUP_NS", "INSTALL_NS"}:
                meta[tag] = int(fields[0])
            elif tag == "RELOAD_NS":
                samples["reload"].append(int(fields[1]))
                samples["adopt_frame"].append(values[int(fields[0]) - warmups])
            elif "maximum resident set size" in line:
                meta["peak_rss_bytes"] = int(line.split()[0])
    if not ended:
        raise ValueError("missing execution route")
    if current is None:
        samples["frame"] = values
    elif len(samples["gc_frame"]) != frames:
        raise ValueError("incomplete GC trace")
    return samples, meta


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("worker", type=Path)
    parser.add_argument("backend", choices=("vm", "jit", "tiered"))
    parser.add_argument("case", choices=("graph", "links", "drop", "arena", "buffer", "fanout", "writes", "roots"))
    parser.add_argument("params", type=int, nargs=3)
    parser.add_argument("--compare", type=Path)
    parser.add_argument("--heap-bytes", type=int)
    parser.add_argument("--frames", type=int, default=25000)
    parser.add_argument("--warmups", type=int, default=256)
    parser.add_argument("--runs", type=int, default=4)
    args = parser.parse_args()
    if args.frames < 1 or args.warmups < 0 or args.runs < 1:
        parser.error("invalid sample counts")
    if args.case == "roots" and args.backend != "vm":
        parser.error("roots measures Host allocation without entering script. Use vm.")
    if args.heap_bytes is not None and args.heap_bytes < 0:
        parser.error("invalid heap limit")
    if args.case == "drop" and args.warmups:
        parser.error("drop requires --warmups 0 to include the release")
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%S.%fZ")
    out = ROOT / "target/bench/runs" / f"{stamp}-gc"
    out.mkdir(parents=True)
    print(out, flush=True)
    workers = [args.worker.resolve()]
    if args.compare:
        workers.append(args.compare.resolve())
    meta = run_metadata(stamp)
    meta["command"] = sys.argv
    meta["workers"] = {str(w): hashlib.sha256(w.read_bytes()).hexdigest() for w in workers}
    meta["processes"] = []
    inputs = [args.backend, args.case, str(args.frames), str(args.warmups), *map(str, args.params)]
    if args.case == "arena":
        source = out / "arena.kgr"
        source.write_bytes((ROOT / "benchmarks/suites/gc/arena.kgr").read_bytes())
        meta["source"] = hashlib.sha256(source.read_bytes()).hexdigest()
        inputs.append(source)
    else:
        pressure = args.case in {"buffer", "fanout", "writes"}
        kbc = out / ("pressure.kbc" if pressure else "graph.kbc")
        # Prepare identical checked KBC in a separate process before any timing.
        case = args.case if pressure else "graph"
        subprocess.run([workers[0], "gc", "vm", case, "1", "0", "1", "1", "1", kbc],
                       cwd=ROOT, check=True, stdout=subprocess.DEVNULL)
        meta["kbc"] = hashlib.sha256(kbc.read_bytes()).hexdigest()
        inputs.append(kbc)
    if args.heap_bytes is not None:
        inputs.extend(["--heap-bytes", str(args.heap_bytes)])
    if args.backend == "jit":
        # Observe actual entries in separate actors, including both adoptions.
        probe = inputs.copy()
        probe[2:4] = ["3", "1"]
        if args.case == "arena" and args.params[2]:
            probe[6] = "1"
        for i, worker in enumerate(workers):
            with (out / f"probe-{i}.log").open("wb") as diagnostics:
                subprocess.run([worker, "gc", *probe, "--observe"], check=True,
                               cwd=ROOT, stdout=subprocess.DEVNULL, stderr=diagnostics)
    all_samples = [defaultdict(list) for _ in workers]
    elapsed = [[] for _ in workers]
    reference = None
    for run in range(args.runs):
        for i in list(range(len(workers)))[::(-1 if run % 2 else 1)]:
            stem = f"{run}-{i}"
            output, log = out / f"{stem}.csv", out / f"{stem}.log"
            cmd = [workers[i], "gc", *inputs]
            if sys.platform == "darwin":
                cmd = ["/usr/bin/time", "-l", *cmd]
            load = os.getloadavg() if hasattr(os, "getloadavg") else None
            with output.open("wb") as data, log.open("wb") as diagnostics:
                subprocess.run(cmd, cwd=ROOT, stdout=data, stderr=diagnostics, check=True)
            samples, info = read_run(output, log, args.frames, args.warmups)
            identity = info["checksum"], "frame" in samples
            if reference is not None and identity != reference:
                raise ValueError("inconsistent outputs or mixed timing and throughput runs")
            reference = identity
            for key, values in samples.items():
                all_samples[i][key].extend(values)
            measured = "frame" if "frame" in samples else "gc_frame"
            elapsed[i].append(sum(samples[measured]))
            result = dict(run=run, worker=i, load=load, **info,
                          ns={k: distribution(v) for k, v in samples.items()})
            meta["processes"].append(result)
            print(stem, result["ns"][measured], flush=True)
            (out / "metadata.json").write_text(json.dumps(meta, indent=2))
    meta["pooled_ns"] = [{k: distribution(v) for k, v in samples.items()} for samples in all_samples]
    for i, pooled in enumerate(meta["pooled_ns"]):
        print(i, pooled)
    if len(workers) == 2 and all(elapsed[0]):
        ratios = [b / a for a, b in zip(*elapsed, strict=True)]
        meta["paired"] = {"metric": measured, "total_B_over_A": ratios}
        print(f"paired {measured} total B/A", median(ratios), min(ratios), max(ratios))
    (out / "metadata.json").write_text(json.dumps(meta, indent=2))


if __name__ == "__main__":
    main()
