"""Ordered process matrix for implementation roadmap 04. Each row owns a fresh scratch tree."""

from mega_scale import parse_size
from scale04_inputs import EDITS, FACTORS

LAYOUTS = ("single", "split", "pairs")
MAIN = ("100k", "250k", "500k", "1m")
PRIORITY = ("100k", "500k")
PROBES = ("2m", "5m", "10m")
SMALL = "5k"


def matrix(cpus, jit):
    cases = {}

    def add(size, layout, edit="base", mode="clean", *, jobs=1, trace=False,
            repeat=0, factor="base", roots=2, phase="D"):
        group = f"{size}-{layout}-{mode}-{edit}-j{jobs}-{factor}-r{roots}"
        if trace:
            group += "-obs"
        key = f"{group}-{repeat}"
        cases.setdefault(key, dict(group=group, size=size, lines=parse_size(size), layout=layout,
                                   mode=mode, edit=edit, factor=factor, jobs=jobs, trace=trace,
                                   repeat=repeat, roots=roots, phase=phase))

    def compare(size, layout, edits, repeat=0, trace=False):
        add(size, layout, repeat=repeat, trace=trace)
        if layout == "pairs":
            for mode in ("prebuilt", "delivery"):
                add(size, layout, mode=mode, repeat=repeat, trace=trace)
        for edit in edits:
            modes = ["forced", "warm"]
            if repeat % 2:
                modes.reverse()
            for mode in modes:
                add(size, layout, edit, mode, repeat=repeat, trace=trace,
                    phase="C" if layout == "single" else "D")

    def coverage(size):
        for trace in (False, True):
            add(size, "single", trace=trace)
            for mode in ("check", "kbc"):
                add(size, "single", mode=mode, trace=trace, roots=1, phase="B")
            for layout in LAYOUTS:
                compare(size, layout, ("base", *EDITS), trace=trace)
            if not trace:
                for n in range(2, 6):
                    add(size, "single", f"patch{n}", "forced", roots=1, phase="C")
            if jit:
                add(size, "single", mode="jitload", trace=trace, roots=1, phase="B")
            for mode in ("resident", "combined", "jit"):
                if mode != "jit" or jit:
                    add(size, "single", mode=mode, trace=trace, roots=1, phase="C")

    for trace in (False, True):
        for repeat in range(3 if not trace else 1):
            for edit in ("base", "leaf", "signature", "specialization"):
                for mode in (["clean"] if edit == "base" else []) + (
                        ["warm", "forced"] if repeat % 2 else ["forced", "warm"]):
                    add("4", "diamond", edit, mode, jobs=2, trace=trace, repeat=repeat,
                        roots=1, phase="A")
    coverage(SMALL)
    for size in MAIN:
        coverage(size)
    jobs = sorted({j for j in (1, 2, 4, 8, 16, 24, cpus) if j <= cpus})
    for size in PRIORITY:
        for trace in (False, True):
            for j in jobs:
                add(size, "split", jobs=j, trace=trace, roots=1, phase="E")
        for factor in FACTORS:
            for variant in (factor, factor + "2"):
                add(size, "split", factor=variant, trace=True, roots=1, phase="F")
                if factor in ("depth", "fanout"):
                    add(size, "pairs", factor=variant, trace=True, phase="F")
        # Two-root base uses exactly these two independent invocations.
        add(size, "split", trace=True, roots=2, phase="F")
    for repeat in (1, 2):
        for size in PRIORITY:
            for j in (jobs[::-1] if repeat == 1 else jobs):
                add(size, "split", jobs=j, roots=1, repeat=repeat, phase="E")
            for layout in (LAYOUTS[::-1] if repeat == 1 else LAYOUTS):
                compare(size, layout, ("base", "leaf", "private"), repeat)
            add(size, "single", repeat=repeat, trace=True)
    for size in PROBES:
        for layout in LAYOUTS:
            add(size, layout, phase="capacity")
    return cases
