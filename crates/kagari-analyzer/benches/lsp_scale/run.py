"""Reproduce Kagari's release-binary LSP scale measurements over real stdio.

Build with cargo build --locked --release -p kagari-analyzer --bin kagari-analyzer.
Run from the workspace root with uv run python -B and a fresh target output
directory for each size. Compilation and workload generation are not timed.
"""

import argparse
import hashlib
import json
import math
from pathlib import Path
import platform
import statistics
import subprocess
import sys
import time

from client import Client, notification, now_ms
from workload import LINES_PER_FILE, PACKAGES, file_uri, found, generate, location, position


DEFAULT_BINARY = Path("target/release/kagari-analyzer" + (".exe" if sys.platform == "win32" else ""))
PROBE_PACKAGE = f"p{PACKAGES - 1:02}"

CAPABILITIES = {
    "window": {"workDoneProgress": True},
    "textDocument": {
        "completion": {"completionItem": {"resolveSupport": {"properties": ["documentation"]}}},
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
    return {"textDocument": {"uri": file_uri(path)}}


def events(trace, method, **where):
    return [
        row for row in trace
        if row["method"] == method and all(row.get(key) == value for key, value in where.items())
    ]


def exact_event(trace, method, **where):
    found_events = events(trace, method, **where)
    assert len(found_events) == 1, (method, where, found_events)
    return found_events[0]


def edit_discovery(trace, version):
    scans = events(trace, "workspaceDiscovery", status="ok")
    # Both scale workloads send each body edit to a single workspace folder.
    inspections = events(trace, "workspaceOverlayInspection")
    assert len(inspections) <= 1, inspections
    inspected = inspections[0] if inspections else None
    if scans:
        assert len(scans) == 1, scans
        scan = scans[0]
        evidence = scan
        disk_probes = scan.get("disk_probes")
        if inspected is not None:
            assert inspected["status"] == "discover", inspected
            for key in ("root", "edits"):
                assert scan[key] == inspected[key], (key, scan, inspected)
            if disk_probes is not None:
                disk_probes += inspected["disk_probes"]
    else:
        assert inspected is not None, (version, trace)
        assert inspected["status"] == "reused" and inspected["disk_probes"] == 0, inspected
        evidence = inspected
        disk_probes = 0

    assert evidence["root"] > 0 and len(evidence["edits"]) == 1, evidence
    edit = evidence["edits"][0]
    assert edit["document_version"] == version and edit["source_revision"] > 0, evidence

    return {
        "root": evidence["root"],
        "source_revision": edit["source_revision"],
        "workspace_discovery_count": len(scans),
        "workspace_discovery_ms": sum(row["elapsed_ms"] for row in scans),
        "overlay_inspection_ms": inspected["elapsed_ms"] if inspected is not None else None,
        "disk_probes": disk_probes,
    }


def projection_measurement(trace, discovery, changed_selections):
    projections = events(trace, "projectionAssembly", status="ok")
    expected = PACKAGES if discovery["workspace_discovery_count"] else changed_selections
    assert len(projections) == expected, (expected, projections)
    return {
        "projection_assembly_ms": sum(row["elapsed_ms"] for row in projections),
        "projection_count": len(projections),
    }


def parse_error(records):
    # Removing the field from `items.length` leaves a dot before the semicolon.
    return any(item.get("code") == "E0031" for item in records)


def wait_diagnostics(client, begin, uri, version, package, broken=False):
    arrived, records = client.wait_publication(uri, version, parse_error if broken else None)
    # An early invalidation can be the only wire clear when the final merge is
    # identical. Require independent current analysis, in either arrival order.
    deadline = time.monotonic() + client.timeout
    while True:
        client.read_trace()
        ready = events(client.trace[begin:], "openDiagnostics", status="ready",
                       package=package, document_version=version)
        if ready:
            break
        if time.monotonic() >= deadline:
            raise TimeoutError(f"No current diagnostics for {uri} version {version} in {package}")
        time.sleep(0.001)
    assert len(ready) == 1, ready
    analysis = ready[0]
    if broken:
        assert analysis["diagnostic_count"] == len(records) == 1, (records, analysis)
    else:
        assert records == [] and analysis["diagnostic_count"] == 0, (records, analysis)
    return arrived, analysis


def cold_probe(trace, work):
    prepared = exact_event(trace, "semanticPreparation", status="ok", package=PROBE_PACKAGE)
    cache = prepared["source_cache"]
    documents = cache["projected_documents"]
    assert documents > work.probe_inputs, cache  # Also includes the embedded libraries.
    assert cache["hits"] == cache["evictions"] == 0 and cache["misses"] == documents, cache
    return prepared


def edit_measurement(trace, previous, analysis, documents):
    discovery = edit_discovery(trace, analysis["document_version"])
    assert analysis["root"] == previous["root"] == discovery["root"], (analysis, previous, discovery)
    assert analysis["file_id"] == previous["file_id"], (analysis, previous)
    assert analysis["source_revision"] == discovery["source_revision"] > previous["source_revision"], (
        analysis, previous, discovery,
    )
    assert analysis["context_version"] > previous["context_version"], (analysis, previous)
    # p00 also changes the p11 projection. Only p00 owns the edited file.
    package = analysis["package"]
    assert package == previous["package"], (analysis, previous)
    semantic = exact_event(trace, "semanticPreparation", status="ok", package=package)
    for key in ("root", "context_version", "source_revision"):
        assert analysis[key] == semantic[key], (analysis, semantic)
    cache = semantic["source_cache"]
    assert cache["projected_documents"] == documents, (cache, documents)
    assert cache["misses"] == 1 and cache["evictions"] == 0, cache
    return {
        "document_version": analysis["document_version"],
        "context_version": analysis["context_version"],
        "package": package,
        "text_ingestion_ms": exact_event(trace, "textIngestion", status="ok")["elapsed_ms"],
        **discovery,
        **projection_measurement(trace, discovery, changed_selections=2 if package == "p00" else 1),
        "semantic_preparation_ms": semantic["elapsed_ms"],
        "semantic_queued_ms": semantic["queued_ms"],
        "prepared_generation": semantic["generation"],
        "source_cache": cache,
        "diagnostic_compute_ms": analysis["elapsed_ms"],
        "diagnostic_queued_ms": analysis["queued_ms"],
    }


def navigation_request(trace, method):
    request = exact_event(trace, method, status="ok")
    reuse = request["signature_reuse"]
    assert reuse["type_surfaces"] and reuse["callable_contracts"] > 0, request
    return {
        "request_generation": request["generation"],
        "request_server_ms": request["elapsed_ms"],
        "signature_reuse": reuse,
    }


def cold(client, work):
    _, initialized = client.call("initialize", {
        "processId": None,
        "workspaceFolders": [{"uri": file_uri(work.root), "name": "scale"}],
        "capabilities": CAPABILITIES,
    })
    capabilities = initialized["capabilities"]
    assert capabilities["textDocumentSync"]["change"] == 2
    assert capabilities["semanticTokensProvider"]["full"]["delta"]
    assert capabilities["workspaceSymbolProvider"]
    assert capabilities["completionProvider"]["resolveProvider"]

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
        self.uri = file_uri(work.probe)
        self.version = 1
        self.expression = "length"
        self.source = work.probe_source
        self.target = location(work.provider, work.provider_source, "scale_target")

    def open(self):
        before = self.client.read_trace()
        sent = self.client.send(notification("textDocument/didOpen", {"textDocument": {
            "uri": self.uri, "languageId": "kagari", "version": self.version, "text": self.source,
        }}))
        arrived, self.ready = wait_diagnostics(self.client, before, self.uri, self.version, PROBE_PACKAGE)
        prepared = cold_probe(self.client.trace, self.work)
        for key in ("root", "context_version", "source_revision"):
            assert self.ready[key] == prepared[key], (self.ready, prepared)
        self.documents = prepared["source_cache"]["projected_documents"]
        return {
            "compute_ms": self.ready["elapsed_ms"],
            "end_to_end_ms": arrived - sent,
            "source_cache": prepared["source_cache"],
        }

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

    def wait_edit(self, begin, sent):
        arrived, ready = wait_diagnostics(self.client, begin, self.uri, self.version, PROBE_PACKAGE,
                                          broken=not self.expression)
        # Clean confirmation includes any preceding request wait. An early
        # invalidation alone cannot provide a repair timestamp.
        if self.expression:
            timing = {"clean_confirmed_ms": now_ms() - sent}
        else:
            timing = {"diagnostic_end_to_end_ms": arrived - sent}
        measurement = edit_measurement(self.client.trace[begin:], self.ready, ready, self.documents)
        self.ready = ready
        return {**measurement, **timing}

    def changed_call(self, method, new):
        begin = self.client.read_trace()
        change = self.edit(new)
        query = self.client.request(method, self.params(method))
        sent = self.client.send(change, query)
        reply, result = self.client.response(query)
        self.oracle(method, result)
        measurement = self.wait_edit(begin, sent)
        return {
            "rtt_ms": reply - sent,
            **measurement,
            **navigation_request(self.client.trace[begin:], method),
        }

    def restore(self):
        if self.expression != "length":
            return self.changed_call("textDocument/definition", "length")

    def tokens(self, samples, warmup):
        _, old = self.client.call("textDocument/semanticTokens/full", text_document(self.work.probe))
        results = []
        for index in range(samples + warmup):
            begin = self.client.read_trace()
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
            self.wait_edit(begin, sent)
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
    for method in methods:
        rows = []
        for index in range(samples + warmup):
            if method == "textDocument/completion":
                next_expression = ""
            else:
                next_expression = "limit" if probe.expression == "length" else "length"
            row = probe.changed_call(method, next_expression)
            if method == "textDocument/completion":
                row["repair"] = probe.restore()
            if index >= warmup:
                rows.append(row)
        results[method] = rows
    probe.restore()
    return results


def measure_resolve(probe, samples, warmup):
    client = probe.client
    # Add documentation as an overlay after the other workloads. The generated
    # files and exact cross-file oracles thus remain identical to the scale baseline.
    provider = probe.work.provider
    source = probe.work.provider_source
    text = "Number of elements in the scale fixture."
    documented = source.replace("    pub val length", f"    /// {text}\n    pub val length", 1)
    begin = client.read_trace()
    client.send(notification("textDocument/didOpen", {"textDocument": {
        "uri": file_uri(provider), "languageId": "kagari", "version": 1, "text": documented,
    }}))
    method = "textDocument/completion"
    _, response = client.call(method, probe.params(method))
    items = response["items"] if isinstance(response, dict) else response
    matches = [item for item in items if item["label"] == "length"]
    assert len(matches) == 1, matches
    item = matches[0]
    assert "data" in item and "documentation" not in item, item
    replacement = found(probe.source, "length", probe.source.index("items."))
    assert item["kind"] == 5 and item["textEdit"] == {"newText": "length", "range": replacement}, item
    wait_diagnostics(client, begin, file_uri(provider), 1, "p00")
    measurements = []
    for index in range(warmup + samples):
        elapsed, resolved = client.call("completionItem/resolve", item)
        assert resolved["label"] == item["label"], resolved
        assert resolved["textEdit"] == item["textEdit"], resolved
        assert resolved["documentation"] == {
            "kind": "markdown",
            "value": text,
        }, resolved
        if index >= warmup:
            measurements.append(elapsed)
    return measurements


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
    implementation = {"uri": file_uri(work.provider), "range": {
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


def windows_working_set(pid):
    import ctypes
    from ctypes import wintypes

    class ProcessMemoryCounters(ctypes.Structure):
        _fields_ = [
            ("size", wintypes.DWORD),
            ("page_fault_count", wintypes.DWORD),
            ("peak_working_set", ctypes.c_size_t),
            ("working_set", ctypes.c_size_t),
            ("pool_and_commit_counters", ctypes.c_size_t * 6),
        ]

    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
    kernel.OpenProcess.restype = wintypes.HANDLE
    kernel.CloseHandle.argtypes = [wintypes.HANDLE]
    kernel.K32GetProcessMemoryInfo.argtypes = [
        wintypes.HANDLE, ctypes.POINTER(ProcessMemoryCounters), wintypes.DWORD,
    ]
    process_query_limited_information = 0x1000
    process = kernel.OpenProcess(process_query_limited_information, False, pid)
    if process is None:
        raise ctypes.WinError(ctypes.get_last_error())
    try:
        counters = ProcessMemoryCounters()
        counters.size = ctypes.sizeof(counters)
        if not kernel.K32GetProcessMemoryInfo(process, ctypes.byref(counters), counters.size):
            raise ctypes.WinError(ctypes.get_last_error())
        return counters.working_set / 2**20, counters.peak_working_set / 2**20
    finally:
        kernel.CloseHandle(process)


def resident_mib(pid):
    if sys.platform == "win32":
        return windows_working_set(pid)[0]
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
          f"index-ready RSS {cold['index_ready_rss_mib']} MiB; peak RSS {result['peak_rss_mib']} MiB")
    opened = measurements["did_open"]
    print(f"First didOpen Lane 2 compute {opened['compute_ms']:.3f} ms; open→publication {opened['end_to_end_ms']:.3f} ms")
    completion = measurements["navigation"]["textDocument/completion"]
    navigation = [row for rows in measurements["navigation"].values() for row in rows]
    scans = sum(row["workspace_discovery_count"] for row in navigation)
    probes = None
    if all(row["disk_probes"] is not None for row in navigation):
        probes = sum(row["disk_probes"] for row in navigation)
    print(f"{len(navigation)} measured navigation edits, {scans} full discoveries, "
          f"{probes if probes is not None else 'unavailable'} disk probes")
    hits = sum(row["source_cache"]["hits"] for row in navigation)
    misses = sum(row["source_cache"]["misses"] for row in navigation)
    print(f"Sema parse cache across navigation edits: {hits} hits, {misses} misses")
    checks = {
        "didChange ingestion (< 5 ms)": [row["text_ingestion_ms"] for row in navigation],
        "Overlay inspection": [row["overlay_inspection_ms"] for row in navigation if row["overlay_inspection_ms"] is not None],
        "Full discovery": [row["workspace_discovery_ms"] for row in navigation if row["workspace_discovery_count"]],
        "Projection assembly": [row["projection_assembly_ms"] for row in navigation],
        "Semantic preparation": [row["semantic_preparation_ms"] for row in navigation],
        **{f"{method} after edit (< 30 ms)": [row["rtt_ms"] for row in rows] for method, rows in measurements["navigation"].items()},
        "completionItem/resolve (documentation)": measurements["resolve"],
        **{f"{method} (< 100 ms)": rows for method, rows in measurements["cross_file"].items()},
        "semanticTokens/full/delta": measurements["delta"],
        "Lane 2 compute (< 100 ms)": [row["diagnostic_compute_ms"] for row in completion],
        f"Lane 2 edit→diagnostic (< {settings['debounce_ms'] + 100} ms)": [row["diagnostic_end_to_end_ms"] for row in completion],
        "Repair confirmation (upper bound)": [row["repair"]["clean_confirmed_ms"] for row in completion],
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
    parser.add_argument("--binary", type=Path, default=DEFAULT_BINARY)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--files", type=int, choices=(36, 200, 500, 1500), required=True,
                        help="36 for a dry run, 200 for iteration, 500/1500 for acceptance")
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
    binary = args.binary.resolve()
    with binary.open("rb") as image:
        binary_sha256 = hashlib.file_digest(image, "sha256").hexdigest()
    root = output / f"project-{args.files}"
    work = generate(root, args.files, LINES_PER_FILE)
    print(f"{work.files} authored files, {work.lines} LOC, {work.byte_count} UTF-8 bytes; {PACKAGES} packages", flush=True)
    client = Client(binary, root, output, args.debounce_ms, args.timeout, args.check_threads)
    measurements = {}
    try:
        measurements["cold"] = cold(client, work)
        print("Cold discovery and workspace symbol oracle complete", flush=True)
        probe = Probe(client, work)
        measurements["did_open"] = probe.open()
        if args.profile_window:
            print(f"Server PID {client.process.pid}. Navigating in {args.profile_window:g} s.", flush=True)
            time.sleep(args.profile_window)
        measurements["navigation"] = measure_navigation(probe, args.samples, args.warmup)
        print(f"Body-edit navigation complete, {probe.documents} source documents in the changed context", flush=True)
        measurements["cross_file"], references = cross_file(probe, args.samples, args.warmup)
        print("Cross-file query oracles complete", flush=True)
        measurements["delta"] = probe.tokens(args.samples, args.warmup)
        print("Raw semantic-token delta oracle complete", flush=True)
        measurements["workspace_check"] = workspace_check(probe, args.samples)
        print("Save-triggered workspace check complete", flush=True)
        measurements["cancel"] = cancel_requests(client, references, args.samples)
        measurements["resolve"] = measure_resolve(probe, args.samples, args.warmup)
        windows_peak = windows_working_set(client.process.pid)[1] if sys.platform == "win32" else None
        client.finish()
    finally:
        client.close()
    result = {
        "settings": {
            "files": work.files, "lines": work.lines, "byte_count": work.byte_count,
            "packages": PACKAGES, "projected_probe_documents": probe.documents,
            "samples": args.samples, "warmup": args.warmup, "debounce_ms": args.debounce_ms,
            "check_threads": args.check_threads, "binary": str(binary), "binary_sha256": binary_sha256,
            "platform": platform.platform(), "machine": platform.machine(),
        },
        "measurements": measurements,
        "peak_rss_mib": windows_peak if sys.platform == "win32" else peak_rss_mib(),
    }
    (output / "measurements.json").write_text(json.dumps(result, indent=2), encoding="utf-8")
    format_summary(result)


if __name__ == "__main__":
    main()
