"""Export latest validated scale04 observations to tidy CSV without merging series."""

import argparse
import csv
from pathlib import Path
import statistics
import sys

from scale04_journal import fingerprint, read


def series(root):
    env = read(root / "environment.json")
    manifest = read(root / "manifest.json")
    rows = {}
    for path in sorted((root / "samples").glob("*.json")):
        row = read(path)
        if row["case"] != manifest[row["id"]] or row["series"] != env["key"]:
            raise ValueError(f"wrong case or environment in {path}")
        if row["status"] == "passed":
            if not row.get("oracle") or row.pop("seal", None) != fingerprint(row):
                raise ValueError(f"unvalidated result {path}")
        rows[row["id"]] = row
    return [rows[name] for name in manifest if name in rows]


def stages(row):
    for index, proc in enumerate(row["processes"]):
        header = [row["id"], index, proc["role"], proc["name"]]
        for stage, metric in sorted(proc.get("metrics", {}).items()):
            yield [*header, stage, *(metric[k] for k in
                                   ("count", "max", "wall", "own", "cpu", "own_cpu", "first", "last"))]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--view", choices=("groups", "processes", "stages", "reloads"), default="groups")
    args = parser.parse_args()
    writer = csv.writer(sys.stdout, lineterminator="\n")
    rows = series(args.directory)
    valid = [r for r in rows if r["status"] == "passed"]
    if args.view == "groups":
        writer.writerow(["group", "n", "median_ns", "min_ns", "max_ns", "median_cpu_ns",
                         "max_child_bytes", "median_cache_bytes"])
        groups = {}
        for r in valid:
            groups.setdefault(r["case"]["group"], []).append(r)
        for key, group in groups.items():
            wall = [r["wall_ns"] for r in group]
            cpu = [r["cpu_ns"] for r in group if r["cpu_ns"] is not None]
            writer.writerow([key, len(group), statistics.median(wall), min(wall), max(wall),
                             statistics.median(cpu) if len(cpu) == len(group) else None,
                             max(r["peak_bytes"] for r in group),
                             statistics.median(r["cache_bytes"] for r in group)])
    elif args.view == "processes":
        fields = ("role", "name", "wall_ns", "cpu_ns", "peak_bytes", "pair_bytes", "retained_disk_bytes")
        host = ("checksum", "broad", "bytes", "modules", "functions", "words", "generic_bodies",
                "read_ms", "verify_ms", "providers_ms", "link_ms", "bind_ms", "first_ms",
                "run_ms", "broad_ms", "jit_entries", "broad_jit_entries")
        writer.writerow(["id", "index", *fields, *host])
        for row in valid:
            for index, proc in enumerate(row["processes"]):
                writer.writerow([row["id"], index, *(proc.get(k) for k in fields),
                                 *(proc.get("host", {}).get(k) for k in host)])
    elif args.view == "reloads":
        fields = ("kind", "ok", "checksum", "broad", "retained", "ms", "call_ms", "broad_ms")
        writer.writerow(["id", *fields])
        for row in valid:
            if sdk := row.get("sdk"):
                for result in (*sdk["reloads"], sdk["recovery"]):
                    writer.writerow([row["id"], *(result.get(k) for k in fields)])
    else:
        writer.writerow(["id", "index", "role", "name", "stage", "count", "max", "wall_ns",
                         "own_ns", "cpu_ns", "own_cpu_ns", "first_ns", "last_ns"])
        for row in valid:
            writer.writerows(stages(row))
    for row in rows:
        if row["status"] != "passed":
            print(row["id"], row["status"], file=sys.stderr)


if __name__ == "__main__":
    main()
