"""Check SDK language contracts against the authored inputs and their test owners."""

import argparse
from collections import Counter
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
LANGUAGE = ROOT / "crates/kagari/tests/fixtures/language"
DIRECTORIES = (LANGUAGE, ROOT / "examples/syntax")
ROUTED = {
    "i32", "i64", "bool", "format", "calls", "lines", "package", "shift",
    "callback", "carriers",
}
CONTRACTS = ROUTED | {
    "reverse", "effects", "evaluation", "host", "math", "diagnostic", "trap",
    "async", "bytes", "chars", "grammar",
}


def inventory() -> dict[str, str]:
    registered = {}
    for line in (LANGUAGE / "contracts.txt").read_text(encoding="utf-8").splitlines():
        contract, _, path = line.partition(" ")
        if contract not in CONTRACTS or path in registered:
            raise SystemExit(f"Unknown contract or duplicate input in {line!r}")
        registered[path] = contract
    discovered = {
        file.relative_to(directory.parent).as_posix()
        for directory in DIRECTORIES
        for file in directory.rglob("*.kgr")
    }
    if discovered != registered.keys():
        missing = sorted(discovered - registered.keys())
        removed = sorted(registered.keys() - discovered)
        raise SystemExit(f"Unclassified inputs {missing}\nRemoved inputs {removed}")
    print(f"Registered {len(registered)} language inputs", flush=True)
    return registered


def owners(*args: str) -> str:
    # Successful output comes from this run of the existing Rust tests. A failed
    # or interrupted run cannot contribute partial evidence.
    result = subprocess.run(
        ["cargo", "test", "--locked", "--no-fail-fast", *args, "--show-output"],
        cwd=ROOT, stdout=subprocess.PIPE, text=True, encoding="utf-8",
    )
    if result.returncode:
        print(result.stdout, file=sys.stderr)
        raise SystemExit(result.returncode)
    for line in result.stdout.splitlines():
        if line.startswith("test result:"):
            print(line, flush=True)
    return result.stdout


def verify(registered: dict[str, str], output: str) -> None:
    covered = set()
    routes = Counter()
    interpreted = set()
    for line in output.splitlines():
        if not line.startswith(("KAGARI-COVERED ", "KAGARI-ROUTE ")):
            continue
        kind, value, path = line.split(" ", 2)
        contract = registered.get(path)
        if kind == "KAGARI-COVERED":
            if path in covered or value != contract:
                raise SystemExit(f"Duplicate or incorrect contract in {line!r}")
            covered.add(path)
        else:
            if value == "interpreted" and contract == "format":
                interpreted.add(path)
                value = "jit"
            elif value == "native":
                value = "jit"
            elif value != "vm":
                raise SystemExit(f"Unexpected execution route in {line!r}")
            routes[path, value] += 1
    missing = sorted(registered.keys() - covered)
    if missing:
        raise SystemExit(f"No successful test for {missing}")
    expected = Counter({
        (path + suffix, engine): 1
        for path, contract in registered.items() if contract in ROUTED
        for suffix in (("#lf", "#crlf") if contract == "lines" else ("",))
        for engine in ("vm", "jit")
    })
    if routes != expected:
        raise SystemExit(f"Missing routes {expected - routes}\nExtra routes {routes - expected}")
    print(f"Verified {len(covered)} contracts and {sum(routes.values())} stripped route checks")
    if interpreted:
        print(f"Interpreter on JIT engine for {sorted(interpreted)}")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--execute", action="store_true", help="run all contract owners")
    args = parser.parse_args()
    registered = inventory()
    if args.execute:
        sdk = owners(
            "-p", "kagari", "--features", "stdlib,jit,cancellation",
            "--test", "compact_composition", "--test", "artifact_features",
            "--", "language::", "never_preserves_effects", "decoded_reverse_conversions_execute_once",
        )
        grammar = owners(
            "-p", "kagari-format", "--lib", "--",
            "representative_grammar_preserves_structure_and_is_idempotent",
        )
        verify(registered, sdk + "\n" + grammar)


if __name__ == "__main__":
    main()
