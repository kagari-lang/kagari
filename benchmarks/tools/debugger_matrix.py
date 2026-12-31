"""Build two feature-isolated workers, then run the D02.4 actor matrix without Cargo."""
import argparse
from collections import defaultdict
import csv
from datetime import datetime, timezone
import hashlib
import json
from pathlib import Path
import shutil
from statistics import median
import subprocess

from environment import ROOT, run_metadata

OUT = ROOT / "target/debugger-matrix"
CASES = ("off", "disabled", "listening", "attached", "sparse", "step", "rules", "inspect")
ROUNDS = 5


def build(enabled):
    name = "on" if enabled else "off"
    argv = ["cargo", "build", "--release", "--locked", "-p", "kagari-bench",
            "--example", "debugger_matrix", "--message-format=json-render-diagnostics"]
    if enabled:
        argv.extend(["--features", "debugger"])
    messages = subprocess.check_output(argv, cwd=ROOT)
    features = {}
    for line in messages.splitlines():
        artifact = json.loads(line)
        if artifact["reason"] != "compiler-artifact":
            continue
        target = artifact["target"]["name"]
        if target not in ("kagari_runtime", "kagari", "debugger_matrix"):
            continue
        if target in features or ("debugger" in artifact["features"]) != enabled:
            raise ValueError(f"unexpected {name} artifact: {artifact}")
        features[target] = artifact["features"]
        if target == "debugger_matrix":
            source = Path(artifact["executable"])
    if len(features) != 3:
        raise ValueError(f"missing {name} artifact: {features}")
    # Cargo's example output path is shared across feature selections.
    worker = OUT / (name + source.suffix)
    shutil.copy2(source, worker)
    print(name, features, flush=True)
    return dict(argv=argv, features=features, worker=worker.name,
                sha256=hashlib.sha256(worker.read_bytes()).hexdigest())


def measure(workers):
    totals = defaultdict(list)
    with (OUT / "samples.csv").open("w", newline="", encoding="utf-8") as file:
        writer = csv.writer(file)
        writer.writerow(["round", "case", "phase", "sample", "calls", "ns"])
        for turn in range(ROUNDS):
            for case in (CASES if turn % 2 == 0 else reversed(CASES)):
                worker = workers["off" if case == "off" else "on"]
                output = subprocess.check_output([worker, case], cwd=ROOT, text=True, timeout=120)
                samples = defaultdict(list)
                for phase, sample, calls, ns in csv.reader(output.splitlines()):
                    if int(sample) != len(samples[phase]) or int(ns) <= 0:
                        raise ValueError(f"invalid {case} sample: {output}")
                    writer.writerow([turn, case, phase, sample, calls, ns])
                    samples[phase].append(int(ns) / int(calls))
                expected = {"compile": 1, "load": 1, "execute": 11}
                if case == "inspect":
                    expected.update(first_page=11, last_page=11)
                if {phase: len(times) for phase, times in samples.items()} != expected:
                    raise ValueError(f"incomplete {case}: {output}")
                for phase, times in samples.items():
                    totals[case, phase].append(median(times))
    print("case,phase,median_ns,min_ns,max_ns")
    for (case, phase), times in totals.items():
        print(f"{case},{phase},{median(times):.1f},{min(times):.1f},{max(times):.1f}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=["build", "measure"])
    args = parser.parse_args()
    manifest = OUT / "build.json"
    if args.action == "build":
        OUT.mkdir(parents=True, exist_ok=True)
        metadata = run_metadata(datetime.now(timezone.utc).isoformat())
        metadata["parallelism"] = "Cargo default; serial processes; actor plus controller for stops"
        metadata["features"] = {"off": build(False), "on": build(True)}
        manifest.write_text(json.dumps(metadata, indent=2), encoding="utf-8")
    else:
        workers = {}
        for name, info in json.loads(manifest.read_text(encoding="utf-8"))["features"].items():
            worker = OUT / info["worker"]
            if hashlib.sha256(worker.read_bytes()).hexdigest() != info["sha256"]:
                raise ValueError(f"{worker} changed; rebuild both variants")
            workers[name] = worker
        measure(workers)


if __name__ == "__main__":
    main()
