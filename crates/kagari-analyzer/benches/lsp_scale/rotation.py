"""Compare consecutive body edits with edits rotated across all package contexts."""

import argparse
import json
from pathlib import Path
import sys

from client import Client, notification
from run import (
    DEFAULT_BINARY, cold, cold_probe, edit_measurement, navigation_request, peak_rss_mib,
    summary, text_document, wait_diagnostics, windows_working_set,
)
from workload import PACKAGES, file_uri, found, generate, location


DEFINITION = "textDocument/definition"


class Leaf:
    def __init__(self, root, package):
        self.package = f"p{package:02}"
        directory = root / self.package
        self.path = directory / ("probe.kgr" if package == PACKAGES - 1 else "part_001.kgr")
        self.source = self.path.read_text(encoding="utf-8")
        target = directory / "root.kgr"
        target_source = target.read_text(encoding="utf-8")
        self.target = location(target, target_source, "seed", target_source.index("pub fn seed("))
        self.query = {**text_document(self.path), "position": found(self.source, "seed();")["start"]}
        self.edit_range = found(self.source, "1", self.source.index("total += 1;"))
        self.version = 1

    def open(self, client):
        begin = client.read_trace()
        client.send(notification("textDocument/didOpen", {"textDocument": {
            "uri": file_uri(self.path), "languageId": "kagari", "version": self.version,
            "text": self.source,
        }}))
        self.confirm(client)
        _, self.ready = wait_diagnostics(client, begin, file_uri(self.path), self.version, self.package)

    def close(self, client):
        client.send(notification("textDocument/didClose", text_document(self.path)))
        self.confirm(client)

    def confirm(self, client):
        _, result = client.call(DEFINITION, self.query)
        assert result == self.target, (result, self.target)

    def edit(self, client, value, expected_documents):
        first = client.read_trace()
        self.version += 1
        change = notification("textDocument/didChange", {
            "textDocument": {"uri": file_uri(self.path), "version": self.version},
            "contentChanges": [{"range": self.edit_range, "text": value}],
        })
        query = client.request(DEFINITION, self.query)
        sent = client.send(change, query)
        arrived, result = client.response(query)
        assert result == self.target, (result, self.target)
        _, ready = wait_diagnostics(client, first, file_uri(self.path), self.version, self.package)
        trace = client.trace[first:]
        measurement = edit_measurement(trace, self.ready, ready, expected_documents)
        self.ready = ready
        return {
            "rtt_ms": arrived - sent,
            **measurement,
            **navigation_request(trace, DEFINITION),
        }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=DEFAULT_BINARY)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--files", type=int, choices=(500, 1500), default=500)
    parser.add_argument("--cycles", type=int, default=2)
    args = parser.parse_args()
    if args.cycles < 2:
        parser.error("Use at least two cycles to revisit all contexts")

    output = args.output.resolve()
    work = generate(output / f"project-{args.files}", args.files)
    client = Client(args.binary.resolve(), work.root, output, 0, 120, 1)
    rows = []
    try:
        opened = cold(client, work)
        Leaf(work.root, PACKAGES - 1).confirm(client)
        client.read_trace()
        prepared = cold_probe(client.trace, work)
        foundation = prepared["source_cache"]["projected_documents"] - work.probe_inputs

        quotient, remainder = divmod(work.files, PACKAGES)
        for cycle in range(args.cycles):
            for package in range(PACKAGES):
                leaf = Leaf(work.root, package)
                leaf.open(client)
                authored = work.probe_inputs if package == PACKAGES - 1 else quotient + (package < remainder)
                documents = authored + foundation
                rotated = leaf.edit(client, "2", documents)
                repeated = leaf.edit(client, "3", documents)
                leaf.close(client)
                rows.append({"cycle": cycle + 1, "package": package, "rotated": rotated, "repeated": repeated})
        windows_peak = windows_working_set(client.process.pid)[1] if sys.platform == "win32" else None
        client.finish()
    finally:
        client.close()
    (output / "rotation.json").write_text(json.dumps(rows, indent=2), encoding="utf-8")
    memory = {
        "index_ready_rss_mib": opened["index_ready_rss_mib"],
        "peak_rss_mib": windows_peak if sys.platform == "win32" else peak_rss_mib(),
    }
    (output / "rotation_memory.json").write_text(json.dumps(memory, indent=2), encoding="utf-8")
    print(f"Rotation peak RSS {memory['peak_rss_mib']} MiB")
    for cycle in range(1, args.cycles + 1):
        observed = [row for row in rows if row["cycle"] == cycle]
        for kind in ("rotated", "repeated"):
            samples = [row[kind] for row in observed]
            untouched = [row["source_cache"]["misses"] - 1 for row in samples]
            scans = sum(row["workspace_discovery_count"] for row in samples)
            latency = summary([row["rtt_ms"] for row in samples])
            print(f"Cycle {cycle} {kind}: {scans} full discoveries, p95 {latency['p95_ms']:.3f} ms, "
                  f"untouched-file Sema misses per package {untouched}")


if __name__ == "__main__":
    main()
