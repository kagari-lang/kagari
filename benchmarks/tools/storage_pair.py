"""Pair frozen storage examples in seven serial rounds (A/B or same-binary B/B)."""
import argparse
from collections import defaultdict
import csv
from datetime import datetime, timezone
from fractions import Fraction
from itertools import product
import json
from pathlib import Path
from statistics import median
import subprocess
import sys

from environment import machine
from jit_pair import digest

ROUNDS = range(1, 8)
LIMIT = Fraction(21, 20)
CANCELLATION = {"off": "false", "on": "true"}


def grid(*axes):
    return set(product(*(axis.split() for axis in axes)))


# Check the population independently: both binaries can omit the same workload.
BACKENDS = "vm jit"
WORKLOADS = {
    "storage_baseline": grid(BACKENDS, "absent unused revoked",
                             "scalar fixed growing mapping repeated product2 product3 product4 product16 product17"),
    "sequence_reserve": grid(BACKENDS, "copied", "1024 4096"),
    "vec_compaction": grid(BACKENDS, "build", "control") | grid(BACKENDS, "retain dedup", "all one dense"),
    "vec_sort": grid(BACKENDS, "sort sort_by sort_by_key", "2 8 16 17 256", "sorted reverse duplicates"),
    "hash_layout": (grid(BACKENDS, "collision stride128", "64") |
                    grid(BACKENDS, "scalar_insert scalar_lookup mixed_insert mixed_lookup tombstones singleton "
                                   "dense_scan sparse_scan set_insert set_lookup array", "192")),
    "collection_start": (
        grid(BACKENDS, "map_from_entries set_from", "0 1 6 7 192") |
        grid(BACKENDS, "map_from_entries_same map_from_entries_few set_from_same set_from_few", "192") |
        grid(BACKENDS, "vec_push deque_push_front deque_push_back", "0 1 2 3 4 5 192") |
        grid(BACKENDS, "vec_push_reserved deque_push_front_reserved deque_push_back_reserved", "192")),
    "product_access": grid("stripped", "vm jit general", "2 3 4 16 17", "read write", "1000"),
    "tree_fanout": grid(BACKENDS, "insert erase hits misses short full", "1024"),
    "domain_values": grid(BACKENDS, "vec3 vec4 quat mat3 mat4", "1025"),
}
SPATIAL = grid(BACKENDS, "build_columns build_grid scan columns grid", "0 1 1000000")


def batch_medians(path, policy, workloads, calls):
    samples = defaultdict(list)
    with path.open(encoding="utf-8", newline="") as stream:
        reader = csv.reader(stream, strict=True)
        for row in reader:
            if not row or row[0] != "batch":
                continue
            key = tuple(row[2:-3])
            if key not in workloads or row[1] != CANCELLATION[policy]:
                raise ValueError(f"{path}:{reader.line_num}: unexpected batch: {row}")
            count, wall, cpu = row[-3:]
            if not all(s.isascii() and s.isdecimal() for s in (count, wall, cpu or "0")):
                raise ValueError(f"{path}:{reader.line_num}: invalid batch numbers: {row}")
            count, wall = int(count), int(wall)
            if not count or not wall or calls.setdefault(key, count) != count:
                raise ValueError(f"{path}:{reader.line_num}: zero or inconsistent batch: {row}")
            samples[key].append(wall)
    for key in workloads:
        if len(samples[key]) != 11:
            raise ValueError(f"{path}: {key}: expected 11 batches, got {len(samples[key])}")
    return {key: median(values) for key, values in samples.items()}


def paired_rows(records, policies, workloads):
    remaining = set(product(ROUNDS, policies, "AB"))
    times, calls = {}, {}
    for number, policy, arm, path in records:
        slot = number, policy, arm
        if slot not in remaining:
            raise ValueError(f"unexpected or duplicate process: {slot}")
        remaining.remove(slot)
        times[slot] = batch_medians(path, policy, workloads, calls)
        # Median dictionaries preserve the first batch occurrence of each key.
        other = times.get((number, policy, "B" if arm == "A" else "A"))
        if other is not None and tuple(other) != tuple(times[slot]):
            raise ValueError(f"{path}: A/B workload order differs in round {number} ({policy})")
    if remaining:
        raise ValueError(f"missing processes: {sorted(remaining)}")

    rows = []
    for policy, key in product(policies, sorted(workloads)):
        a, b = [[times[i, policy, arm][key] for i in ROUNDS] for arm in "AB"]
        # Calls match, so they cancel before division. Never round to worker 'time' rows.
        ratios = [Fraction(y, x) for x, y in zip(a, b, strict=True)]
        ratio = median(ratios)
        rows.append([policy, "/".join(key), calls[key], median(a) / calls[key], median(b) / calls[key],
                     float(ratio), float(min(ratios)), float(max(ratios)), *map(float, ratios), ratio <= LIMIT])
    return rows


def schedule(workers, spatial):
    for number in ROUNDS:
        flags = ["--spatial"] if spatial else []
        if number in (3, 4, 7):
            flags.append("--reverse")
        for policy in workers if number % 2 else reversed(workers):
            for arm in "AB" if number % 2 else "BA":
                yield number, policy, arm, [workers[policy][arm], *flags]


def execute(plan, out):
    for number, policy, arm, command in plan:
        path = out / f"{number}-{policy}-{arm}.csv"
        with path.open("xb") as raw, path.with_suffix(".stderr").open("xb") as log:
            subprocess.run(command, stdout=raw, stderr=log, check=True)
        yield number, policy, arm, path


def run(argv):
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("suite", choices=WORKLOADS)
    parser.add_argument("--out", type=Path, required=True, help="new directory for metadata, raw CSVs and summary")
    parser.add_argument("--bb", action="store_true", help="run each B twice per round under the same gate")
    parser.add_argument("--spatial", action="store_true", help="run domain_values --spatial instead of linalg")
    for policy in CANCELLATION:
        parser.add_argument(f"--{policy}", type=Path, action="append", nargs="+", metavar="EXE",
                            help=f"cancellation {policy}: A B (only B for --bb)")
    args = parser.parse_args(argv)
    if args.spatial and args.suite != "domain_values":
        parser.error("--spatial requires domain_values")
    workers = {}
    for policy in CANCELLATION:
        if groups := getattr(args, policy):
            if len(groups) != 1 or len(groups[0]) != (1 if args.bb else 2):
                parser.error(f"supply --{policy} once with A B, or only B for --bb")
            paths = [str(p.resolve(strict=True)) for p in groups[0]]
            workers[policy] = {"A": paths[0], "B": paths[-1]}
    if not workers:
        parser.error("specify --off and/or --on")

    plan = list(schedule(workers, args.spatial))
    hashes = {p: digest(Path(p)) for p in sorted({cmd[0] for _, _, _, cmd in plan})}
    metadata = {"timestamp_utc": datetime.now(timezone.utc).isoformat(), "machine": machine(),
                "python": sys.version, "cwd": str(Path.cwd()), "argv": [sys.executable, __file__, *argv],
                "suite": args.suite, "spatial": args.spatial, "comparison": "B/B" if args.bb else "A/B",
                "sha256": hashes, "plan": plan}
    args.out.mkdir(parents=True)
    print(f"Output: {args.out}", flush=True)
    (args.out / "metadata.json").write_text(json.dumps(metadata, indent=2), encoding="utf-8")
    workloads = SPATIAL if args.spatial else WORKLOADS[args.suite]
    rows = paired_rows(execute(plan, args.out), workers, workloads)
    for path, expected in hashes.items():
        if digest(Path(path)) != expected:
            raise ValueError(f"binary changed during run: {path}")
    with (args.out / "summary.csv").open("x", encoding="utf-8", newline="") as stream:
        writer = csv.writer(stream)
        writer.writerow(["cancellation", "key", "calls", "a_ns", "b_ns", "ratio", "min", "max",
                         *(f"round_{i}" for i in ROUNDS), "passed"])
        writer.writerows(rows)
    failed = [row for row in rows if not row[-1]]
    for row in failed:
        print(f"FAIL {row[0]} {row[1]}: {row[5]} > {float(LIMIT)}")
    print(f"{metadata['comparison']}: {len(rows) - len(failed)}/{len(rows)} passed")
    return int(bool(failed))


if __name__ == "__main__":
    try:
        sys.exit(run(sys.argv[1:]))
    except (OSError, ValueError, csv.Error, subprocess.CalledProcessError) as error:
        print(f"storage_pair: {error}", file=sys.stderr)
        sys.exit(2)
