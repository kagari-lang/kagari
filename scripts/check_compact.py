"""Run bounded Compact model checks or resume a stream of seed ranges."""

import argparse
from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys
import tempfile
import time
import zipfile

ROOT = Path(__file__).resolve().parents[1]
OUTPUT = ROOT / "target/compact-checks"
FEATURES = "source,stdlib,jit-entry-counts"
TEST = "producer::generated::compact_cases"
BUILD = [
    "cargo", "test", "--locked", "-p", "kagari", "--no-default-features",
    "--features", FEATURES, "--test", "compact_composition", "--no-run",
    "--message-format=json-render-diagnostics",
]


def snapshot():
    def git(*args):
        return subprocess.check_output(["git", *args], cwd=ROOT)

    head = git("rev-parse", "HEAD").decode().strip()
    files = {"tracked.patch": git("diff", "--binary", "--no-ext-diff", "--no-textconv", head)}
    untracked = git("ls-files", "--others", "--exclude-standard", "-z", "--",
                    "crates", "scripts", "docs", "examples", "Cargo.lock")
    for name in sorted(filter(None, untracked.split(b"\0"))):
        path = ROOT / os.fsdecode(name)
        if path.is_symlink():
            raise SystemExit(f"Cannot snapshot an untracked symlink: {path}")
        files["untracked/" + os.fsdecode(name)] = path.read_bytes()
    digest = hashlib.sha256()
    for name, data in files.items():
        digest.update(name.encode() + b"\0" + hashlib.sha256(data).digest())
    return {"head": head, "changes": digest.hexdigest()}, files


def build(directory):
    source, files = snapshot()
    messages = subprocess.check_output(BUILD, cwd=ROOT, text=True)
    binary, = [
        Path(msg["executable"]) for msg in map(json.loads, messages.splitlines())
        if msg["reason"] == "compiler-artifact" and msg["target"]["name"] == "compact_composition"
        and msg["executable"]
    ]
    executable = directory / binary.name
    shutil.copy2(binary, executable)
    if snapshot()[0] != source:
        raise SystemExit("Sources changed during build. Retry on a stable checkout.")
    identity = dict(source, platform=platform.platform(), rustc=subprocess.check_output(
        ["rustc", "-Vv"], cwd=ROOT, text=True).strip(), build=BUILD,
        binary=hashlib.sha256(executable.read_bytes()).hexdigest())
    return executable, identity, files


@contextmanager
def writer(directory):
    # OS locks are released even when a long run is killed.
    directory.mkdir(parents=True, exist_ok=True)
    with (directory / "writer.lock").open("a+b") as handle:
        if os.name == "nt":
            import msvcrt
            msvcrt.locking(handle.fileno(), msvcrt.LK_NBLCK, 1)
        else:
            import fcntl
            fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
        yield


def write_json(path, data):
    tmp = path.with_suffix(".tmp")
    tmp.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")
    tmp.replace(path)


def checkpoint(path, build_id, seed):
    if path.exists():
        state = json.loads(path.read_text(encoding="utf-8"))
        if state["build"] != build_id or seed is not None and seed != state["start"]:
            raise SystemExit("Build or initial seed changed. Use a new --name for this stream.")
        return state
    start = 8 if seed is None else seed
    state = dict(build=build_id, start=start, next=start)
    write_json(path, state)
    return state


def run(executable, first, count, directory=None, replay=None):
    env = {k: v for k, v in os.environ.items() if not k.startswith("KAGARI_COMPACT_")}
    env.update(KAGARI_COMPACT_SEED=str(first), KAGARI_COMPACT_COUNT=str(count))
    if directory:
        env["KAGARI_COMPACT_OUTPUT"] = str(directory)
    if replay:
        env["KAGARI_COMPACT_CASE"] = str(replay)
    try:
        result = subprocess.run(
            [executable, "--exact", TEST, "--nocapture"], cwd=ROOT, env=env,
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=60 + count,
        )
    except subprocess.TimeoutExpired as error:
        return (error.stdout or b"").decode(errors="replace") + "\nBatch timed out\n"
    log = result.stdout.decode(errors="replace")
    if result.returncode or log.splitlines().count(f"KAGARI-COMPACT {first} {count}") != 1:
        return log + f"\nIncomplete batch, exit {result.returncode}\n"
    return None


def signature(log):
    if not log:
        return None
    last = log.rsplit("KAGARI-CASE ", 1)[-1]
    site = re.search(r"panicked at ([^\n]+:\d+:\d+):", last)
    checks = re.findall(r"KAGARI-CHECK (.+)", last)
    if site and checks:
        route = checks[-1].split(" expected=")[0].split(" version=")[0]
        return site[1], route


def reduce_case(executable, failure, log):
    key = signature(log)
    original = failure / "input.json"
    if not key or not original.exists():
        return
    case = json.loads(original.read_text(encoding="utf-8"))
    seed = case["seed"]
    reproduced = run(executable, seed, 1, replay=original)
    (failure / "recheck.log").write_text(reproduced or "Passed on replay\n", encoding="utf-8")
    if signature(reproduced) != key:
        return
    # The generators bound this single deletion pass to at most 16 trials.
    steps = case["steps"]
    with tempfile.TemporaryDirectory(dir=failure) as tmp:
        trial = Path(tmp) / "trial.json"
        for i in reversed(range(len(steps))):
            candidate = steps[:i] + steps[i + 1:]
            write_json(trial, dict(case, steps=candidate))
            if signature(run(executable, seed, 1, replay=trial)) == key:
                steps = candidate
                write_json(failure / "reduced.json", dict(case, steps=steps))


def batch(executable, identity, files, first, count, replay=None):
    if first < 0 or first + count > 2**64:
        raise SystemExit("Seed range outside u64")
    start = time.monotonic()
    with tempfile.TemporaryDirectory(dir=OUTPUT) as tmp:
        work = Path(tmp)
        log = run(executable, first, count, work, replay)
        if log is not None:
            failure = Path(tempfile.mkdtemp(prefix="failure-", dir=OUTPUT))
            if (work / "current").exists():
                shutil.copytree(work / "current", failure, dirs_exist_ok=True)
            (failure / "run.log").write_text(log, encoding="utf-8")
            print(log[-2000:], f"\nFailure saved in {failure}", file=sys.stderr)
            shutil.copy2(executable, failure / executable.name)
            with zipfile.ZipFile(failure / "changes.zip", "w", zipfile.ZIP_DEFLATED) as archive:
                for name, data in files.items():
                    archive.writestr(name, data)
            command = ["uv", "run", "python", "scripts/check_compact.py", "replay",
                       str((failure / "input.json").relative_to(ROOT))]
            if not (failure / "input.json").exists():
                command[4:] = ["quick", "--seed", str(first), "--count", str(count)]
            write_json(failure / "build.json", dict(identity, first=first, count=count, replay=command))
            reduce_case(executable, failure, log)
            raise SystemExit(1)
    print(f"Passed seeds [{first}, {first + count}) in {time.monotonic() - start:.3f}s", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="mode", required=True)
    quick = commands.add_parser("quick")
    quick.add_argument("--seed", type=int, default=0)
    quick.add_argument("--count", type=int, default=8)
    soak = commands.add_parser("soak")
    soak.add_argument("--name", default="soak")
    soak.add_argument("--seed", type=int)
    soak.add_argument("--count", type=int, default=64, help="Seeds per batch")
    soak.add_argument("--batches", type=int, help="Stop after this many additional batches")
    commands.add_parser("replay").add_argument("case", type=Path)
    args = parser.parse_args()
    if args.mode != "replay" and not 1 <= args.count <= 256:
        parser.error("--count must be between 1 and 256")
    if args.mode != "replay" and args.seed is not None and not 0 <= args.seed < 2**64:
        parser.error("--seed must be an unsigned 64-bit integer")
    if args.mode == "soak":
        if not re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9_-]*", args.name):
            parser.error("Invalid stream name")
        if args.batches is not None and args.batches < 1:
            parser.error("--batches must be positive")
    OUTPUT.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=OUTPUT) as tmp:
        built = build(Path(tmp))
        if args.mode == "replay":
            case = args.case.resolve()
            seed = json.loads(case.read_text(encoding="utf-8"))["seed"]
            batch(*built, seed, 1, case)
        elif args.mode == "quick":
            batch(*built, args.seed, args.count)
        else:
            path = OUTPUT / args.name / "state.json"
            with writer(path.parent):
                state = checkpoint(path, built[1], args.seed)
                done = 0
                while args.batches is None or done < args.batches:
                    batch(*built, state["next"], args.count)
                    state["next"] += args.count
                    write_json(path, state)
                    done += 1


if __name__ == "__main__":
    try:
        main()
    except KeyboardInterrupt:
        sys.exit(130)
