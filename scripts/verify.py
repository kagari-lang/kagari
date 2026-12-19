"""Thin bounded runner over the compiled `verify` and `compact_exec` examples."""

from __future__ import annotations

import argparse
import json
import os
import sys
from pathlib import Path

from verify_process import read_json, run


def controls(examples, seeds, execute):
    result = execute([examples / "verify", "controls", seeds], "controls")
    if result.status != "exited" or result.code:
        return False
    coverage = json.loads(result.output().splitlines()[-1])
    if (coverage["stage"], coverage["contract"], coverage["status"]) != ("controls", "coverage", "pass"):
        return False
    scalar = seeds / "materialized" / "scalar"
    result = execute(
        [examples / "compact_exec", scalar.with_suffix(".kapp"), "--stripped"], "stripped",
    )
    if result.status != "exited" or result.code:
        return False
    observed = json.loads(result.output().splitlines()[-1])
    expected = read_json(scalar.with_suffix(".json"), None)
    return expected is not None and observed == {
        "stage": "result", "route": "stripped-vm", "contract": "artifact",
        "status": "pass", "detail": expected,
    }



def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--data", type=Path, default=Path("target/verification-nightly"))
    parser.add_argument("--timeout", type=int, default=60)
    sub = parser.add_subparsers(dest="command", required=True)

    sub.add_parser("controls", help="run deterministic controls and materialize seeds")
    case = sub.add_parser("case", help="replay one input file in a bounded subprocess")
    case.add_argument("target")
    case.add_argument("input", type=Path)
    case.add_argument("--materialize", type=Path)

    args = parser.parse_args()
    workspace = Path.cwd().resolve()
    data = args.data.resolve()
    logs = data / "logs"
    logs.mkdir(parents=True, exist_ok=True)

    examples = Path(os.environ.get("CARGO_TARGET_DIR", "target")) / "debug" / "examples"
    if args.command == "controls":
        def execute(command, label):
            result = run(command, workspace, logs / f"{label}.log", args.timeout)
            print(result.output(), end="", flush=True)
            return result

        return int(not controls(examples, data / "seeds", execute))

    if args.target == "compact" and args.materialize is None:
        cmd = [examples / "compact_exec", args.input.resolve()]
    else:
        binary = examples / "verify"
        cmd = [binary, args.target, args.input.resolve()]
        if args.materialize is not None:
            cmd.append(args.materialize.resolve())

    result = run(cmd, workspace, logs / f"case-{args.target}.log", args.timeout)
    print(result.output(), end="", flush=True)
    return 0 if result.status == "exited" and result.code == 0 else 1


if __name__ == "__main__":
    raise SystemExit(main())
