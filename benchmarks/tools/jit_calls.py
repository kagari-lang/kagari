"""Check the warmed physical call protocol without using timing as an oracle."""
import argparse
import os
from pathlib import Path
import re
import subprocess
from tempfile import TemporaryDirectory

ROOT = Path(__file__).resolve().parents[2]
SOURCE = ROOT / "benchmarks/tests/fixtures/jit-calls.kgr"
N = 50_003
TOTAL = N * (N + 1) // 2
# Count forwarding calls outside the loop separately.
WRAPPERS = {"direct": 0, "getter": 0, "wide": 1, "forwarded": 2, "writer": 0, "pairs": 0, "storage": 0, "tuples": 0, "nested": 0}


def probe(worker, artifact, name, summaries, regions):
    env = dict(os.environ, KAGARI_JIT_METRICS="1")
    for key, enabled in (("KAGARI_JIT_NO_SUMMARY", summaries), ("KAGARI_JIT_NO_REGIONS", regions)):
        if enabled:
            env.pop(key, None)
        else:
            env[key] = "1"
    total = {"getter": N, "pairs": TOTAL - N, "storage": TOTAL - N, "nested": TOTAL - N}.get(name, TOTAL)
    calls = 3 * N if name in ("pairs", "tuples") else N
    result = subprocess.run(
        [worker, "jit-calls", artifact, name, str(N), str(total)],
        capture_output=True, env=env, text=True,
    )
    # Observation forces the canonical call. The unobserved warmup can grow
    # Scratch. Only the final invocation represents warmed dispatch.
    warm = result.stderr.rpartition("JIT_ENTRIES,")[2]
    entries = re.match(r"outer=(\d+),direct=(\d+),", warm)
    wrappers = WRAPPERS[name]
    label = f"{name} summaries={summaries} regions={regions}"
    if (result.returncode or not entries or "JIT_HELPER,Call" in warm
            or int(entries[1]) != 1 or f"OBSERVED,{1 + calls + wrappers}" not in result.stdout.splitlines()):
        raise SystemExit(f"{label}\n{result.stdout}\n{result.stderr}")
    if name in ("pairs", "tuples", "nested") and "JIT_HEAP,objects=0,bytes=0," not in warm:
        raise SystemExit(f"{label} allocated a wrapper\n{warm}")
    # Two arrays and the original wide value. A managed round trip
    # through the same generic application must reuse the stored box.
    if name == "storage" and f"JIT_HEAP,objects={3 * N}," not in warm:
        raise SystemExit(f"{label} reboxed a stored argument\n{warm}")
    actual = int(entries[2])
    if name == "getter":
        expected = 0 if summaries else N
    elif name == "writer" or not regions:
        expected = calls + wrappers
    else:
        # The forwarding chain keeps its two outer calls. The callback
        # itself expands in the standalone loop.
        expected = 2 if name == "forwarded" else 0
    if actual != expected or f"PHYSICAL,{actual + 1}" not in result.stdout.splitlines():
        raise SystemExit(f"{label} expected {expected} private calls\n{result.stdout}\n{warm}")
    print(f"{label} private={actual}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("worker", type=Path, help="kagari-bench built with jit-dump")
    worker = parser.parse_args().worker.resolve()
    with TemporaryDirectory(dir=ROOT / "target") as directory:
        artifact = Path(directory) / "calls.kbc"
        subprocess.run([worker, "jit-calls", "compile", SOURCE, artifact], check=True)
        for name in WRAPPERS:
            for summaries in (True, False):
                for regions in (True, False):
                    probe(worker, artifact, name, summaries, regions)


if __name__ == "__main__":
    main()
