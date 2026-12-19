"""Compare consecutive body edits with edits rotated across all package contexts."""

import argparse
import json
from pathlib import Path
import sys

from client import Client, notification
from run import (
    DEFAULT_BINARY, cold, edit_discovery, events, peak_rss_mib, projection_measurement,
    summary, text_document, windows_working_set,
)
from workload import PACKAGES, file_uri, found, generate, location


DEFINITION = "textDocument/definition"


def projected_documents(event):
    counts = event["source_cache"]
    return counts["hits"] + counts["misses"]


class Leaf:
    def __init__(self, root, package):
        self.package = package
        directory = root / f"p{package:02}"
        self.path = directory / ("probe.kgr" if package == PACKAGES - 1 else "part_001.kgr")
        self.source = self.path.read_text(encoding="utf-8")
        target = directory / "root.kgr"
        target_source = target.read_text(encoding="utf-8")
        self.target = location(target, target_source, "seed", target_source.index("pub fn seed("))
        self.query = {**text_document(self.path), "position": found(self.source, "seed();")["start"]}
        self.edit_range = found(self.source, "1", self.source.index("total += 1;"))
        self.version = 1

    def open(self, client):
        client.send(notification("textDocument/didOpen", {"textDocument": {
            "uri": file_uri(self.path), "languageId": "kagari", "version": self.version,
            "text": self.source,
        }}))
        self.confirm(client)

    def close(self, client):
        client.send(notification("textDocument/didClose", text_document(self.path)))
        self.confirm(client)

    def confirm(self, client):
        _, result = client.call(DEFINITION, self.query)
        assert result == self.target, (result, self.target)

    def edit(self, client, value, expected_documents, legacy_discovery):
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
        client.read_trace()
        trace = client.trace[first:]
        # In this serial workload only p00 can also rebuild a consumer. The
        # consumer includes both packages and has a distinct document count.
        prepared = [event for event in events(trace, "semanticPreparation", status="ok")
                    if projected_documents(event) == expected_documents]
        assert len(prepared) == 1, (expected_documents, trace)
        replies = events(trace, DEFINITION, status="ok")
        assert len(replies) == 1, replies
        discovery = edit_discovery(trace, self.version, legacy_discovery)
        selections = 2 if self.package == 0 else 1
        return {"rtt_ms": arrived - sent, **discovery, **projection_measurement(trace, discovery, selections),
                "source_cache": prepared[0]["source_cache"],
                "signature_reuse": replies[0]["signature_reuse"]}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=DEFAULT_BINARY)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--files", type=int, choices=(500, 1500), default=500)
    parser.add_argument("--cycles", type=int, default=2)
    parser.add_argument("--legacy-discovery-trace", action="store_true",
                        help="measure a pre-LSP06 baseline with the old discovery trace")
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
        largest_context = max(map(projected_documents, events(
            client.trace, "semanticPreparation", status="ok",
        )))
        foundation = largest_context - work.probe_inputs
        assert foundation > 0

        quotient, remainder = divmod(work.files, PACKAGES)
        for cycle in range(args.cycles):
            for package in range(PACKAGES):
                leaf = Leaf(work.root, package)
                leaf.open(client)
                authored = work.probe_inputs if package == PACKAGES - 1 else quotient + (package < remainder)
                documents = authored + foundation
                rotated = leaf.edit(client, "2", documents, args.legacy_discovery_trace)
                repeated = leaf.edit(client, "3", documents, args.legacy_discovery_trace)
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
    for row in rows:
        for kind in ("rotated", "repeated"):
            sample = row[kind]
            assert sample["source_cache"]["misses"] == 1, (kind, row)
            assert sample["source_cache"]["evictions"] == 0, (kind, row)
            assert sample["signature_reuse"]["callable_contracts"] > 0, (kind, row)


if __name__ == "__main__":
    main()
