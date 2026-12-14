"""Sample warmed interpreter execution on macOS, outside throughput measurements."""
from __future__ import annotations

import argparse
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import platform
import subprocess
import threading
import time

from environment import command, machine
from matched import profile_args, profile_worker
from results import ORIGINAL

ROOT = Path(__file__).resolve().parents[2]
WORKLOADS = tuple(name for name in ORIGINAL if name != "entry")


def sample(name: str, executable: Path, output: Path, worker_args: list[str], *, require_counts: bool) -> None:
    directory = output / name
    directory.mkdir()
    with (directory / "stderr.log").open("w") as errors, \
            (directory / "execution.log").open("w") as execution:
        process = subprocess.Popen(
            [str(executable), *worker_args],
            cwd=ROOT, stdout=subprocess.PIPE, stderr=errors, text=True, bufsize=1,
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
    counts = "instruction counts present" if counted else "no instruction counts emitted"
    print(f"{name}: sampled execution; {counts}", flush=True)


def main(argv: list[str] | None = None) -> None:
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    args = profile_args(parser, argv, ROOT, defaults=WORKLOADS)
    if platform.system() != "Darwin":
        parser.error("requires macOS /usr/bin/sample")
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    output = ROOT / "target/bench/profiles" / f"macos-{stamp}"
    output.mkdir(parents=True)
    print(f"Output: {output}", flush=True)
    start = time.perf_counter()
    with (output / "build.log").open("w") as log:
        subprocess.run(
            ["cargo", "build", "--release", "--locked", "-p", "kagari-bench"],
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
        "features": "kagari source,jit,stdlib; mlua lua54,vendored; only interpreter executed",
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
               require_counts=not (args.awfy or args.micro_ops))


if __name__ == "__main__":
    main()
