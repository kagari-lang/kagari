"""Run one or more serial scale-04 cases. Repeat the same command to resume."""

import argparse
from contextlib import contextmanager
import os
from pathlib import Path
import re
import shlex
import signal
import sys
import time

from scale04_build import Build, JIT, KG, KGC, VM
from scale04_cases import PROBES, matrix
from scale04_journal import Journal, environment, fingerprint, health


@contextmanager
def exclusive():
    path = Path("target/scale04")
    path.mkdir(parents=True, exist_ok=True)
    with (path / ".running").open("a+b") as lock:
        if os.name == "posix":
            import fcntl
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        else:
            import msvcrt
            lock.seek(0)
            msvcrt.locking(lock.fileno(), msvcrt.LK_NBLCK, 1)
        yield path


def interrupt(*_):
    raise KeyboardInterrupt


def restriction(journal, row):
    case = row["case"]
    if case["size"] in PROBES:
        for earlier in ("1m", *PROBES[:PROBES.index(case["size"])]):
            if not any(r["case"]["size"] == earlier and r["case"]["mode"] == "clean"
                       and r["case"]["layout"] == case["layout"] and r["status"] == "passed"
                       for r in journal.latest.values()):
                return f"no validated {earlier} build for this route"
    # Experiment admission only. Sample again before deferring for pressure.
    before = row["before"]
    if before["free"] < 4 * 1024**3:
        return "less than 4 GiB scratch space remains"
    if before.get("level") in ("2", "4"):
        time.sleep(10)
        if health().get("level") in ("2", "4"):
            return "sustained macOS memory pressure"
    if before.get("power") and "AC Power" not in before["power"]:
        return "AC power disconnected"
    return None


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run_id")
    parser.add_argument("--size", nargs="+", help="4 (diamond), 5k, 100k, 250k, 500k, 1m")
    parser.add_argument("--case", help="regex on the case ID")
    parser.add_argument("--jit", action="store_true", help="include preflighted native controls")
    parser.add_argument("--capacity", action="store_true", help="enable larger sizing probes")
    parser.add_argument("--list", action="store_true")
    args = parser.parse_args()
    if not re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9_-]*", args.run_id):
        parser.error("use a single run name")
    cpus = (os.process_cpu_count() if hasattr(os, "process_cpu_count") else os.cpu_count()) or 1
    cases = matrix(cpus, args.jit)
    selected = [name for name, c in cases.items()
                if (not args.size or c["size"] in args.size)
                and (not args.case or re.search(args.case, name))
                and (args.capacity or c["phase"] != "capacity")]
    if not selected:
        parser.error("no matching cases")
    if args.list:
        print(*selected, sep="\n")
        return
    signal.signal(signal.SIGTERM, interrupt)
    with exclusive() as directory:
        env = environment([KG, KGC, VM] + ([JIT] if args.jit else []),
                          dict(jit=args.jit, cpus=cpus, features="CLI default, worker stdlib",
                               providers="Core Alloc collections math json random debug io",
                               profile="release / dev", seed=42, execution_seed=1234567))
        root = (directory / args.run_id / fingerprint(env)[:16]).resolve()
        print(root, flush=True)
        journal = Journal(root, env, cases, "uv run python " + shlex.join(sys.argv))
        def run(row):
            reason = restriction(journal, row)
            if reason:
                row.update(status="resource_blocked", reason=reason)
                return
            Build(journal, row).run()

        for name in selected:
            journal.attempt(name, run)
        if any(journal.latest[k]["status"] != "passed" for k in selected):
            raise SystemExit(1)


if __name__ == "__main__":
    main()
