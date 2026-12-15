"""Reproduce Kagari's release-binary LSP scale measurements over real stdio.

Build with cargo build --locked --release -p kagari-analyzer --bin kagari-analyzer.
Run from the workspace root with uv run python -B and a fresh target output
directory for each size. Compilation and workload generation are not timed.
"""

import argparse
import json
import math
from pathlib import Path
import platform
import statistics
import subprocess
import sys
import time

from client import Client, notification, now_ms
from workload import LINES_PER_FILE, PACKAGES, found, generate, location, position


CAPABILITIES = {
    "window": {"workDoneProgress": True},
    "textDocument": {
        "semanticTokens": {
            "requests": {"range": True, "full": {"delta": True}},
            "tokenTypes": ["namespace", "type", "struct", "enum", "enumMember", "interface",
                           "typeParameter", "function", "method", "parameter", "variable",
                           "property", "keyword", "operator", "string", "number", "comment"],
            "tokenModifiers": ["declaration", "definition", "readonly", "static", "async"],
            "formats": ["relative"],
        },
    },
}


def text_document(path):
    return {"textDocument": {"uri": path.as_uri()}}


def events(trace, method, **where):
    return [
        row for row in trace
        if row["method"] == method and all(row.get(key) == value for key, value in where.items())
    ]


def exact_event(trace, method, **where):
    found_events = events(trace, method, **where)
    assert len(found_events) == 1, (method, where, found_events)
    return found_events[0]


def no_errors(records):
    return not any(item["severity"] == 1 for item in records)


def parse_error(records):
    # Removing the field from `items.length` leaves a dot before the semicolon.
    return any(item.get("code") == "E0031" for item in records)


def cold(client, work):
    _, initialized = client.call("initialize", {
        "processId": None,
        "workspaceFolders": [{"uri": work.root.as_uri(), "name": "scale"}],
        "capabilities": CAPABILITIES,
    })
    capabilities = initialized["capabilities"]
    assert capabilities["textDocumentSync"]["change"] == 2
    assert capabilities["semanticTokensProvider"]["full"]["delta"]
    assert capabilities["workspaceSymbolProvider"]

    symbols = client.request("workspace/symbol", {"query": "scale_target"})
    sent = client.send(notification("initialized", {}), symbols)
    arrived, result = client.response(symbols)
    symbol_oracle(work, result)
    client.read_trace()
    lexical = events(client.trace, "lexicalIndex", status="ok")
    assert lexical, "workspace symbol was served without a recorded lexical index"
    discovery = events(client.trace, "workspaceDiscovery", status="ok")
    assert discovery, "measure after actual workspace discovery"
    return {
        "workspace_open_ms": arrived - sent,
        "lexical_index_ms": lexical[-1]["elapsed_ms"],
        "workspace_discovery_ms": discovery[-1]["elapsed_ms"],
        "index_ready_rss_mib": resident_mib(client.process.pid),
    }


def symbol_oracle(work, symbols):
    assert len(symbols) == 1, symbols
    symbol = symbols[0]
    assert symbol["name"] == "scale_target", symbol
    assert symbol["location"] == location(work.provider, work.provider_source, "scale_target"), symbol


class Probe:
    def __init__(self, client, work):
        self.client = client
        self.work = work
        self.uri = work.probe.as_uri()
        self.version = 1
        self.expression = "length"
        self.source = work.probe_source
        self.original = work.probe_source
        self.target = location(work.provider, work.provider_source, "scale_target")

    def open(self):
        before = self.client.read_trace()
        sent = self.client.send(notification("textDocument/didOpen", {"textDocument": {
            "uri": self.uri, "languageId": "kagari", "version": self.version, "text": self.source,
        }}))
        arrived, _ = self.client.wait_diagnostics(self.uri, self.version, no_errors)
        self.client.read_trace()
        analysis = exact_event(self.client.trace[before:], "openDiagnostics", document_version=self.version)
        return {"compute_ms": analysis["elapsed_ms"], "end_to_end_ms": arrived - sent}

    def edit(self, new):
        assert self.expression != new
        at = self.source.index("items.") + len("items.")
        bounds = {
            "start": position(self.source, at),
            "end": position(self.source, at + len(self.expression)),
        }
        self.source = self.source[:at] + new + self.source[at + len(self.expression):]
        self.expression = new
        self.version += 1
        return notification("textDocument/didChange", {
            "textDocument": {"uri": self.uri, "version": self.version},
            "contentChanges": [{"range": bounds, "text": new}],
        })

    def params(self, method):
        if method == "textDocument/completion":
            offset = self.source.index("items.") + len("items.")
        else:
            offset = self.source.rindex("scale_target")
            if method == "textDocument/signatureHelp":
                offset += len("scale_target(")
        return {**text_document(self.work.probe), "position": position(self.source, offset)}

    def oracle(self, method, result):
        if method == "textDocument/completion":
            items = result["items"] if isinstance(result, dict) else result
            labels = {item["label"]: item for item in items}
            cursor = self.params(method)["position"]
            for name in ("length", "limit"):
                item = labels[name]
                assert item["kind"] == 5, item
                assert item["textEdit"] == {
                    "newText": name, "range": {"start": cursor, "end": cursor},
                }, item
        elif method == "textDocument/hover":
            assert "pub fn scale_target(seed: i32) -> i32" in result["contents"]["value"], result
            assert result["range"] == found(self.source, "scale_target", self.source.index("items.")), result
        elif method == "textDocument/definition":
            assert result == self.target, (result, self.target)
        elif method == "textDocument/signatureHelp":
            assert len(result["signatures"]) == 1, result
            signature = result["signatures"][0]
            assert signature["label"] == "fn scale_target(seed: i32) -> i32", signature
            assert result["activeSignature"] == result["activeParameter"] == 0, result

    def wait(self):
        accept = parse_error if not self.expression else no_errors
        arrived, records = self.client.wait_diagnostics(self.uri, self.version, accept)
        assert accept(records), records
        return arrived

    def changed_call(self, method, new):
        begin = self.client.read_trace()
        change = self.edit(new)
        query = self.client.request(method, self.params(method))
        sent = self.client.send(change, query)
        reply, result = self.client.response(query)
        self.oracle(method, result)
        diagnostics = self.wait()
        self.client.read_trace()
        trace = self.client.trace[begin:]
        semantic = exact_event(trace, "semanticPreparation", status="ok")
        request = exact_event(trace, method, status="ok")
        projections = events(trace, "projectionAssembly", status="ok")
        assert len(projections) == PACKAGES, projections
        # An empty invalidation publication may arrive first when restoring a
        # clean buffer. Only broken edits use this diagnostic timing as an SLA.
        analysis = events(trace, "openDiagnostics", document_version=self.version)
        return {
            "rtt_ms": reply - sent,
            "text_ingestion_ms": exact_event(trace, "textIngestion", status="ok")["elapsed_ms"],
            "workspace_discovery_ms": exact_event(trace, "workspaceDiscovery", status="ok")["elapsed_ms"],
            "projection_assembly_ms": sum(phase["elapsed_ms"] for phase in projections),
            "projection_count": len(projections),
            "semantic_preparation_ms": semantic["elapsed_ms"],
            "source_cache": semantic["source_cache"],
            "signature_reuse": request.get("signature_reuse"),
            "diagnostic_end_to_end_ms": diagnostics - sent,
            "diagnostic_compute_ms": analysis[0]["elapsed_ms"] if analysis else None,
        }

    def restore(self):
        if self.expression != "length":
            self.client.send(self.edit("length"))
            method = "textDocument/definition"
            _, result = self.client.call(method, self.params(method))
            self.oracle(method, result)
            self.wait()

    def tokens(self, samples, warmup):
        _, old = self.client.call("textDocument/semanticTokens/full", text_document(self.work.probe))
        results = []
        for index in range(samples + warmup):
            next_expression = "limit" if self.expression == "length" else "length"
            change = self.edit(next_expression)
            query = self.client.request("textDocument/semanticTokens/full/delta", {
                **text_document(self.work.probe),
                "previousResultId": old["resultId"],
            })
            sent = self.client.send(change, query)
            received, delta = self.client.response(query)
            assert delta["edits"], delta
            expected = old["data"][:]
            for edit in reversed(delta["edits"]):
                start = edit["start"]
                assert start % 5 == 0 and edit["deleteCount"] % 5 == 0, edit
                expected[start:start + edit["deleteCount"]] = edit.get("data", [])
            self.wait()
            _, new = self.client.call("textDocument/semanticTokens/full", text_document(self.work.probe))
            assert expected == new["data"], "raw semantic-token delta disagrees with the new full result"
            old = new
            if index >= warmup:
                results.append(received - sent)
        self.restore()
        return results


def measure_navigation(probe, samples, warmup):
    methods = [
        "textDocument/completion", "textDocument/hover", "textDocument/definition",
        "textDocument/signatureHelp",
    ]
    results = {}
    expected_documents = None
    for method in methods:
        rows = []
        for index in range(samples + warmup):
            if method == "textDocument/completion":
                next_expression = ""
            else:
                next_expression = "limit" if probe.expression == "length" else "length"
            row = probe.changed_call(method, next_expression)
            cache = row["source_cache"]
            documents = cache["hits"] + cache["misses"]
            assert documents >= probe.work.probe_inputs, cache
            if expected_documents is None:
                expected_documents = documents
            assert documents == expected_documents, (documents, expected_documents)
            if method == "textDocument/completion":
                assert row["diagnostic_compute_ms"] is not None, row
                probe.restore()
            if index >= warmup:
                rows.append(row)
        results[method] = rows
    probe.restore()
    return results, expected_documents


def cross_file(probe, samples, warmup):
    work = probe.work
    provider = text_document(work.provider)
    target = found(work.provider_source, "scale_target")["start"]
    trait = found(work.provider_source, "ScaleMeasure")["start"]
    references = [
        probe.target,
        location(work.probe, work.probe_source, "scale_target"),
        location(work.probe, work.probe_source, "scale_target", work.probe_source.index("items.length")),
    ]
    impl_start = work.provider_source.index("impl ScaleMeasure")
    impl_end = work.provider_source.index("\n}", impl_start) + 2
    implementation = {"uri": work.provider.as_uri(), "range": {
        "start": position(work.provider_source, impl_start),
        "end": position(work.provider_source, impl_end),
    }}

    def assert_references(actual):
        def rank(item):
            start = item["range"]["start"]
            return item["uri"], start["line"], start["character"]

        assert sorted(actual, key=rank) == sorted(references, key=rank), (actual, references)

    def assert_implementation(actual):
        assert actual == [implementation], (actual, implementation)

    operations = [
        ("textDocument/references", {**provider, "position": target, "context": {"includeDeclaration": True}}, assert_references),
        ("textDocument/implementation", {**provider, "position": trait}, assert_implementation),
        ("workspace/symbol", {"query": "scale_target"}, lambda actual: symbol_oracle(work, actual)),
    ]
    result = {}
    for method, params, oracle in operations:
        durations = []
        for index in range(samples + warmup):
            elapsed, response = probe.client.call(method, params)
            oracle(response)
            if index >= warmup:
                durations.append(elapsed)
        result[method] = durations
    return result, operations[0][1]


def workspace_check(probe, limit):
    client = probe.client
    first = client.read_trace()
    saved = client.send(notification("textDocument/didSave", text_document(probe.work.probe)))
    token, begin, _ = client.wait_progress("begin")
    rtts = []
    for _ in range(limit):
        if any(evt["kind"] == "end" for _, evt in client.progress[token]):
            break
        duration, result = client.call("textDocument/hover", probe.params("textDocument/hover"))
        probe.oracle("textDocument/hover", result)
        rtts.append(duration)
    _, end, final = client.wait_progress("end", token)
    assert final["message"] == "Workspace check complete", final
    client.read_trace()
    check = client.trace[first:]
    run = int(token.rsplit("-", 1)[1])
    started = exact_event(check, "workspaceCheck", run_id=run, status="started")
    completed = exact_event(check, "workspaceCheck", run_id=run, status="completed")
    workers = events(check, "workspaceCheckWorker", run_id=run, status="completed")
    assert len(workers) == PACKAGES, workers
    hover = events(check, "textDocument/hover", status="ok")
    assert len(hover) == len(rtts)
    overlapping = [
        elapsed for elapsed, query in zip(rtts, hover)
        if any(
            worker["at_ms"] - worker["elapsed_ms"] <= query["at_ms"] <= worker["at_ms"]
            for worker in workers
        )
    ]
    return {
        "save_end_to_end_ms": end - saved,
        "progress_span_ms": end - begin,
        "run_ms": completed["at_ms"] - started["at_ms"],
        "checked_contexts": len(workers),
        "hover_attempts": len(rtts),
        "overlapping_hover_ms": overlapping,
    }


def cancel_requests(client, params, samples):
    rtts = []
    for _ in range(samples):
        request = client.request("textDocument/references", params)
        sent = client.send(request, notification("$/cancelRequest", {"id": request["id"]}))
        received, _ = client.response(request, error=-32800)
        assert received >= sent
        rtts.append(received - sent)
    return rtts


def peak_rss_mib():
    if sys.platform != "darwin" and not sys.platform.startswith("linux"):
        return None
    import resource

    peak = resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss
    return peak / (1024 * 1024 if sys.platform == "darwin" else 1024)


def resident_mib(pid):
    if sys.platform != "darwin" and not sys.platform.startswith("linux"):
        return None
    sampled = subprocess.run(
        ["ps", "-o", "rss=", "-p", str(pid)], capture_output=True, text=True, check=True
    )
    return int(sampled.stdout.strip()) / 1024


def summary(values):
    assert values
    order = sorted(values)
    return {
        "n": len(order),
        "median_ms": statistics.median(order),
        "p95_ms": order[math.ceil(0.95 * len(order)) - 1],
    }


def format_summary(result):
    settings = result["settings"]
    measurements = result["measurements"]
    cold = measurements["cold"]
    print(f"Workspace open {cold['workspace_open_ms']:.3f} ms; lexical index {cold['lexical_index_ms']:.3f} ms; "
          f"index-ready RSS {cold['index_ready_rss_mib']} MiB; lifetime peak RSS {result['peak_rss_mib']} MiB")
    opened = measurements["did_open"]
    print(f"First didOpen Lane 2 compute {opened['compute_ms']:.3f} ms; open→publication {opened['end_to_end_ms']:.3f} ms")
    completion = measurements["navigation"]["textDocument/completion"]
    print(f"Completion cache across {len(completion)} measured edits:")
    for row in completion:
        print(f"  SourceCache {row['source_cache']}; PureSignatures {row['signature_reuse']}")
    checks = {
        "didChange ingestion (< 5 ms)": [row["text_ingestion_ms"] for rows in measurements["navigation"].values() for row in rows],
        **{f"{method} after edit (< 30 ms)": [row["rtt_ms"] for row in rows] for method, rows in measurements["navigation"].items()},
        **{f"{method} (< 100 ms)": rows for method, rows in measurements["cross_file"].items()},
        "semanticTokens/full/delta": measurements["delta"],
        "Lane 2 compute (< 100 ms)": [row["diagnostic_compute_ms"] for row in completion],
        f"Lane 2 edit→diagnostic (< {settings['debounce_ms'] + 100} ms)": [row["diagnostic_end_to_end_ms"] for row in completion],
        "Lane 3 concurrent hover": measurements["workspace_check"]["overlapping_hover_ms"],
        "$/cancelRequest": measurements["cancel"],
    }
    for key, values in checks.items():
        if not values:
            print(f"{key}: no proven samples")
            continue
        stats = summary(values)
        print(f"{key}: n={stats['n']}, median={stats['median_ms']:.3f} ms, p95={stats['p95_ms']:.3f} ms")
    check = measurements["workspace_check"]
    print(f"Lane 3 {check['run_ms']:.3f} ms run, {check['save_end_to_end_ms']:.3f} ms save→end, "
          f"{check['checked_contexts']} contexts, "
          f"{len(check['overlapping_hover_ms'])}/{check['hover_attempts']} overlapping hover replies")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=Path("target/release/kagari-analyzer"))
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--files", type=int, choices=(36, 500, 1500), required=True,
                        help="36 for a functional dry run; 500/1500 for the acceptance workloads")
    parser.add_argument("--samples", type=int, default=20)
    parser.add_argument("--warmup", type=int, default=2)
    parser.add_argument("--debounce-ms", type=int, default=0)
    parser.add_argument("--check-threads", type=int, default=1)
    parser.add_argument("--timeout", type=float, default=600)
    parser.add_argument("--profile-window", type=float, default=0,
                        help="print server PID and pause before body-edit navigation, for a separate profiling run")
    args = parser.parse_args()
    if args.samples < 1 or args.warmup < 0 or args.debounce_ms < 0 or args.check_threads < 1:
        parser.error("samples and check threads must be positive; warmup and debounce must be nonnegative")
    output = args.output.resolve()
    root = output / f"project-{args.files}"
    work = generate(root, args.files, LINES_PER_FILE)
    print(f"{work.files} authored files, {work.lines} LOC, {work.byte_count} UTF-8 bytes; {PACKAGES} packages", flush=True)
    client = Client(args.binary.resolve(), root, output, args.debounce_ms, args.timeout, args.check_threads)
    measurements = {}
    try:
        measurements["cold"] = cold(client, work)
        print("Cold discovery and workspace symbol oracle complete", flush=True)
        probe = Probe(client, work)
        measurements["did_open"] = probe.open()
        if args.profile_window:
            print(f"Server PID {client.process.pid}. Navigating in {args.profile_window:g} s.", flush=True)
            time.sleep(args.profile_window)
        measurements["navigation"], projected = measure_navigation(probe, args.samples, args.warmup)
        print(f"Body-edit navigation complete, {projected} source documents in the changed context", flush=True)
        measurements["cross_file"], references = cross_file(probe, args.samples, args.warmup)
        print("Cross-file query oracles complete", flush=True)
        measurements["delta"] = probe.tokens(args.samples, args.warmup)
        print("Raw semantic-token delta oracle complete", flush=True)
        measurements["workspace_check"] = workspace_check(probe, args.samples)
        print("Save-triggered workspace check complete", flush=True)
        measurements["cancel"] = cancel_requests(client, references, args.samples)
        client.finish()
    finally:
        client.close()
    result = {
        "settings": {
            "files": work.files, "lines": work.lines, "byte_count": work.byte_count,
            "packages": PACKAGES, "projected_probe_documents": projected,
            "samples": args.samples, "warmup": args.warmup, "debounce_ms": args.debounce_ms,
            "check_threads": args.check_threads, "binary": str(args.binary.resolve()),
            "platform": platform.platform(), "machine": platform.machine(),
        },
        "measurements": measurements,
        "peak_rss_mib": peak_rss_mib(),
    }
    (output / "measurements.json").write_text(json.dumps(result, indent=2), encoding="utf-8")
    format_summary(result)


if __name__ == "__main__":
    main()
