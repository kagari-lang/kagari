"""Run one stateful service tick against Go, Rust and Java without aggregating suites."""
import argparse
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
from statistics import median
import subprocess
import time

from environment import ROOT, run_metadata
from matched import run_csv
from results import require


SOURCE = ROOT / "benchmarks/examples/game_tick"
PLAYERS = 128
WARMUPS = 16_384
SAMPLES = 8_192
PROBE = 64


def version(*argv):
    return subprocess.check_output(argv, stderr=subprocess.STDOUT, text=True).strip()


def workers(out, metadata):
    suffix = ".exe" if os.name == "nt" else ""
    example = ROOT / f"target/release/examples/game_tick{suffix}"
    go = out / f"game-go{suffix}"
    metadata.update(
        go=version("go", "version"), javac=version("javac", "-version"), java=version("java", "-version"),
        caches="Cargo and Go default caches, new class directory, fresh processes",
        peer_environment={k: os.environ[k] for k in (
            "GOFLAGS", "GOMAXPROCS", "GOGC", "GOMEMLIMIT", "JAVA_HOME", "JDK_JAVA_OPTIONS",
            "JAVA_TOOL_OPTIONS", "_JAVA_OPTIONS", "JDK_JAVAC_OPTIONS"
        ) if k in os.environ},
        builds=[],
    )
    for name, argv in (
        ("cargo", ["cargo", "build", "--locked", "--release", "-p", "kagari-bench", "--example", "game_tick"]),
        ("go", ["go", "build", "-o", str(go), str(SOURCE / "tick.go")]),
        ("javac", ["javac", "--release", "17", "-encoding", "UTF-8", "-d", str(out), str(SOURCE / "GameTick.java")]),
    ):
        with (out / f"{name}.log").open("wb") as log:
            start = time.perf_counter()
            subprocess.run(argv, cwd=ROOT, stdout=log, stderr=subprocess.STDOUT, check=True)
            metadata["builds"].append(dict(argv=argv, wall_seconds=time.perf_counter() - start))
    files = [*SOURCE.glob("*.rs"), SOURCE / "world.kgr", SOURCE / "tick.go", SOURCE / "GameTick.java",
             Path(__file__), go, example, *out.glob("GameTick*.class")]
    metadata["sha256"] = {p.name: hashlib.sha256(p.read_bytes()).hexdigest() for p in files}
    return dict(rust=[str(example), "rust"], fixed=[str(example), "fixed"],
                jit=[str(example), "jit"], issued=[str(example), "issued"],
                host=[str(example), "host"],
                vm=[str(example), "vm"], go=[str(go)], java=["java", "-cp", str(out), "GameTick"])


def oracle(actors, seed):
    """Independent probe with expiry deadlines and cumulative energy."""
    scores = [[] for _ in range(PROBE)]
    states = []
    for actor in range(actors):
        initial = seed + actor * 31
        base = [20 + (initial + 7 * i) % 31 for i in range(PLAYERS)]
        gear = [(initial + 3 * i) % 10 for i in range(PLAYERS)]
        energy = [(initial + 13 * i) % 200 for i in range(PLAYERS)]
        expiry = [i % 5 - 1 for i in range(PLAYERS)]
        previous = 0
        for t in range(PROBE):
            pulse = (initial + t * 7 + previous) % 113
            total = 0
            for i in range(PLAYERS):
                if (gear[i] + pulse) % 17 == 0:
                    expiry[i] = t + 10
                gain = base[i] + gear[i] + 13 * (t < expiry[i])
                before = energy[i] // 200
                energy[i] += gain
                total += (energy[i] // 200 - before) * (gain + pulse)
            scores[t].append(total)
            previous = total
        states.append([energy[i] % 200 + 200 * (max(0, expiry[i] + 1 - PROBE) + 11 * (gear[i] + 10 * base[i]))
                       for i in range(PLAYERS)])
    return scores + states


def run_one(out, stem, worker, actors, ticks, seed, reference, observe=False):
    args = [*worker, str(actors), str(PLAYERS), str(ticks), str(seed)]
    if observe:
        args.append("--observe")
    rows, _, _ = run_csv(args, out, stem, None, numeric=("id", "ns"))
    require(len(rows) == ticks + actors, f"missing tick or state rows in {stem}")
    values = []
    for index, row in enumerate(rows):
        tick = index < ticks
        key = ("tick", index) if tick else ("state", index - ticks)
        require((row["phase"], row["id"]) == key, f"wrong order in {stem} at {key}")
        sample = list(map(int, row["values"].split()))
        require(len(sample) == (actors if tick else PLAYERS), f"incomplete {key} in {stem}")
        if reference is not None:
            require(sample == reference[index], f"different output in {stem} at {key}")
        values.append(sample)
    times = [r["ns"] for r in rows[:ticks]]
    require(min(times) > 0, f"invalid timer in {stem}")
    return values, times


def summarize(times, actors):
    ns = sorted(times[1 + WARMUPS:])
    require(len(ns) == SAMPLES, "incorrect measured tick count")
    return dict(first_ns=times[0], p50_ns=median(ns), p95_ns=ns[(95 * SAMPLES - 1) // 100],
                p99_ns=ns[(99 * SAMPLES - 1) // 100], max_ns=ns[-1],
                players_per_second=round(actors * PLAYERS * SAMPLES * 1e9 / sum(ns)))


def main():
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--check", action="store_true")
    parser.add_argument("--runs", type=int, default=4)
    parser.add_argument("--seed", type=int, default=271)
    args = parser.parse_args()
    if args.runs < 1 or not 0 <= args.seed <= 1_000_000:
        parser.error("use positive --runs and --seed in 0..1000000")
    if os.environ.get("TICK_COUNTERS") == "1":
        parser.error("run instrumented control workers separately")
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%S.%fZ")
    out = ROOT / "target/bench/runs" / f"{stamp}-game-tick"
    out.mkdir(parents=True)
    print(f"Output {out}", flush=True)
    meta = run_metadata(stamp)
    commands = workers(out, meta)
    meta.update(settings=vars(args), workers=commands, players=PLAYERS, probe=PROBE, warmups=WARMUPS, samples=SAMPLES)
    (out / "metadata.json").write_text(json.dumps(meta, indent=2), encoding="utf-8")
    processes = []
    for actors in (1, 8):
        expected = oracle(actors, args.seed)
        for name, argv in commands.items():
            run_one(out, f"check-{actors}-{name}", argv, actors, PROBE, args.seed, expected,
                    observe=name in ("vm", "fixed", "jit", "issued", "host"))
        print(f"Verified actor count {actors} with {PLAYERS} players each", flush=True)
        if args.check:
            continue
        engines = [name for name in commands if name != "vm"]
        reference = None
        for run in range(args.runs):
            for name in (engines if run % 2 == 0 else reversed(engines)):
                values, times = run_one(out, f"run-{actors}-{run}-{name}", commands[name], actors,
                                        1 + WARMUPS + SAMPLES, args.seed, reference)
                if reference is None:
                    require(values[:PROBE] == expected[:PROBE], "full run diverged from probe")
                    reference = values
                metrics = summarize(times, actors)
                processes.append(dict(actors=actors, run=run, engine=name, **metrics))
                print(actors, run, name, metrics, flush=True)
    if processes:
        (out / "processes.json").write_text(json.dumps(processes, indent=2), encoding="utf-8")


if __name__ == "__main__":
    main()
