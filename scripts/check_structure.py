# /// script
# requires-python = ">=3.11"
# dependencies = ["tree-sitter==0.25.2", "tree-sitter-rust==0.24.2"]
# ///
"""Check Rust source structure without building the workspace."""

from __future__ import annotations

import argparse
import json
from pathlib import Path
import subprocess
import sys
import unittest

from structure_check.rust import check_sources, load_cache, save_cache
from structure_check.exceptions import apply_exceptions


def default_cache_path(root: Path) -> Path | None:
    ignored = subprocess.run(
        ["git", "-C", str(root), "check-ignore", "-q", "target/structure-check-cache.json"],
        capture_output=True,
    )
    if ignored.returncode == 0:
        return root / "target" / "structure-check-cache.json"
    return None


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=Path(__file__).resolve().parents[1])
    parser.add_argument("--json", action="store_true", help="Emit a machine-readable report")
    parser.add_argument("--self-test", action="store_true", help="Run checker regression tests")
    parser.add_argument("--cache", type=Path, default=None, help="Explicit path for the incremental AST cache")
    parser.add_argument("--no-cache", action="store_true", help="Disable the incremental AST cache")
    args = parser.parse_args()
    if args.self_test:
        suite = unittest.defaultTestLoader.discover(str(Path(__file__).parent / "tests"))
        return 0 if unittest.TextTestRunner(verbosity=2).run(suite).wasSuccessful() else 1
    root = args.root.resolve()
    try:
        result = subprocess.run(
            ["git", "-C", str(root), "ls-files", "--cached", "--others",
             "--exclude-standard", "-z"],
            check=True, capture_output=True,
        )
        paths = sorted({Path(p.decode("utf-8")) for p in result.stdout.split(b"\0")
                        if p.endswith(b".rs")})
        sources = {p.as_posix(): (root / p).read_bytes() for p in paths if (root / p).is_file()}
        manifests = {
            p.as_posix(): (root / p).read_bytes()
            for p in {Path(n.decode("utf-8")) for n in result.stdout.split(b"\0")
                      if n.endswith(b"Cargo.toml")}
            if (root / p).is_file()
        }
        cache_path = None if args.no_cache else (args.cache or default_cache_path(root))
        cache_state = load_cache(cache_path) if cache_path is not None else None
        raw_report = check_sources(sources, manifests, cache=cache_state)
        if cache_path is not None and cache_state is not None:
            save_cache(cache_path, cache_state)
        report = apply_exceptions(raw_report, root)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        print(f"structure-check: {error}", file=sys.stderr)
        return 2
    if args.json:
        print(json.dumps(report, indent=2, ensure_ascii=False))
    else:
        for finding in report["findings"]:
            print(f"{finding['path']}:{finding['line']}:{finding['column']}: "
                  f"{finding['rule']}: {finding['message']}")
        for exception in report["exceptions"]:
            print(f"{exception['path']}:{exception['line']}: exception: "
                  f"{exception['rule']}: {exception['reason']} "
                  f"(evidence: {exception['evidence']})")
        print(f"Checked {report['files']} Rust files; {len(report['findings'])} violations; "
              f"{len(report['exceptions'])} documented exceptions.")
    return 1 if report["findings"] else 0


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    sys.stderr.reconfigure(encoding="utf-8")
    raise SystemExit(main())
