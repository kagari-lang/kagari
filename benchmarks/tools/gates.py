"""Check paired candidate/baseline time ratios (lower is better) from a matched run."""
from __future__ import annotations

import argparse
import json
from pathlib import Path

from results import EvidenceError, compare


def main(argv=None) -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("report", type=Path, help="Paired results.json from a matched run")
    parser.add_argument("--target", action="append", default=[], metavar="WORKLOAD=MAX_RATIO",
                        help="Predeclared stricter VM execution gate; repeat for each target")
    parser.add_argument("--output", type=Path, help="Write complete gate and process results")
    args = parser.parse_args(argv)
    try:
        targets = {}
        for option in args.target:
            name, value = option.split("=", 1)
            if name in targets:
                raise EvidenceError(f"duplicate target {name}")
            targets[name] = float(value)
        result = compare(json.loads(args.report.read_text(encoding="utf-8")), targets)
    except (EvidenceError, KeyError, TypeError, ValueError, OSError) as error:
        parser.exit(2, f"Invalid benchmark evidence: {error}\n")
    if args.output:
        args.output.write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")
    print(f"{result['scope']}: paired {result['ratio_basis']} time ratios (lower is better; +% is slower)")
    for gate in result["gates"]:
        change = "n/a" if gate["change_percent"] is None else f"{gate['change_percent']:+.2f}%"
        print(f"{gate['status']}: {gate['phase']}/{gate['workload']}/{gate['engine']} "
              f"ratio={gate['ratio']} range={gate['min_ratio']}..{gate['max_ratio']} "
              f"change={change} limit={gate['limit']}")
    for row in result["diagnostics"]:
        print(f"diagnostic: {row['phase']}/{row['workload']}/{row['engine']} "
              f"before_ns={row['baseline_ns']} after_ns={row['candidate_ns']} ratio={row['ratio']}")
    print("Timing evidence only; this does not establish memory, correctness or full CI acceptance.")
    raise SystemExit(0 if result["passed"] else 1)


if __name__ == "__main__":
    main()
