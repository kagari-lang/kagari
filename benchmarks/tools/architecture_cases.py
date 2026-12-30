"""Replay integrated architecture witnesses using the current checkout's locked SDK."""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
CASES = Path(__file__).with_suffix("")
OUT = ROOT / "target" / "architecture-cases"
STRESS = (
    "source,jit,kagari-runtime/gc-stress,kagari-runtime/gc-stats,"
    "kagari-runtime/jit-dump,kagari-runtime/jit-call-controls,"
    "kagari-codegen-cranelift/jit-dump,kagari-codegen-cranelift/jit-call-controls"
)


def build(mode: str) -> Path:
    """Use artifacts from a single Cargo invocation, including its native search paths."""
    features = {"vm": "source,derive", "cancel": "source,derive,cancellation",
                "jit": "source,derive,jit", "stress": STRESS}
    cargo = subprocess.run(
        ["cargo", "build", "--locked", "-p", "kagari", "--features", features[mode],
         "--message-format=json-render-diagnostics"],
        cwd=ROOT, check=True, stdout=subprocess.PIPE, timeout=1800,
    )
    libs = {}
    paths = set()
    for line in cargo.stdout.splitlines():
        row = json.loads(line)
        if row["reason"] == "compiler-artifact":
            for filename in row["filenames"]:
                path = Path(filename)
                paths.add("dependency=" + str(path.parent))
                if path.suffix == ".rlib":
                    libs[row["target"]["name"]] = path
        elif row["reason"] == "build-script-executed":
            paths.update(row["linked_paths"])
    OUT.mkdir(exist_ok=True, parents=True)
    worker = OUT / (mode + (".exe" if sys.platform == "win32" else ""))
    source = CASES / ("stress.rs" if mode == "stress" else "main.rs")
    cmd = ["rustc", "--edition=2024", str(source), "-Dwarnings", "-Copt-level=1",
           "-Cpanic=unwind", "-o", str(worker)]
    if mode != "stress":
        cmd.append("--test")
    if mode == "jit":
        cmd.extend(["--cfg", "jit"])
    for path in sorted(paths):
        cmd.extend(["-L", path])
    for name in ("kagari", "kagari_base", "kagari_bytecode", "kagari_runtime"):
        cmd.extend(["--extern", f"{name}={libs[name]}"])
    # HostType resolves the SDK dependency name from the benchmark manifest.
    env = dict(os.environ, CARGO_MANIFEST_DIR=str(ROOT / "benchmarks"),
               CARGO_PKG_NAME="architecture_cases")
    subprocess.run(cmd, cwd=ROOT, env=env, check=True, timeout=360)
    return worker


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=["vm", "cancel", "jit", "stress"])
    parser.add_argument("selector", nargs="?", help="Rust test name or substring")
    args = parser.parse_args()
    if args.mode == "stress" and args.selector:
        parser.error("stress runs the fixed route controls and takes no test filter")
    worker = build(args.mode)
    if args.mode == "stress":
        subprocess.run([worker], cwd=ROOT, check=True, timeout=180)
        return
    cmd = [worker, "--test-threads=1", "--nocapture"]
    if args.selector:
        cmd.append(args.selector)
    result = subprocess.run(cmd, cwd=ROOT, stdout=subprocess.PIPE, timeout=300)
    sys.stdout.buffer.write(result.stdout)
    if result.returncode:
        raise SystemExit(result.returncode)
    if not re.search(rb"test result: ok\. [1-9]\d* passed", result.stdout):
        raise SystemExit("No passing test selected")


if __name__ == "__main__":
    main()
