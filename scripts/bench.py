"""List, check, measure, count and profile Kagari benchmark suites."""
import argparse
from pathlib import Path
import platform
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "benchmarks/tools"))

import baseline
import experiments
import frontend
import gates
import matched
from results import CONTROLS, COST_CASES, FORMS, MICRO_GROUPS, ORIGINAL

SUITES = {
    "awfy": "Are We Fast Yet?",
    "matched": "original Kagari/Lua workloads, numeric and cost matrices; --all-native for all routes",
    "micro": "micro-operations by --group or --only",
    "embedding": "source forms and host entry",
    "runtime": "execution controls and standalone runtime probes",
    "stdlib": "collections and standalone standard library probes",
    "frontend": "AST, HIR and LSP drivers",
}
FREEZABLE = ("matched", "micro", "embedding", "runtime", "awfy")


def freeze_target(name: str) -> tuple[str, Path]:
    return name, baseline.named_executable(name)


def inventory(suite: str | None) -> None:
    if suite is None:
        for name, description in SUITES.items():
            print(f"{name}: {description}")
    elif suite == "matched":
        print("original:", ", ".join(ORIGINAL))
        print("forms:", ", ".join(FORMS))
        print("cost:", ", ".join(COST_CASES))
        print("numeric: all integer and floating-point domains")
        print("--all-native: original + forms + micro")
    elif suite == "micro":
        for group, names in MICRO_GROUPS.items():
            print(f"{group}: {', '.join(names)}")
    elif suite == "embedding":
        print("forms:", ", ".join(FORMS))
        print("entry: host entry overhead")
    elif suite == "frontend":
        print("frontend:", ", ".join(frontend.GROUPS))
    else:
        if suite == "runtime":
            print("controls:", ", ".join(CONTROLS))
        print(f"{suite}:", ", ".join(experiments.GROUPS[suite]))


def profile(argv: list[str]) -> int:
    system = platform.system()
    if system == "Darwin":
        import macos as driver
    elif system == "Windows":
        import windows as driver
    else:
        raise ValueError("profiling requires macOS or x64 Windows")
    driver.main(argv)
    return 0


def select_group(action: str, suite: str, argv: list[str]) -> tuple[str | None, str | None, list[str]]:
    groups = {
        "matched": ("original", "forms", "cost", "numeric"),
        "embedding": ("forms", "entry"),
        "runtime": ("controls", *experiments.GROUPS["runtime"]),
        "stdlib": experiments.GROUPS["stdlib"],
        "frontend": frontend.GROUPS,
    }
    parser = argparse.ArgumentParser(prog=f"bench.py {action} {suite}", allow_abbrev=False,
                                     add_help=suite in experiments.GROUPS or suite == "frontend")
    parser.set_defaults(group=None, only=None)
    if suite == "micro":
        # The matched runner owns micro filters; platform samplers need explicit names.
        if action == "profile":
            parser.add_argument("--group", choices=MICRO_GROUPS)
    else:
        default = "cost" if action == "count" else "hir" if suite == "frontend" else groups[suite][0]
        parser.add_argument("--group", choices=groups[suite], default=default)
    if suite == "stdlib" or (suite == "matched" and action != "profile"):
        parser.add_argument("--only")

    args, extra = parser.parse_known_args(argv)
    if extra[:1] == ["--"]:
        extra = extra[1:]
    return args.group, args.only, extra


def worker_flags(action: str, suite: str, group: str | None, only: str | None) -> list[str]:
    if suite == "micro":
        return ["--micro-ops", *MICRO_GROUPS.get(group, ())]
    if group == "entry":
        return ["--only" if action == "profile" else "--workload", "entry"]
    if group == "original":
        return ["--workload", only] if only is not None else []
    if only is not None:
        raise ValueError("--only selects a single original workload")
    return [{"forms": "--source-forms", "numeric": "--numeric-matrix", "cost": "--cost-breakdown",
             "controls": "--execution-controls"}[group]]


def route(action: str, suite: str, argv: list[str]) -> int:
    if suite == "awfy":
        if action == "profile":
            return profile(["awfy", *argv])
        if action in ("quick", "accept", "precise"):
            import awfy_screen
            return awfy_screen.main(action, argv)
        import awfy
        return awfy.main(action, argv)
    if action == "list":
        inventory(suite)
        return 0
    if action == "profile" and suite not in ("matched", "micro", "embedding"):
        raise ValueError(f"{suite} has no sampling worker")
    if action == "count" and suite not in ("matched", "micro"):
        raise ValueError("count supports awfy, micro and the matched cost matrix")

    group, only, extra = select_group(action, suite, argv)
    if suite == "frontend":
        return frontend.run(group, action == "check", extra)
    if suite in experiments.GROUPS and group != "controls":
        if action == "freeze":
            raise ValueError("standalone probes cannot be frozen")
        return experiments.run(suite, group, action == "check", only, extra)

    flags = worker_flags(action, suite, group, only)
    if action == "profile":
        return profile([*flags, *extra])
    if action == "count":
        if suite == "matched" and group != "cost":
            raise ValueError("matched counts require --group cost")
        flags.append("--micro-counts" if suite == "micro" else "--cost-counts")
    if action in ("check", "count"):
        flags.append("--check")
        if not any(arg.split("=", 1)[0] == "--runs" for arg in extra):
            flags.extend(["--runs", "1"])
    matched.main([*flags, *extra])
    return 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    commands = parser.add_subparsers(dest="action", required=True)
    listing = commands.add_parser("list", help="list suites or the groups and workloads in a suite")
    listing.add_argument("suite", nargs="?", choices=SUITES)
    for action in ("check", "run", "count", "profile", "reference", "quick", "accept", "precise"):
        command = commands.add_parser(action, help=f"{action} a suite")
        command.add_argument("suite", choices=("awfy",) if action in ("reference", "quick", "accept", "precise") else SUITES)
        command.add_argument("options", nargs=argparse.REMAINDER, help="suite options; see list SUITE")
    freeze = commands.add_parser("freeze", help="save an interpreter baseline", allow_abbrev=False)
    freeze.add_argument("--name", required=True, type=freeze_target, dest="target", metavar="NAME")
    freeze.add_argument("--suite", choices=FREEZABLE, help="defaults to matched; accepts the suite's run options")
    commands.add_parser("gates", help="validate a paired results.json", add_help=False)
    argv = sys.argv[1:] if argv is None else argv
    if argv[:1] == ["gates"]:
        gates.main(argv[1:])
        return 0
    args, extra = parser.parse_known_args(argv)
    if args.action == "freeze":
        if extra and extra[0] in FREEZABLE:
            if args.suite:
                parser.error("select the freeze suite once")
            args.suite = extra.pop(0)
        args.suite = args.suite or "matched"
    elif extra:
        parser.error(f"unrecognized arguments: {' '.join(extra)}")
    if args.action == "list" and not args.suite:
        inventory(None)
        return 0
    options = getattr(args, "options", extra)
    if args.suite in FREEZABLE and any(arg.split("=", 1)[0] == "--freeze-baseline" for arg in options):
        parser.error("use freeze --name NAME, not a destination path")
    if args.suite == "awfy":
        if any(arg.split("=", 1)[0] in ("--baseline-executable", "--baseline-report") for arg in options):
            parser.error("AWFY accepts only named baselines, not paths")
        names = argparse.ArgumentParser(prog=f"bench.py {args.action} awfy", add_help=False, allow_abbrev=False)
        names.add_argument("--baseline", type=baseline.named_executable, metavar="NAME")
        names.parse_known_args(options)
    if args.action == "freeze":
        name, executable = args.target
        if args.suite == "awfy":
            options = ["--name", name, *options]
        else:
            options.extend(["--freeze-baseline", str(executable)])
    try:
        return route(args.action, args.suite, options)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        parser.exit(1, f"bench.py: {error}\n")


if __name__ == "__main__":
    sys.exit(main())
