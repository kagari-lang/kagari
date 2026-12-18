"""Serial P0 controls for the checked AWFY acceptance run."""
from collections import defaultdict
import csv
import os
from pathlib import Path
import shutil
from statistics import median
import subprocess
import time

import awfy
from environment import ROOT
import jit_calls
import jit_pair
from results import require


def build(out):
    workers = {}
    suffix = ".exe" if os.name == "nt" else ""
    for mode, features in (("off", "jit-call-controls"), ("on", "jit-call-controls,kagari/cancellation")):
        build = ["cargo", "build", "--release", "--locked", "-p", "kagari-bench", "--features", features,
                 "--example", "embedding_jit"]
        if mode == "off":
            build += ["--bin", "kagari-bench", "--example", "raw_cranelift"]
        with (out / f"build-{mode}.log").open("w") as log:
            subprocess.run(build, cwd=ROOT, stdout=log, stderr=subprocess.STDOUT, check=True)
        for name, source in [(mode, "examples/embedding_jit"), ("calls", "kagari-bench"),
                             ("clif", "examples/raw_cranelift")]:
            if name not in workers:
                workers[name] = out / (name + suffix)
                shutil.copy2(ROOT / "target/release" / (source + suffix), workers[name])
    return workers


def capture(out, name, command, deadline, **overrides):
    with (out / f"{name}.stderr.log").open("w", encoding="utf-8") as log:
        text = subprocess.check_output(command, cwd=ROOT, env=dict(os.environ, **overrides), text=True,
                                       stderr=log, encoding="utf-8", timeout=awfy.remaining(deadline))
    (out / f"{name}.log").write_text(text, encoding="utf-8")
    return text.splitlines()


def embedding(out, workers, deadline):
    measurements = defaultdict(list)
    for experiment in ("embedding", "reload"):
        for order, modes in enumerate((("off", "on"), ("on", "off"))):
            for mode in modes:
                name = f"{experiment}-{order}-{mode}"
                print(name, flush=True)
                command = [workers[mode]]
                if experiment == "reload":
                    command.append("--reload")
                if order:
                    command.append("--reverse")
                rows = list(csv.DictReader(capture(out, name, command, deadline)))
                samples = defaultdict(list)
                for row in rows:
                    require(row["cancellation"] == str(mode == "on").lower(), f"wrong cancellation mode {name}")
                    require(int(row["n"]) == (1 if row["kernel"] == "entry" else 5000), f"wrong input {name}")
                    require(int(row["batch"]) > 0 and int(row["ns"]) > 0, f"invalid {name} timing")
                    key = "/".join((mode, row["installation"], row["phase"], row["kernel"]))
                    samples[key].append(int(row["ns"]) / int(row["batch"]))
                jit_pair.examples("embedding", rows, out / f"{name}.stderr.log", False)
                for key, values in samples.items():
                    measurements[key].append(median(values))
    require(all(len(v) == 2 for v in measurements.values()), "unmatched embedding controls")
    ratios = {}
    for mode in ("off", "on"):
        for kernel in ("entry", "loop"):
            a, b = (measurements[f"{mode}/{kind}/closure/{kernel}"] for kind in ("fresh", "old"))
            require(len(a) == len(b) == 2, f"missing {mode} {kernel} control")
            values = [y / x for x, y in zip(a, b, strict=True)]
            ratios[f"{mode}/{kernel}"] = values
            print(f"Retained {mode} {kernel} ratios {values}", flush=True)
    cancellation = {}
    for kernel in ("direct", "call", "allocate", "wrap"):
        a, b = (measurements[f"{mode}/plain/before/{kernel}"] for mode in ("off", "on"))
        require(len(a) == len(b) == 2, f"missing {kernel} cancellation control")
        cancellation[kernel] = [y / x for x, y in zip(a, b, strict=True)]
        print(f"Cancellation {kernel} ratios {cancellation[kernel]}", flush=True)
    return dict(process_ns=measurements, retained_ratios=ratios, cancellation_ratios=cancellation)


def calls(out, workers, deadline):
    artifact = out / "calls.kbc"
    source = jit_calls.SOURCE.relative_to(ROOT)
    capture(out, "compile", [workers["calls"], "jit-calls", "compile", source, artifact], deadline)
    settings = {"vm": {"KAGARI_CALL_VM": "1"}, "jit": {}, "disabled": {"KAGARI_JIT_NO_INLINE": "1"}}
    measurements = defaultdict(list)
    for case in ("direct", "pairs", "tuples", "mixed"):
        variants = list(settings) + (["clif"] if case == "direct" else [])
        for order, sequence in enumerate((variants, reversed(variants))):
            for mode in sequence:
                name = f"{case}-{order}-{mode}"
                if mode == "clif":
                    command = [workers["clif"], "none", "--increment", "--latch"]
                    rows = list(csv.DictReader(capture(out, name, command, deadline)))
                    require(all(r["workload"] == "increment_direct" and int(r["sample"]) == i
                                and int(r["size"]) == jit_calls.N and int(r["checksum"]) == jit_calls.TOTAL * int(r["batch"])
                                for i, r in enumerate(rows)), "wrong CLIF control")
                    values = [(int(r["batch"]), int(r["ns"])) for r in rows]
                else:
                    command = [workers["calls"], "jit-calls", artifact, case, str(jit_calls.N), str(jit_calls.CASES[case][0])]
                    setup, *samples = csv.reader(capture(out, name, command, deadline, **settings[mode]))
                    require(len(setup) == 5 and setup[0] == "SETUP" and int(setup[1]) == artifact.stat().st_size
                            and (int(setup[4]) == 0 if mode == "vm" else int(setup[4]) > 0), "wrong call worker")
                    values = [(int(batch), int(ns)) for phase, batch, ns in samples if phase == "SAMPLE"]
                    require(len(samples) == 11, "unexpected call records")
                require(len(values) == 11 and all(b > 0 and n > 0 for b, n in values), "invalid call samples")
                measurements[f"{mode}/{case}"].append(median(n / b for b, n in values))
    return {"artifact_sha256": jit_pair.digest(artifact), "process_ns": measurements}


def measure(out: Path, workers: dict, deadline: float) -> dict:
    start = time.monotonic()
    result = embedding(out, workers, deadline)
    for mode in ("off", "on"):
        require(median(result["retained_ratios"][f"{mode}/loop"]) <= 1.20,
                f"warmed retained handler exceeds 1.20 with cancellation {mode}")
    result["calls"] = calls(out, workers, deadline)
    result["wall_seconds"] = time.monotonic() - start
    return result
