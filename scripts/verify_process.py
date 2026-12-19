"""Bounded Linux subprocesses for the verification campaigns."""

from __future__ import annotations

import contextlib
import json
import os
import shutil
import signal
import subprocess
import time
from dataclasses import dataclass
from pathlib import Path

MIB = 1024 * 1024
LOG_LIMIT = 4 * MIB


@dataclass(frozen=True)
class Result:
    status: str
    code: int
    seconds: float
    log: Path

    def output(self) -> str:
        return self.log.read_text(encoding="utf-8", errors="replace")


def run(command, root, log, timeout, *, env=None, free_mib=0, limit=None) -> Result:
    """Run one fresh process group and reap it on limits, interruption or exit."""
    started = time.monotonic()
    status = "exited"
    with log.open("wb") as output:
        child = subprocess.Popen(
            command, cwd=root, env=env, stdout=output, stderr=subprocess.STDOUT,
            stdin=subprocess.DEVNULL, start_new_session=True,
        )
        try:
            while child.poll() is None:
                if time.monotonic() - started >= timeout:
                    status = "timeout"
                    break
                if os.fstat(output.fileno()).st_size > LOG_LIMIT:
                    status = "log-limit"
                    break
                if shutil.disk_usage(log.parent).free < free_mib * MIB:
                    status = "free-space"
                    break
                if limit is not None:
                    reason = limit()
                    if reason:
                        status = reason
                        break
                try:
                    child.wait(timeout=0.25)
                except subprocess.TimeoutExpired:
                    pass
        finally:
            # A wrapper can exit before its own children. The process group
            # keeps those workers subject to the supervisor's deadline too.
            with contextlib.suppress(ProcessLookupError):
                os.killpg(child.pid, signal.SIGKILL)
            child.wait()
        if os.fstat(output.fileno()).st_size > LOG_LIMIT:
            output.truncate(LOG_LIMIT)
            status = "log-limit"
    return Result(status, child.returncode, round(time.monotonic() - started, 3), log)


def read_json(path: Path, default):
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except FileNotFoundError:
        return default


def write_json(path: Path, value) -> None:
    pending = path.with_suffix(".tmp")
    with pending.open("w", encoding="utf-8") as output:
        json.dump(value, output, indent=2, sort_keys=True)
        output.write("\n")
        output.flush()
        os.fsync(output.fileno())
    pending.replace(path)
