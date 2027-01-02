"""Durable attempts and machine observations. No project outputs are stored in the journal."""

import hashlib
import json
import os
from pathlib import Path
import platform
import shutil
import statistics
import subprocess
import sys
import threading
import time
import traceback


def read(path):
    return json.loads(path.read_text(encoding="utf8"))


def save(path, data):
    tmp = path.with_suffix(".tmp")
    with tmp.open("w", encoding="utf8") as f:
        json.dump(data, f, ensure_ascii=False)
        f.flush()
        os.fsync(f.fileno())
    tmp.replace(path)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def fingerprint(data):
    return digest(json.dumps(data, sort_keys=True).encode())


def files(path):
    return {p.relative_to(path).as_posix(): digest(p.read_bytes())
            for p in sorted(path.rglob("*")) if p.is_file()}


def output(*cmd):
    try:
        return subprocess.check_output(cmd, text=True, stderr=subprocess.DEVNULL).strip()
    except (OSError, subprocess.CalledProcessError):
        return None


def environment(binaries, options):
    machine = dict(os=platform.platform(), arch=platform.machine(), cpus=os.cpu_count(),
                   available=os.process_cpu_count() if hasattr(os, "process_cpu_count") else None,
                   python=sys.version, uv=output("uv", "--version"), rust=output("rustc", "-Vv"),
                   cargo=output("cargo", "-V"), revision=output("git", "rev-parse", "HEAD"))
    if sys.platform == "darwin":
        for key in ("hw.memsize", "hw.model", "hw.perflevel0.logicalcpu", "hw.perflevel1.logicalcpu",
                    "machdep.cpu.brand_string", "sysctl.proc_translated"):
            machine[key] = output("sysctl", "-n", key)
    paths = [*binaries, *Path("scripts").glob("scale04*.py"), Path("scripts/mega_scale.py"),
             Path("scripts/hot_startup.py"), Path("Cargo.lock"),
             Path("crates/kagari-cli/tests/fixtures/diamond-entry.kgr"),
             *Path("crates/kagari-image-data/image").glob("*.kbc"),
             Path("crates/kagari-core-image/core.map"),
             *Path("crates/kagari-stdlib/image").glob("*.map")]
    return dict(machine=machine, options=options, inputs={str(p): digest(p.read_bytes()) for p in paths},
                graph=files(Path("crates/kagari/tests/fixtures/sdk/graph")),
                diff=digest(subprocess.check_output(["git", "diff", "--binary", "HEAD", "--",
                                                     "crates", "Cargo.lock", "scripts"])))


def health():
    data = dict(time=time.time(), free=shutil.disk_usage(".").free)
    if sys.platform == "darwin":
        data.update(level=output("sysctl", "-n", "kern.memorystatus_vm_pressure_level"),
                    swap=output("sysctl", "-n", "vm.swapusage"),
                    pressure=output("memory_pressure", "-Q"), power=output("pmset", "-g", "batt"),
                    thermal=output("pmset", "-g", "therm"), vm=output("vm_stat"))
    return data


class Journal:
    """One writer per series. The last complete atomic attempt is authoritative."""

    def __init__(self, root, identity, cases, resume):
        self.root = root
        self.key = fingerprint(identity)
        self.cases = cases
        self.resume = resume
        env = root / "environment.json"
        if root.exists():
            if not env.is_file() or read(env)["key"] != self.key:
                raise ValueError(f"unowned or changed series {root}, choose a new run ID")
        else:
            root.mkdir(parents=True)
            save(env, dict(key=self.key, config=identity, initial=health()))
        for name in ("samples", "failures", "traces", "logs"):
            (root / name).mkdir(exist_ok=True)
        manifest = root / "manifest.json"
        if manifest.exists() and read(manifest) != cases:
            raise ValueError("changed cases, choose a new run ID")
        save(manifest, cases)
        self.latest = {}
        for path in sorted((root / "samples").glob("*.json")):
            item = read(path)
            if item["series"] != self.key or item["case"] != cases[item["id"]]:
                raise ValueError(f"mismatched attempt {path}")
            if item["status"] == "running":
                item.update(status="interrupted", reason="writer stopped before validation")
                save(path, item)
                save(root / "failures" / path.name, item)
            if item["status"] == "passed" and (not item.get("oracle") or item.get("seal") != fingerprint(
                    {k: v for k, v in item.items() if k != "seal"})):
                raise ValueError(f"unvalidated sample {path}")
            self.latest[item["id"]] = item
        self.publish(None)

    def publish(self, current):
        states = {k: self.latest.get(k, {}).get("status", "pending") for k in self.cases}
        phase = self.cases[current].get("phase") if current else None
        save(self.root / "progress.json", dict(resume=self.resume, current=current,
                                               phase=phase, status=states))
        groups = {}
        for row in self.latest.values():
            if row["status"] == "passed" and "wall_ns" in row:
                groups.setdefault(row["case"]["group"], []).append(row["wall_ns"])
        save(self.root / "summary.json",
             {k: dict(n=len(v), median_ns=statistics.median(v), min_ns=min(v), max_ns=max(v))
              for k, v in groups.items()})

    def attempt(self, name, run):
        if self.latest.get(name, {}).get("status") == "passed":
            return
        serial = f"{time.time_ns()}-{name}"
        path = self.root / "samples" / f"{serial}.json"
        row = dict(id=name, case=self.cases[name], series=self.key, attempt=serial,
                   status="running", before=health(), processes=[])
        self.latest[name] = row
        save(path, row)
        self.publish(name)
        print("running", name, flush=True)
        stop = threading.Event()

        def monitor():
            while not stop.wait(30):
                with (self.root / "logs" / (serial + ".health")).open("a") as f:
                    print(json.dumps(health()), file=f)

        worker = threading.Thread(target=monitor, daemon=True)
        worker.start()
        try:
            run(row)
            if row["status"] == "running":
                if not row.get("oracle"):
                    raise ValueError("missing validated result")
                row["status"] = "passed"
        except BaseException as e:
            row.update(status="failed" if isinstance(e, Exception) else "interrupted",
                       reason=traceback.format_exc())
            if not isinstance(e, Exception):
                raise
        finally:
            stop.set()
            worker.join()
            row["after"] = health()
            if row["status"] == "passed":
                row["seal"] = fingerprint(row)
            save(path, row)
            if row["status"] != "passed":
                save(self.root / "failures" / path.name, row)
            self.publish(None)
            print(row["status"], name, row.get("reason", "")[-350:], flush=True)
