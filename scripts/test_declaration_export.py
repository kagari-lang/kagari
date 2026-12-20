#!/usr/bin/env python3
"""Exercise the Host exporter and analyzer as independent, already-built processes.

Build with:
    cargo build -p kagari --example export_declarations
    cargo build -p kagari-analyzer --bin kagari-analyzer
Run with:
    uv run python scripts/test_declaration_export.py
"""

import argparse
import json
import math
import os
import queue
import shutil
import subprocess
import tempfile
import threading
import time
from contextlib import contextmanager
from fnmatch import fnmatch
from pathlib import Path
from urllib.parse import urlsplit
from urllib.request import url2pathname

REPO = Path(__file__).resolve().parents[1]
FIXTURES = REPO / "crates/kagari/tests/fixtures/declaration_export"
DEFAULT_OUTPUT = Path("target/kagari/declarations")
PACKAGE_ROOT = "acme-game.kgr"
API = "acme-game/api.kgr"
AUTHORED_API = "// Authored API: 雪\r\n\r\npub native fn number() -> i32;\r\n".encode("utf-8")
AUTHORED_ROOT = b"pub native fn retained() -> i32;\n"
SYNTAX_ERROR = ("invalid declaration syntax", "acme-game::api")
NUMBER = "game::api::number"
WATCH_METHOD = "workspace/didChangeWatchedFiles"
CREATED, CHANGED, DELETED = 1, 2, 3  # LSP FileChangeType, not WatchKind flags.
MANIFEST = """\
[package]
name = "declaration-client"
version = "1.0.0"
root = "src/lib.kgr"

[dependencies]
game = { package = "acme-game", host = "acme-game" }
"""


def require(condition, message):
    if not condition:
        raise AssertionError(message)


def read_lsp(stdout, replies):
    try:
        while True:
            headers = {}
            for line in iter(stdout.readline, b"\r\n"):
                if not line:
                    raise EOFError("analyzer stdout closed")
                name, value = line.split(b":", 1)
                key = name.strip().lower()
                require(key not in headers, f"duplicate LSP header {key!r}")
                headers[key] = value.strip()
            length = int(headers[b"content-length"])
            require(0 < length <= 4 * 1024 * 1024, f"invalid LSP body length: {length}")
            body = stdout.read(length)
            require(len(body) == length, "truncated LSP body")
            replies.put(json.loads(body))
    except Exception as error:
        replies.put(error)


def profile_path(output):
    name = "std-profile.toml"
    return output.with_name(name if output.name == "declarations" else f"{output.name}.{name}")


def watch_path(glob, project, relative_patterns):
    base = project
    if isinstance(glob, dict):
        require(relative_patterns, f"relative watcher pattern without client support: {glob}")
        uri = glob["baseUri"]
        uri = urlsplit(uri["uri"] if isinstance(uri, dict) else uri)
        require(uri.scheme == "file" and not (uri.netloc or uri.query or uri.fragment),
                f"expected local watcher base: {uri}")
        base = Path(url2pathname(uri.path))
        glob = glob["pattern"]
        require(not Path(glob).anchor, f"expected relative watcher pattern: {glob}")
    path = base / glob
    require(path.is_absolute() and ".." not in path.parts, f"invalid watcher path: {path}")
    return path


def matches_parts(pattern, path):
    # Match path components, not separators; ** can span zero or more directories.
    if not pattern or not path:
        return not pattern and not path
    if pattern[0] == "**":
        return (len(pattern) == 1 or matches_parts(pattern[1:], path)
                or matches_parts(pattern, path[1:]))
    return fnmatch(path[0], pattern[0]) and matches_parts(pattern[1:], path[1:])


class LspClient:
    def __init__(self, process, timeout, project, relative_patterns):
        self.stdin = process.stdin
        self.timeout = timeout
        self.replies = queue.Queue()
        self.pending_diagnostics = {}
        self.project = project
        self.output = None  # Registration is only valid after initialized.
        self.relative_patterns = relative_patterns
        self.registrations = {}
        self.next_id = 0
        # Blocking pipe reads run off-thread so deadlines work on Windows too.
        self.reader = threading.Thread(
            target=read_lsp, args=(process.stdout, self.replies), daemon=True
        )
        self.reader.start()

    def send(self, **fields):
        body = json.dumps({"jsonrpc": "2.0", **fields}).encode("utf-8")
        self.stdin.write(f"Content-Length: {len(body)}\r\n\r\n".encode("ascii") + body)
        self.stdin.flush()

    def receive(self, deadline, waiting_for):
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise TimeoutError(f"timed out waiting for {waiting_for}")
        try:
            message = self.replies.get(timeout=remaining)
        except queue.Empty:
            raise TimeoutError(f"timed out waiting for {waiting_for}") from None
        if isinstance(message, Exception):
            raise RuntimeError(f"could not read {waiting_for}: {message}") from message
        require(message.get("jsonrpc") == "2.0", f"invalid JSON-RPC message: {message}")
        method = message.get("method")
        if method in ("client/registerCapability", "client/unregisterCapability"):
            require(self.output is not None and "id" in message, f"unexpected watcher request: {message}")
            if method == "client/registerCapability":
                for registration in message["params"]["registrations"]:
                    self.register(registration)
            else:
                # LSP 3.x specifies this misspelling on the wire.
                for registration in message["params"]["unregisterations"]:
                    self.unregister(registration)
            self.send(id=message["id"], result=None)
            return None
        if message.get("method") == "textDocument/publishDiagnostics" and "id" not in message:
            params = message["params"]
            self.pending_diagnostics[params["uri"]] = params
            return None
        return message

    def request(self, method, params=None):
        self.next_id += 1
        self.send(id=self.next_id, method=method, params=params)
        deadline = time.monotonic() + self.timeout
        while True:
            response = self.receive(deadline, method)
            if response is None:
                continue
            require(response.get("id") == self.next_id, f"unexpected {method} reply: {response}")
            require(
                "result" in response and "error" not in response,
                f"{method} failed: {response}",
            )
            return response["result"]

    def notify(self, method, params=None):
        self.send(method=method, params=params)

    def register(self, registration):
        key = registration["id"]
        require(registration["method"] == WATCH_METHOD and isinstance(key, str)
                and key not in self.registrations, f"unexpected or repeated registration: {registration}")
        if key == "kagari-format-options-watch":
            require(registration["registerOptions"]["watchers"] == [{"globPattern": "**/Kagari.tools.toml"}],
                    f"unexpected formatting watcher: {registration}")
            return
        missing = next((p for p in reversed(self.output.parents)
                        if p.is_relative_to(self.project) and not p.exists()), None)
        watchers = []
        for watcher in registration["registerOptions"]["watchers"]:
            path = watch_path(watcher["globPattern"], self.project, self.relative_patterns)
            if missing is not None:
                require(path == missing, f"expected exact first missing ancestor {missing}, got {path}")
            else:
                require(path.is_relative_to(self.output) or path == profile_path(self.output),
                        f"unexpected declaration watcher {path}")
            watchers.append((path, watcher.get("kind", 7)))
        require(watchers, f"empty watcher registration: {registration}")
        self.registrations[key] = watchers

    def unregister(self, registration):
        key = registration["id"]
        require(registration["method"] == WATCH_METHOD and key in self.registrations,
                f"unknown watcher unregistration: {registration}")
        removed = self.registrations.pop(key)
        if any(path in self.output.parents for path, _ in removed):
            require(self.tree_covered(), f"retired ancestor {key} before installing final tree watches")

    def watches(self, path, event):
        return any(kind & (1 << (event - 1)) and matches_parts(pattern.parts, path.parts)
                   for watchers in self.registrations.values() for pattern, kind in watchers)

    def tree_covered(self):
        # Probe future names too: watching only the files present at startup is insufficient.
        files = [self.output / name for name in (PACKAGE_ROOT, API, "future/sub/module.kgr")]
        files.append(profile_path(self.output))
        events = [(self.output, event) for event in (CREATED, DELETED)]
        events.extend((path, event) for path in files for event in (CREATED, CHANGED, DELETED))
        return all(self.watches(path, event) for path, event in events)

    def await_watches(self, ready, description):
        deadline = time.monotonic() + self.timeout
        while not ready():
            waiting = f"{description}; active registrations: {self.registrations}"
            message = self.receive(deadline, waiting)
            require(message is None, f"unexpected message awaiting {waiting}: {message}")

    def watched(self, path, event):
        require(self.watches(path, event), f"unregistered watched-file event {event}: {path}")
        self.notify(WATCH_METHOD, {"changes": [{"uri": path.as_uri(), "type": event}]})

    def open(self, path, text):
        self.notify("textDocument/didOpen", {
            "textDocument": {
                "uri": path.as_uri(),
                "languageId": "kagari",
                "version": 1,
                "text": text,
            },
        })

    def change(self, path, text, version):
        self.notify("textDocument/didChange", {
            "textDocument": {"uri": path.as_uri(), "version": version},
            "contentChanges": [{"text": text}],
        })

    def diagnostics(self, *documents):
        expected = {path.as_uri(): version for path, version in documents}
        deadline = time.monotonic() + self.timeout
        # A raced publication can still carry the prior editor version.
        while missing := {uri for uri, version in expected.items()
                          if uri not in self.pending_diagnostics
                          or self.pending_diagnostics[uri].get("version") != version}:
            message = self.receive(deadline, f"diagnostics for {sorted(missing)}")
            require(message is None, f"unexpected message while awaiting diagnostics: {message}")
        results = []
        for uri, version in expected.items():
            params = self.pending_diagnostics.pop(uri)
            require(params.get("version") == version, f"wrong diagnostic version: {params}")
            results.append(params["diagnostics"])
        return results

    def definition(self, path, text, call):
        name = call.rpartition("::")[2]
        offset = text.rindex(call + "(") + len(call) - len(name)
        return self.request("textDocument/definition", {
            "textDocument": {"uri": path.as_uri()},
            "position": position(text, offset),
        })


@contextmanager
def analyzer(exe, project, timeout, output=None, *, relative_patterns=True):
    with tempfile.TemporaryFile() as stderr, subprocess.Popen(
        [exe], cwd=project, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=stderr
    ) as process:
        client = LspClient(process, timeout, project, relative_patterns)
        try:
            watched = {"dynamicRegistration": output is not None}
            if relative_patterns:
                watched["relativePatternSupport"] = True
            initialized = client.request("initialize", {
                "processId": os.getpid(), "rootUri": project.as_uri(),
                "capabilities": {"workspace": {"didChangeWatchedFiles": watched}},
            })
            capabilities = initialized["capabilities"]
            require(
                capabilities.get("definitionProvider") is True,
                f"no project definition support: {initialized}",
            )
            require(
                capabilities.get("positionEncoding") == "utf-16",
                f"unexpected encoding: {initialized}",
            )
            client.notify("initialized", {})
            client.output = output
            yield client
            require(client.request("shutdown") is None, "shutdown did not return null")
            client.notify("exit")
            require(process.wait(timeout=timeout) == 0, f"analyzer exited {process.returncode}")
        except Exception as error:
            if process.poll() is None:
                process.kill()
                process.wait(timeout=timeout)
            stderr.seek(0)
            log = stderr.read().decode("utf-8", errors="replace").strip()
            suffix = f"\nanalyzer stderr:\n{log}" if log else ""
            raise RuntimeError(f"{project.name}: {error}{suffix}") from error
        finally:
            if process.poll() is None:
                process.kill()
                process.wait(timeout=timeout)
            client.reader.join(timeout=timeout)


def run_export(exe, cwd, timeout, mode, manifest=None, *, expected_error=()):
    args = [exe, mode] if manifest is None else [exe, mode, manifest]
    result = subprocess.run(args, cwd=cwd, capture_output=True, timeout=timeout)
    stderr = result.stderr.decode("utf-8", errors="replace")
    if expected_error:
        require(
            result.returncode != 0 and all(part in stderr.lower() for part in expected_error),
            f"expected export failure mentioning {expected_error} (exit {result.returncode}): {stderr}",
        )
    else:
        require(result.returncode == 0, f"exporter {mode} exited {result.returncode}: {stderr}")


def position(text, offset):
    prefix = text[:offset]
    line_prefix = prefix.rpartition("\n")[2]
    return {"line": prefix.count("\n"), "character": len(line_prefix.encode("utf-16-le")) // 2}


def expect_definition(location, target, text, name):
    require(isinstance(location, dict), f"expected definition of {name} in {target}, got {location}")
    uri = urlsplit(location["uri"])
    require(
        uri.scheme == "file" and not (uri.netloc or uri.query or uri.fragment)
        and Path(url2pathname(uri.path)) == target,
        f"definition of {name} returned {location['uri']}, wanted {target.as_uri()}",
    )
    start = text.index(f"fn {name}(") + len("fn ")
    expected = {"start": position(text, start), "end": position(text, start + len(name))}
    require(location["range"] == expected, f"definition of {name}: {location['range']} != {expected}")


def expect_clean(client, *documents):
    diagnostics = client.diagnostics(*documents)
    require(not any(diagnostics), f"unexpected diagnostics for {documents}: {diagnostics}")


def expect_missing_number(diagnostics, text):
    offset = text.index(NUMBER) + len("game::api::")
    token_start = position(text, offset)
    token_end = position(text, offset + len("number"))

    def coordinates(pos):
        return pos["line"], pos["character"]

    require(any(
        item.get("severity") == 1
        and item.get("code") == "E0101"
        and NUMBER in item["message"]
        and coordinates(item["range"]["start"]) <= coordinates(token_start)
        and coordinates(item["range"]["end"]) >= coordinates(token_end)
        for item in diagnostics
    ), f"expected unresolved {NUMBER} at {token_start}, got {diagnostics}")


def write_project(project, root_fixture, output=None):
    (project / "src").mkdir(parents=True)
    override = f'declarations_dir = "{output.as_posix()}"\n\n' if output else ""
    (project / "Kagari.toml").write_text(override + MANIFEST, encoding="utf-8")
    root = project / "src/lib.kgr"
    root.write_bytes((FIXTURES / root_fixture).read_bytes())
    return root, root.read_text(encoding="utf-8")


def published_files(output):
    return {
        path.relative_to(output).as_posix(): path.read_bytes()
        for path in output.rglob("*")
        if path.is_file()
    }


def check_lifecycle(exporter, analyzer_exe, project, timeout):
    directory = Path("host declarations")
    root, text = write_project(project, "lib.kgr", directory)
    extra = root.with_name("extra.kgr")
    extra.write_bytes((FIXTURES / "extra.kgr").read_bytes())
    saved = extra.read_text(encoding="utf-8")
    draft = (FIXTURES / "draft.kgr").read_text(encoding="utf-8")
    output = project / directory
    api, retained = output / API, output / PACKAGE_ROOT
    # An explicit manifest must never fall back to the valid one in the working directory.
    bad_project = project.parent / "broken"
    bad_project.mkdir()
    bad_manifest = bad_project / "Kagari.toml"
    for contents in (None, b'declarations_dir = "do not publish"\n[package\n'):
        if contents is not None:
            bad_manifest.write_bytes(contents)
        run_export(exporter, project, timeout, "initial", bad_manifest, expected_error=("kagari.toml",))
        require(set(bad_project.iterdir()) == ({bad_manifest} if contents is not None else set()),
                "failed export wrote beside the rejected manifest")
        if contents is not None:
            require(bad_manifest.read_bytes() == contents, "failed export changed the rejected manifest")
        require(not output.exists() and not (project / DEFAULT_OUTPUT).exists(),
                "failed export fell back to the working directory")

    manifest = Path(project.name) / "Kagari.toml"
    run_export(exporter, project.parent, timeout, "invalid-syntax", manifest, expected_error=SYNTAX_ERROR)
    require(not output.exists() and not (project / DEFAULT_OUTPUT).exists(),
            "invalid syntax created an export tree")
    run_export(exporter, project.parent, timeout, "initial", manifest)
    require(not (project / DEFAULT_OUTPUT).exists(), "configured export also wrote to the default tree")
    first = published_files(output)
    require(first == {PACKAGE_ROOT: AUTHORED_ROOT, API: AUTHORED_API},
            f"export did not preserve the authored files and bytes: {first}")
    api_text = first[API].decode("utf-8")

    with analyzer(analyzer_exe, project, timeout, output, relative_patterns=False) as client:
        client.open(root, text)
        expect_clean(client, (root, 1))
        expect_definition(client.definition(root, text, NUMBER), api, api_text, "number")

        # This project member was discovered via `mod extra;`, but only now becomes open.
        client.open(extra, saved)
        # Unchanged diagnostics are coalesced. Wait only for newly opened or changed versions.
        expect_clean(client, (extra, 1))
        client.change(extra, draft, 2)
        expect_clean(client, (extra, 2))
        expect_definition(client.definition(extra, draft, NUMBER), api, api_text, "number")

        # Initial queries need not wait for registration, but a client cannot deliver
        # a filesystem event until the corresponding watcher is installed.
        client.await_watches(client.tree_covered, "declaration tree watches")
        # A content-only change moves the definition without changing its identity.
        api.write_bytes(b"\n" + first[API])
        client.watched(api, CHANGED)
        expect_definition(client.definition(root, text, NUMBER), api, "\n" + api_text, "number")

        # The editor's bytes win even for an exported file. Diagnostics use its
        # editor version, and a disk rescan changes only the hidden base.
        api_draft = "\n\n" + api_text
        client.open(api, api_draft)
        expect_clean(client, (api, 1))
        draft_with_error = api_draft + "\npub fn broken() -> i32 { true }\n"
        client.change(api, draft_with_error, 2)
        [api_diagnostics] = client.diagnostics((api, 2))
        require(not any(client.pending_diagnostics.get(path.as_uri(), {}).get("diagnostics")
                        for path in (root, extra)),
                "an unrelated error in the export changed its callers' diagnostics")
        require(any(item.get("severity") == 1 and "i32" in item["message"]
                    for item in api_diagnostics),
                f"expected the draft's return type error, got {api_diagnostics}")
        api.write_bytes(first[API])
        client.watched(api, CHANGED)
        expect_definition(client.definition(root, text, NUMBER), api, draft_with_error, "number")
        client.notify("textDocument/didClose", {"textDocument": {"uri": api.as_uri()}})
        expect_clean(client, (api, None))
        expect_definition(client.definition(root, text, NUMBER), api, api_text, "number")

        # Deliver only the directory event on each side of the missing-tree interval.
        shutil.rmtree(output)
        client.watched(output, DELETED)
        for diagnostics, source in zip(client.diagnostics((root, 1), (extra, 2)), (text, draft)):
            expect_missing_number(diagnostics, source)
        require(client.definition(root, text, NUMBER) is None, "deleted tree still resolves")

        run_export(exporter, project.parent, timeout, "initial", manifest)
        client.watched(output, CREATED)
        expect_clean(client, (root, 1), (extra, 2))
        for path, source in ((root, text), (extra, draft)):
            expect_definition(client.definition(path, source, NUMBER), api, api_text, "number")
        expect_definition(client.definition(extra, draft, "draft_bonus"), extra, draft, "draft_bonus")

        client.await_watches(client.tree_covered, "recreated declaration tree watches")
        run_export(exporter, project.parent, timeout, "remove", manifest)
        last = published_files(output)
        require(last == {PACKAGE_ROOT: first[PACKAGE_ROOT]}, f"wrong files after removal: {list(last)}")
        client.watched(api, DELETED)
        root_diagnostics, draft_diagnostics = client.diagnostics((root, 1), (extra, 2))
        expect_missing_number(root_diagnostics, text)
        expect_missing_number(draft_diagnostics, draft)
        require(client.definition(extra, draft, NUMBER) is None, "removed definition still resolves")
        # Resolve a symbol that exists only in the unsaved buffer at its unsaved range.
        expect_definition(client.definition(extra, draft, "draft_bonus"), extra, draft, "draft_bonus")
        require(extra.read_text(encoding="utf-8") == saved, "draft was written to disk")

    # Equal bytes alone would not detect deletion and rewriting of the old file.
    before = retained.stat()
    for mode, error in (("invalid", ("duplicate", "acme-game::api")), ("invalid-syntax", SYNTAX_ERROR)):
        run_export(exporter, project.parent, timeout, mode, manifest, expected_error=error)
        require(published_files(output) == last, f"{mode} changed the last published set")
        after = retained.stat()
        require(os.path.samestat(before, after) and before.st_mtime_ns == after.st_mtime_ns,
                f"{mode} replaced or rewrote the retained file")
    with analyzer(analyzer_exe, project, timeout) as fresh:
        fresh.open(root, text)
        expect_missing_number(fresh.diagnostics((root, 1))[0], text)
        fresh.open(extra, saved)
        [saved_diagnostics] = fresh.diagnostics((extra, 1))
        require(not saved_diagnostics, f"retained API produced diagnostics: {saved_diagnostics}")
        expect_definition(
            fresh.definition(extra, saved, "game::retained"),
            retained, last[PACKAGE_ROOT].decode("utf-8"), "retained",
        )
    print("PASS: exact bytes, watched changes, dirty navigation, and pre-write duplicate/syntax rejection")


def check_rootless(exporter, analyzer_exe, project, timeout):
    root, text = write_project(project, "number.kgr")
    (project / ".gitignore").write_text("/target/\n", encoding="utf-8")
    ancestor = project / "target"
    require(not ancestor.exists(), f"first export must start without {ancestor}")
    output = project / DEFAULT_OUTPUT
    with analyzer(analyzer_exe, project, timeout, output) as client:
        client.open(root, text)
        expect_missing_number(client.diagnostics((root, 1))[0], text)
        client.await_watches(lambda: client.watches(ancestor, CREATED), f"exact watch for {ancestor}")
        initial_ids = set(client.registrations)
        # Let the post-registration rescan finish before exporting. Only the ancestor
        # creation (not a startup race or a fabricated child event) can reveal the API.
        require(client.definition(root, text, NUMBER) is None, "definition exists before first export")
        run_export(exporter, project, timeout, "rootless")
        files = published_files(output)
        require(files.keys() == {API}, f"rootless export has unexpected files: {list(files)}")
        client.watched(ancestor, CREATED)
        client.await_watches(
            lambda: client.tree_covered() and initial_ids.isdisjoint(client.registrations),
            "final declaration watches and retirement of the missing-ancestor watch",
        )
        require(not client.watches(ancestor, CREATED), "retired ancestor still watched")
        expect_clean(client, (root, 1))
        expect_definition(
            client.definition(root, text, NUMBER), output / API, files[API].decode("utf-8"), "number"
        )
    print("PASS: first rootless export discovered from exact ignored-ancestor creation and re-registration")


def check_standard_prelude(analyzer_exe, project, timeout):
    fixture = REPO / "crates/kagari-analyzer/tests/fixtures/standard-disk.kgr"
    root, text = write_project(project, fixture)
    output = project / DEFAULT_OUTPUT
    settings = profile_path(output)
    settings.parent.mkdir(parents=True)
    with analyzer(analyzer_exe, project, timeout, output) as client:
        client.open(root, text)
        expect_clean(client, (root, 1))
        location = client.definition(root, text, "len")
        array = Path(url2pathname(urlsplit(location["uri"]).path))
        require(array.parts[-2:] == ("core", "array.kgr") and not array.is_relative_to(project),
                f"unexpected library cache path {array}")
        array_text = (REPO / "library/core/core/array.kgr").read_text(encoding="utf-8")
        require(array.read_text(encoding="utf-8") == array_text, "incorrect cached array source")
        expect_definition(location, array, array_text, "len")
        draft = "// Unsaved client edit\n" + text
        client.change(root, draft, 2)
        expect_clean(client, (root, 2))
        client.await_watches(client.tree_covered, "declaration tree watches")

        settings.write_text("modules = []", encoding="utf-8")
        client.watched(settings, CREATED)
        [diagnostics] = client.diagnostics((root, 2))
        require(any("String" in item["message"] for item in diagnostics),
                f"expected missing prelude names, got {diagnostics}")

        settings.unlink()
        client.watched(settings, DELETED)
        expect_clean(client, (root, 2))
        expect_definition(client.definition(root, draft, "len"), array, array_text, "len")
        require(root.read_text(encoding="utf-8") == text, "refresh wrote the unsaved draft to disk")

    # A bad first profile still needs an active watcher for its repair.
    settings.write_text('modules = ["missing"]', encoding="utf-8")
    with analyzer(analyzer_exe, project, timeout, output) as client:
        client.await_watches(client.tree_covered, "watch on malformed startup profile")
        settings.write_text('modules = ["json"]', encoding="utf-8")
        client.watched(settings, CHANGED)
        client.open(root, text)
        expect_clean(client, (root, 1))
        expect_definition(client.definition(root, text, "len"), array, array_text, "len")

    print("PASS: embedded prelude works without an export and follows watched profile changes")


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument(
        "--target-dir", type=Path, default=REPO / "target",
        help="Cargo target directory (debug profile)",
    )
    parser.add_argument("--exporter", type=Path, help="path to the built export_declarations example")
    parser.add_argument("--analyzer", type=Path, help="path to the built kagari-analyzer binary")
    parser.add_argument(
        "--timeout", type=float, default=30, help="seconds per invocation or LSP wait (default: 30)"
    )
    args = parser.parse_args()
    if not math.isfinite(args.timeout) or args.timeout <= 0:
        parser.error("--timeout must be finite and positive")
    suffix = ".exe" if os.name == "nt" else ""
    debug = args.target_dir / "debug"
    exporter = (args.exporter or debug / "examples" / f"export_declarations{suffix}").resolve()
    analyzer_exe = (args.analyzer or debug / f"kagari-analyzer{suffix}").resolve()
    for exe in (exporter, analyzer_exe):
        if not exe.is_file():
            parser.error(f"built executable not found: {exe}")

    with tempfile.TemporaryDirectory(prefix="kagari declaration export ") as directory:
        scratch = Path(directory).resolve()
        compile_project = scratch / "compile"
        compile_project.mkdir()
        run_export(exporter, compile_project, args.timeout, "verify-no-export")
        require(not list(compile_project.iterdir()), "authored provider compilation created files")
        print("PASS: authored provider compiled and executed with no declaration export")
        check_lifecycle(exporter, analyzer_exe, scratch / "lifecycle", args.timeout)
        check_rootless(exporter, analyzer_exe, scratch / "rootless", args.timeout)
        check_standard_prelude(analyzer_exe, scratch / "standard", args.timeout)


if __name__ == "__main__":
    main()
