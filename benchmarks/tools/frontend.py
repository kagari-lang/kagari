"""Dispatch to the existing AST, HIR and stdio LSP benchmark owners."""
import argparse
from datetime import datetime, timezone
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
GROUPS = ("ast", "hir", "lsp")


def _has(args: list[str], option: str) -> bool:
    return any(arg.split("=", 1)[0] == option for arg in args)


def _ast(check: bool, extra: list[str], output: Path) -> None:
    if not check:
        # This driver owns a frozen image and sibling metadata under target/ast-baseline.
        subprocess.run([sys.executable, "scripts/benchmark_ast.py", *extra], cwd=ROOT, check=True)
        return
    parser = argparse.ArgumentParser(prog="frontend ast --check", allow_abbrev=False)
    parser.add_argument("--executable")
    args = parser.parse_args(extra)
    command = ([args.executable] if args.executable else
               ["cargo", "bench", "--locked", "-p", "kagari-hir", "--bench", "ast_baseline", "--"])
    output.mkdir(parents=True)
    with (output / "check.json").open("wb") as report:
        subprocess.run([*command, "--check"], cwd=ROOT, stdout=report, check=True)
    print(f"AST correctness check passed: {output}")


def _hir(check: bool, extra: list[str], output: Path) -> None:
    command = [sys.executable, "scripts/benchmark_hir.py"]
    if check:
        command.append("--check")

    if not _has(extra, "--output"):
        command.extend(["--output", str(output)])
    subprocess.run([*command, *extra], cwd=ROOT, check=True)


def _lsp(check: bool, extra: list[str], output: Path) -> None:
    command = [sys.executable, "-B", "crates/kagari-analyzer/benches/lsp_scale/run.py"]
    if "--help" in extra or "-h" in extra:
        subprocess.run([*command, "--help"], cwd=ROOT, check=True)
        return
    if check:
        # The stdio driver always computes latency. Keep the dry run bounded and
        # do not publish its one-sample console summary as a measurement.
        parser = argparse.ArgumentParser(prog="frontend lsp --check", allow_abbrev=False)
        for option in ("--binary", "--timeout", "--debounce-ms", "--check-threads", "--output"):
            parser.add_argument(option)
        parser.parse_args(extra)
        command.extend(["--files", "36", "--samples", "1", "--warmup", "0"])
    elif not _has(extra, "--files"):
        command.extend(["--files", "500"])
    if not _has(extra, "--binary"):
        subprocess.run(["cargo", "build", "--locked", "--release", "-p", "kagari-analyzer",
                        "--bin", "kagari-analyzer"], cwd=ROOT, check=True)
        binary = "kagari-analyzer.exe" if sys.platform == "win32" else "kagari-analyzer"
        command.extend(["--binary", str(ROOT / "target/release" / binary)])
    if not _has(extra, "--output"):
        command.extend(["--output", str(output)])
        print(f"Output: {output}", flush=True)
    subprocess.run([*command, *extra], cwd=ROOT, check=True,
                   stdout=subprocess.DEVNULL if check else None)
    if check:
        print("LSP functional check passed (36 files); raw driver latencies are not timing evidence.")


def run(group: str, check: bool, extra: list[str]) -> int:
    """Forward driver options relative to the repo root. Raise on invalid input or child failure."""
    if group not in GROUPS:
        raise ValueError(f"unknown frontend group {group!r}; choose from {GROUPS}")
    if _has(extra, "--check"):
        raise ValueError("select check mode through the benchmark command, not driver options")
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%S%fZ")
    mode = "check" if check else "run"
    output = ROOT / "target/bench/runs" / f"{stamp}-frontend-{group}-{mode}"
    drivers = {"ast": _ast, "hir": _hir, "lsp": _lsp}
    drivers[group](check, extra, output)
    return 0
