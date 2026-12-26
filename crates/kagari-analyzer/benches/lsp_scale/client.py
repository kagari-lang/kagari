"""A synchronous measuring peer with one background LSP frame reader."""

import collections
import json
import queue
import subprocess
import threading
import time


def now_ms():
    return time.perf_counter_ns() / 1_000_000


def frame(message):
    data = json.dumps(message, separators=(",", ":"), ensure_ascii=False).encode()
    return f"Content-Length: {len(data)}\r\n\r\n".encode() + data


def notification(method, params):
    return {"jsonrpc": "2.0", "method": method, "params": params}


class Client:
    def __init__(self, binary, root, output, debounce, timeout, check_threads):
        self.trace_path = output / "trace.jsonl"
        self.trace_path.write_text("")
        self.stderr = (output / "stderr.log").open("wb")
        self.wire = (output / "wire.jsonl").open("w", encoding="utf-8")
        self.process = subprocess.Popen(
            [
                str(binary), "--stdio", "--trace", str(self.trace_path),
                "--debounce-ms", str(debounce), "--max-check-threads", str(check_threads),
            ],
            cwd=root,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=self.stderr,
        )
        self.timeout = timeout
        self.origin = now_ms()
        self.serial = 0
        self.pending = queue.Queue()
        self.replies = {}
        self.diagnostics = collections.defaultdict(list)
        self.progress = collections.defaultdict(list)
        self.reader = threading.Thread(target=self.read, daemon=True)
        self.reader.start()
        self.trace_reader = self.trace_path.open("rb")
        self.trace_tail = b""
        self.trace = []

    def read(self):
        try:
            while header := self.process.stdout.readline():
                length = None
                while header not in (b"\r\n", b"\n"):
                    if header.lower().startswith(b"content-length:"):
                        length = int(header.split(b":", 1)[1])
                    header = self.process.stdout.readline()
                    if not header:
                        raise ValueError("EOF in an LSP frame header")
                if length is None:
                    raise ValueError("LSP frame has no Content-Length")
                full = self.process.stdout.read(length)
                if len(full) != length:
                    raise ValueError("EOF in an LSP frame body")
                arrived = now_ms()
                self.pending.put((arrived, json.loads(full)))
        except Exception as error:
            self.pending.put(error)
        finally:
            self.pending.put(EOFError("LSP server closed stdout"))

    def log(self, direction, stamp, message):
        json.dump({"direction": direction, "ms": stamp - self.origin, "message": message}, self.wire, ensure_ascii=False)
        self.wire.write("\n")

    def send(self, *messages):
        raw = b"".join(map(frame, messages))
        sent = now_ms()
        self.process.stdin.write(raw)
        self.process.stdin.flush()
        for message in messages:
            self.log("sent", sent, message)
        return sent

    def receive(self):
        result = self.pending.get(timeout=self.timeout)
        if isinstance(result, Exception):
            raise result
        arrived, message = result
        self.log("received", arrived, message)
        kind = message.get("method")
        if kind == "window/workDoneProgress/create":
            self.send({"jsonrpc": "2.0", "id": message["id"], "result": None})
        elif kind == "$/progress":
            params = message["params"]
            self.progress[params["token"]].append((arrived, params["value"]))
        elif kind == "textDocument/publishDiagnostics":
            params = message["params"]
            key = params["uri"], params.get("version")
            self.diagnostics[key].append((arrived, params["diagnostics"]))
        elif "id" in message:
            assert message["id"] not in self.replies, message
            self.replies[message["id"]] = arrived, message

    def request(self, method, params):
        self.serial += 1
        return {"id": self.serial, **notification(method, params)}

    def response(self, request, error=None):
        request_id = request["id"]
        while request_id not in self.replies:
            self.receive()
        arrived, message = self.replies.pop(request_id)
        if error is not None:
            assert message.get("error", {}).get("code") == error, message
            return arrived, message["error"]
        assert "result" in message, message
        return arrived, message["result"]

    def call(self, method, params):
        request = self.request(method, params)
        sent = self.send(request)
        received, result = self.response(request)
        return received - sent, result

    def wait_publication(self, uri, version, accept=None):
        key = uri, version
        while True:
            publications = self.diagnostics.pop(key, ())
            if publications and accept is None:
                return publications[-1]
            for arrived, diagnostics in publications:
                if accept(diagnostics):
                    return arrived, diagnostics
            self.receive()

    def wait_progress(self, kind, token=None):
        while True:
            for name, events in self.progress.items():
                if token is None or name == token:
                    for arrived, value in events:
                        if value["kind"] == kind:
                            return name, arrived, value
            self.receive()

    def read_trace(self):
        # A trace read can race an append, particularly while waiting for clean diagnostics.
        lines = (self.trace_tail + self.trace_reader.read()).split(b"\n")
        self.trace_tail = lines.pop()
        self.trace.extend(map(json.loads, lines))
        return len(self.trace)

    def finish(self):
        _, result = self.call("shutdown", None)
        assert result is None
        self.send(notification("exit", None))
        assert self.process.wait(timeout=self.timeout) == 0

    def close(self):
        if self.process.poll() is None:
            self.process.kill()
            self.process.wait()
        self.reader.join(timeout=1)
        self.process.stdin.close()
        self.process.stdout.close()
        self.trace_reader.close()
        self.stderr.close()
        self.wire.close()
