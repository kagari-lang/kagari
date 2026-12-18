"""Build and workspace evidence shared by benchmark runners and profilers."""
import base64
import hashlib
import json
import os
from pathlib import Path
import platform
import subprocess
import time
import tomllib

ROOT = Path(__file__).resolve().parents[2]


def command(*args: str) -> str:
    return subprocess.check_output(args, cwd=ROOT, text=True, encoding="utf-8").strip()


def machine() -> dict:
    info = {"platform": platform.platform(), "processor": platform.processor(),
            "logical_cpus": os.cpu_count()}
    if os.name == "nt":
        script = (
            "$cpu = Get-CimInstance Win32_Processor; "
            "$os = Get-CimInstance Win32_OperatingSystem; "
            "$infoJson = @{cpu=$cpu.Name; os=$os.Caption; version=$os.Version; "
            "memory_kib=$os.TotalVisibleMemorySize} | ConvertTo-Json -Compress; "
            "[Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($infoJson))"
        )
        encoded = command("powershell", "-NoProfile", "-Command", script)
        info.update(json.loads(base64.b64decode(encoded).decode("utf-8")))
    elif platform.system() == "Darwin":
        info.update(cpu=command("sysctl", "-n", "machdep.cpu.brand_string"),
                    memory_bytes=int(command("sysctl", "-n", "hw.memsize")),
                    os_version=command("sw_vers", "-productVersion"))
    return info


def cargo_lock() -> bytes:
    # Checkout newline conversion does not change Cargo's lockfile inputs.
    return (ROOT / "Cargo.lock").read_bytes().replace(b"\r\n", b"\n")


def locked_lua_version(lock: bytes) -> str:
    versions = sorted({package["version"] for package in tomllib.loads(lock.decode("utf-8"))["package"]
                       if package["name"] == "lua-src"})
    if versions == ["551.0.2"]:
        # lua-src 551.0.2 ships lua-5.4.9; _VERSION only returns Lua 5.4.
        return "PUC Lua 5.4.9 (vendored lua-src 551.0.2)"
    return f"PUC Lua 5.4 (patch not identified; locked lua-src: {', '.join(versions) or 'unknown'})"


def run_metadata(stamp: str) -> dict:
    lock = cargo_lock()
    return {
        "timestamp_utc": stamp,
        "revision": command("git", "rev-parse", "HEAD"),
        "git_status": command("git", "status", "--short"),
        "rustc": command("rustc", "-Vv"),
        "cargo": command("cargo", "-V"),
        "machine": machine(),
        "profile": "release (workspace defaults, opt-level=3)",
        "features": "kagari source,jit,stdlib; mlua lua54,vendored",
        "parallelism": "Cargo default; benchmark single thread; processes sequential",
        "environment": {key: os.environ[key] for key in (
            "CARGO_BUILD_JOBS", "CARGO_TARGET_DIR", "RUSTFLAGS", "CFLAGS", "CC", "DEVELOPER_DIR"
        ) if key in os.environ},
        "lock_sha256": hashlib.sha256(lock).hexdigest(),
        "lua_version": locked_lua_version(lock),
    }


def build_workers(log, targets: dict[str, str], *, features: str | None = None) -> dict[str, Path]:
    """Use the executables emitted by this Cargo invocation, including cache hits."""
    command = ["cargo", "build", "--release", "--locked", "-p", "kagari-bench"]
    if features:
        command.extend(["--features", features])
    for name, kind in targets.items():
        command.extend([f"--{kind}", name])
    command.append("--message-format=json-render-diagnostics")
    result = subprocess.run(command, cwd=ROOT, stdout=subprocess.PIPE, stderr=log, check=True)
    workers = {}
    for line in result.stdout.splitlines():
        message = json.loads(line)
        if message.get("reason") != "compiler-artifact" or not message.get("executable"):
            continue
        target = message["target"]
        name = target["name"]
        if name in targets and target["kind"] == [targets[name]]:
            if name in workers:
                raise ValueError(f"multiple Cargo executables for {name}")
            workers[name] = Path(message["executable"]).resolve(strict=True)
    if workers.keys() != targets.keys():
        raise ValueError(f"missing Cargo executable for {sorted(targets.keys() - workers.keys())}")
    return workers


def build_benchmark(output: Path, metadata: dict, *, micro_counts: bool = False) -> Path:
    start = time.perf_counter()
    with (output / "build.log").open("w", encoding="utf-8") as log:
        if micro_counts:
            subprocess.run(["cargo", "build", "--release", "--locked", "-p", "kagari-cli", "--bin", "kg"],
                           cwd=ROOT, stdout=log, stderr=subprocess.STDOUT, check=True)
        executable = build_workers(log, {"kagari-bench": "bin"})["kagari-bench"]
    metadata["build_wall_seconds"] = time.perf_counter() - start
    metadata["candidate_executable"] = str(executable)
    metadata["binary_sha256"] = hashlib.sha256(executable.read_bytes()).hexdigest()
    return executable
