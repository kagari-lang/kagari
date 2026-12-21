"""Single-owner process measurement used by the scale drivers."""

from dataclasses import dataclass
import os
import subprocess
import tempfile
import time

from hot_startup import finish


@dataclass
class Result:
    status: int
    wall_ns: int
    peak_bytes: int
    cpu_ns: int | None
    stdout: str
    stderr: str


def execute(command, *, cwd=None, env=None):
    # Regular files cannot fill a pipe. Neither communicate nor poll may reap
    # before wait4. Stop only this child on cancellation, even in a shared shell.
    with tempfile.TemporaryFile(dir="target") as out, tempfile.TemporaryFile(dir="target") as err:
        start = time.perf_counter_ns()
        with subprocess.Popen(command, cwd=cwd, env=env, stdout=out, stderr=err,
                              start_new_session=os.name == "posix") as child:
            try:
                peak = finish(child)
            except BaseException:
                if child.returncode is None:
                    child.kill()
                    child.wait()
                raise
            elapsed = time.perf_counter_ns() - start
            out.seek(0)
            err.seek(0)
            return Result(child.returncode, elapsed, peak, getattr(child, "cpu_ns", None),
                          out.read().decode(errors="replace"), err.read().decode(errors="replace"))
