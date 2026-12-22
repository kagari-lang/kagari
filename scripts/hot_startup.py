"""Reproduce H0/H7 from the repository root with uv run python scripts/hot_startup.py."""

import argparse
import ctypes
import json
import os
from pathlib import Path
import random
from statistics import median
import subprocess
import sys
import time

ROOT = Path("target/h0-startup")
EXE = Path("target/release/examples/hot_startup" + (".exe" if os.name == "nt" else ""))


def function_graph(count: int, last: int = 22) -> str:
    """Flat callable graph shared by the startup, edit and retention controls."""
    high = f"f{count - 1:06}"
    bodies = "".join(
        f"pub fn f{i:06}() -> i32 {{ {20 if i == 0 else last if i == count - 1 else 22} }}\n"
        for i in range(count)
    )
    return bodies + f"""pub fn low() -> i32 {{ f000000() }}
pub fn high() -> i32 {{ {high}() }}
pub fn main() -> i32 {{ low() + high() }}
"""


def functions(count: int, last: int = 22) -> str:
    """P2b-S flat edit control. The saved closure calls an ordinary slot."""
    high = f"f{count - 1:06}"
    return function_graph(count, last) + f"""static var VISITS: i32 = 0;
static val SAVED: fn() -> i32 = || {high}();
pub fn read_visits() -> i32 {{ VISITS }}
pub fn visit() -> i32 {{ VISITS += 1; SAVED() }}
"""


def million_lines(directory: Path):
    modules = [f"m{i:02}" for i in range(20)]
    root = "".join(f"mod {module};\n" for module in modules)
    root += """pub fn low() -> i32 { m00::f0000() }
pub fn high() -> i32 { m19::f1999() }
pub fn main() -> i32 { low() + high() }
"""
    (directory / "main.kgr").write_text(root, encoding="utf8", newline="\n")
    per_body, extra = divmod(1_000_000 - root.count("\n"), 2000)
    for j, module in enumerate(modules):
        with (directory / f"{module}.kgr").open("w", encoding="utf8", newline="\n") as f:
            for i in range(j, 2000, 20):
                additions = per_body + (i < extra) - 4
                initial = (20 if i == 0 else 22) - additions
                f.write(f"pub fn f{i:04}() -> i32 {{\n    var x = {initial};\n")
                f.write("    x = x + 1;\n" * additions)
                f.write("    x\n}\n")


def prepare(case):
    directory = ROOT / case
    directory.mkdir(parents=True, exist_ok=True)
    source = directory / "main.kgr"
    if case == "functions":
        source.write_text(functions(100_000), encoding="utf8", newline="\n")
    else:
        million_lines(directory)
    sizes = [p.read_bytes() for p in directory.glob("*.kgr")]
    lines = sum(data.count(b"\n") for data in sizes)
    assert lines == (100_007 if case == "functions" else 1_000_000)
    print(case, len(sizes), "files", lines, "lines", sum(map(len, sizes)), "bytes", flush=True)
    subprocess.run([EXE, "prepare", source.resolve(), ROOT / f"{case}.kapp"], check=True)


def finish(child):
    """Get the OS high-water mark for just this child, including steady calls."""
    if os.name == "nt":
        child.wait()
        # PROCESS_MEMORY_COUNTERS consists of two DWORDs then eight SIZE_Ts.
        counters = (ctypes.c_size_t * (8 + 8 // ctypes.sizeof(ctypes.c_size_t)))()
        size = ctypes.sizeof(counters)
        counters[0] = size
        if not ctypes.windll.kernel32.K32GetProcessMemoryInfo(
            ctypes.c_void_p(int(child._handle)), ctypes.byref(counters), size
        ):
            raise ctypes.WinError()
        # GetProcessTimes reports process-wide kernel and user CPU in
        # 100 ns ticks. The handle remains valid after wait on Windows.
        times = (ctypes.c_uint64 * 4)()
        if not ctypes.windll.kernel32.GetProcessTimes(
            ctypes.c_void_p(int(child._handle)),
            *(ctypes.byref(times, i * ctypes.sizeof(ctypes.c_uint64)) for i in range(4))
        ):
            raise ctypes.WinError()
        child.cpu_ns = (times[2] + times[3]) * 100
        return counters[-8]
    _, status, usage = os.wait4(child.pid, 0)
    child.returncode = os.waitstatus_to_exitcode(status)
    child.cpu_ns = round((usage.ru_utime + usage.ru_stime) * 1e9)
    return usage.ru_maxrss * (1 if sys.platform == "darwin" else 1024)


def run(case, mode, exe=None):
    path = ROOT / f"{case}.kapp"
    path.read_bytes()  # Warm file cache, unchanged for every launch.
    start = time.perf_counter_ns()
    with subprocess.Popen([exe or EXE, mode, path], stdout=subprocess.PIPE, text=True) as child:
        marker = child.stdout.readline()
        launch = time.perf_counter_ns() - start
        output = child.stdout.read()
        peak = finish(child)
        if child.returncode or marker.strip() != "42":
            raise RuntimeError(f"{case} {mode} failed: {child.returncode}, {marker} {output}")
    return dict(case=case, mode=mode, launch_ns=launch, peak_bytes=peak, **json.loads(output))


def paired_summary(base, candidate):
    ratios = [b / a for a, b in zip(base, candidate, strict=True)]
    rng = random.Random(71)
    distribution = sorted(median(rng.choices(ratios, k=len(ratios))) for _ in range(5000))
    return dict(base=median(base), candidate=median(candidate), ratio=median(ratios),
                range=[min(ratios), max(ratios)], ci95=[distribution[124], distribution[4874]])


def compare(case, mode, binaries, runs):
    """Rotate the first process and reverse each complete rotation."""
    for exe in binaries:
        run(case, mode, exe)
    rows = [[] for _ in binaries]
    for block in range(runs):
        cycle, offset = divmod(block, len(binaries))
        order = list(range(len(binaries)))
        order = order[offset:] + order[:offset]
        if cycle % 2:
            order.reverse()
        for i in order:
            result = run(case, mode, binaries[i])
            print(json.dumps(dict(block=block, exe=str(binaries[i]), **result)), flush=True)
            rows[i].append({key: result[key] for key in ("launch_ns", "verify_ns", "link_ns", "peak_bytes")}
                           | dict(single_ns=result["steady_ns"][0], four_ns=result["steady_ns"][1]))
    for i, base in enumerate(rows[:-1]):
        summary = {
            key: paired_summary([r[key] for r in base], [r[key] for r in rows[-1]])
            for key in base[0]
        }
        print(json.dumps(dict(case=case, mode=mode, baseline=str(binaries[i]),
                              candidate=str(binaries[-1]), pairs=runs, summary=summary)), flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--runs", type=int)
    parser.add_argument("--reuse", action="store_true", help="reuse prepared KAPP files")
    parser.add_argument("--prepare-only", action="store_true")
    parser.add_argument("--compare", nargs="+", type=Path, metavar="EXE",
                        help="use prepared inputs and prebuilt executables, candidate last")
    cases = ["functions", "lines"]
    modes = ["vm", "eager", "tiered", "gate"]
    parser.add_argument("--cases", nargs="+", default=cases, choices=cases)
    parser.add_argument("--modes", nargs="+", default=modes, choices=modes)
    args = parser.parse_args()
    if args.runs is None:
        args.runs = 12 if args.compare else 3
    if args.compare:
        if len(args.compare) < 2 or args.runs < 8 or args.prepare_only:
            parser.error("comparison requires at least two binaries and eight runs")
        if all(mode == "gate" for mode in args.modes):
            parser.error("the gated control is separate from timing")
        for case in args.cases:
            for mode in args.modes:
                if mode != "gate":
                    compare(case, mode, args.compare, args.runs)
        return
    subprocess.run(
        ["cargo", "build", "--release", "-p", "kagari", "--features",
         "jit-entry-counts", "--example", "hot_startup"],
        check=True,
    )
    if not args.reuse:
        for case in args.cases:
            prepare(case)
    if not args.prepare_only:
        for iteration in range(args.runs):
            for case in args.cases:
                for mode in args.modes:
                    if mode != "gate" or iteration == 0:
                        print(json.dumps(run(case, mode)), flush=True)


if __name__ == "__main__":
    main()
