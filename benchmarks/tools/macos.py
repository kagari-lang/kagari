"""Sample warmed Kagari execution on macOS, outside throughput measurements."""
from __future__ import annotations

import argparse
from bisect import bisect_right
from collections import Counter
import csv
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import subprocess
import threading
import time

from environment import command, machine
from matched import profile_args, profile_worker
from results import ORIGINAL

ROOT = Path(__file__).resolve().parents[2]
WORKLOADS = tuple(name for name in ORIGINAL if name != "entry")


def jit_leaves(directory: Path, pid: int) -> None:
    """Attribute exclusive samples on the one AWFY execution thread to this image."""
    maps = list((directory / "jit").glob(f"image-{pid}-*/perf.map"))
    if len(maps) != 1:
        raise ValueError("expected one current-process JIT image")
    ranges = []
    for row in maps[0].read_text().splitlines():
        begin, length, name = row.split()
        start, size = int(begin, 16), int(length, 16)
        if not re.fullmatch(r"funcid\d+", name) or size <= 0 or (
                maps[0].parent / f"{name}.bin").stat().st_size != size:
            raise ValueError(f"invalid finalized range {row}")
        ranges.append((start, start + size, name))
    ranges.sort()
    if any(a[1] > b[0] for a, b in zip(ranges, ranges[1:])):
        raise ValueError("overlapping JIT ranges")
    starts = [r[0] for r in ranges]
    trace = (directory / "sample.txt").read_text()
    if f"(pid {pid})" not in trace.splitlines()[0]:
        raise ValueError("sample and image belong to different processes")
    _, marker, body = trace.partition("Call graph:\n")
    graph, end, _ = body.partition("Total number")
    if not marker or not end:
        raise ValueError("incomplete sample call graph")
    threads = []
    stack = []
    outside = ("outside", "")
    for line in graph.splitlines():
        if not line.strip():
            continue
        match = re.fullmatch(r"(\D*?)(\d+) (.+)", line)
        if not match:
            raise ValueError(f"unrecognized sample line {line}")
        depth, count, label = len(match[1]), int(match[2]), match[3]
        while stack and stack[-1][0] >= depth:
            stack.pop()
        if label.startswith("Thread_"):
            threads.append((count, Counter()))
        elif not stack:
            raise ValueError("sample frame without a parent")
        else:
            # A parent count includes its immediate children, even in recursion.
            threads[-1][1][stack[-1][1]] -= count
        key = outside
        if address := re.search(r"\[(0x[0-9a-fA-F]+)\]", label):
            pc = int(address[1], 16)
            i = bisect_right(starts, pc) - 1
            if i >= 0 and pc < ranges[i][1]:
                key = (ranges[i][2], pc - starts[i])
        threads[-1][1][key] += count
        stack.append((depth, key))
    workers = [(n, counts) for n, counts in threads if len(counts) > 1]
    if len(workers) != 1:
        raise ValueError("expected a single thread with JIT frames")
    total, leaves = workers[0]
    if leaves.total() != total or min(leaves.values()) < 0:
        raise ValueError("inconsistent worker stack weights")
    with (directory / "jit-leaves.csv").open("w", newline="") as stream:
        writer = csv.writer(stream)
        writer.writerow(("function", "offset_bytes", "samples"))
        writer.writerows((*key, count) for key, count in leaves.most_common() if count)


def sample(name: str, executable: Path, output: Path, worker_args: list[str], *,
           require_counts: bool, jit: bool = False) -> None:
    directory = output / name
    directory.mkdir()
    with (directory / "stderr.log").open("w") as errors, \
            (directory / "execution.log").open("w") as execution:
        process = subprocess.Popen(
            [str(executable), *worker_args],
            cwd=ROOT, stdout=subprocess.PIPE, stderr=errors, text=True, bufsize=1,
            env={**os.environ, "KAGARI_JIT_DUMP": str(directory / "jit")} if jit else None,
        )
        lines: list[str] = []
        finished = threading.Event()
        reader = None
        try:
            for line in process.stdout:
                execution.write(line)
                lines.append(line)
                if line.startswith("PROFILE_READY,"):
                    break
            else:
                raise RuntimeError(f"{name}: missing sampling window")

            def drain() -> None:
                for line in process.stdout:
                    execution.write(line)
                    lines.append(line)
                    if line.startswith("PROFILE_DONE,"):
                        finished.set()

            reader = threading.Thread(target=drain)
            reader.start()
            with (directory / "sampler.log").open("w") as log:
                subprocess.run(
                    ["/usr/bin/sample", str(process.pid), "5", "1", "-file",
                     str(directory / "sample.txt")],
                    stdout=log, stderr=subprocess.STDOUT, check=True, timeout=30,
                )
            overlapped_counting = finished.is_set()
            code = process.wait(timeout=60)
            reader.join()
            if code or not finished.is_set():
                raise RuntimeError(f"{name}: incomplete profile (exit {code})")
            if overlapped_counting:
                raise RuntimeError(f"{name}: sampler may overlap the instruction-counting pass")
            counted = any(line.startswith("INSTRUCTION_TOTAL,") for line in lines)
            if require_counts and not counted:
                raise RuntimeError(f"{name}: missing instruction counts")
        finally:
            if process.poll() is None:
                process.kill()
                process.wait()
            if reader is not None:
                reader.join()
            process.stdout.close()
    if jit:
        jit_leaves(directory, process.pid)
    counts = "instruction counts present" if counted else "no instruction counts emitted"
    print(f"{name}: sampled execution; {counts}", flush=True)


def main(argv: list[str] | None = None) -> None:
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--jit", action="store_true", help="attribute a full AWFY JIT run by code range")
    args = profile_args(parser, argv, ROOT, defaults=WORKLOADS)
    if args.jit and not args.awfy:
        parser.error("--jit requires awfy --only NAME")
    if platform.system() != "Darwin":
        parser.error("requires macOS /usr/bin/sample")
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    output = ROOT / "target/bench/profiles" / f"macos-{stamp}"
    output.mkdir(parents=True)
    print(f"Output: {output}", flush=True)
    start = time.perf_counter()
    features = ["--features", "jit-dump"] if args.jit else []
    with (output / "build.log").open("w") as log:
        subprocess.run(
            ["cargo", "build", "--release", "--locked", "-p", "kagari-bench", *features],
            cwd=ROOT, stdout=log, stderr=subprocess.STDOUT, check=True,
        )
    build_seconds = time.perf_counter() - start
    executable = ROOT / "target/release/kagari-bench"
    metadata = {
        "timestamp_utc": stamp, "revision": command("git", "rev-parse", "HEAD"),
        "git_status": command("git", "status", "--short"), "machine": machine(),
        "rustc": command("rustc", "-Vv"), "cargo": command("cargo", "-V"),
        "build_wall_seconds": build_seconds,
        "profile": "workspace release; default parallelism and target; no debug override",
        "features": "kagari source,jit,stdlib; mlua lua54,vendored; "
                    + ("jit-dump" if args.jit else "only interpreter executed"),
        "sampling": "sample PID 5 1; all threads; ten-second execution window",
        "kagari_warmups": 6 if args.source_forms else 3,
        "limitations": "wall-clock stack samples, not CPU counters; optimized inline attribution is incomplete",
        "binary_sha256": hashlib.sha256(executable.read_bytes()).hexdigest(),
        "driver_sha256": hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
        "suite": "awfy" if args.awfy else "matched", "overflow_checks": args.overflow_checks,
        "workloads": args.workloads, "source_forms": args.source_forms, "micro_ops": args.micro_ops,
        "environment": {key: os.environ[key] for key in (
            "CARGO_BUILD_JOBS", "CARGO_TARGET_DIR", "RUSTFLAGS", "CFLAGS", "CC"
        ) if key in os.environ},
        "lock_sha256": hashlib.sha256((ROOT / "Cargo.lock").read_bytes()).hexdigest(),
        "source_sha256": {
            path.relative_to(ROOT).as_posix(): hashlib.sha256(path.read_bytes()).hexdigest()
            for path in sorted((ROOT / "benchmarks").rglob("*"))
            if path.is_file() and path.suffix in {".rs", ".kgr", ".lua", ".toml", ".csv"}
        },
    }
    (output / "metadata.json").write_text(json.dumps(metadata, indent=2))
    for name in args.workloads:
        sample(name, executable, output, profile_worker(args, name),
               require_counts=not (args.awfy or args.micro_ops), jit=args.jit)


if __name__ == "__main__":
    main()
