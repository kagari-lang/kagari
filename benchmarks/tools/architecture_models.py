"""Run standalone correctness controls for selected architecture topics (default: all)."""

import argparse
from pathlib import Path
import subprocess
import sys

TOOLS = Path(__file__).resolve().parent
OUT = TOOLS.parents[1] / "target" / "architecture-models"
MODELS = {
    1: ("type_identity.rs",),
    2: ("semantic_reads.rs",),
    3: ("mir_demand.rs",),
    4: ("verified_facts.rs",),
    5: ("build_reuse.rs",),
    6: ("code_retirement.rs",),
    7: ("activation_handoff.py", "execution_storage.rs"),
    8: ("value_layout.rs",),
    9: ("allocation_runs.rs", "gc_pacing.rs"),
    10: ("scheduler_turn.rs",),
    11: ("optimizer_commit.rs",),
    12: ("backend_admission.rs",),
    13: ("host_adapter.rs",),
    14: ("collection_storage.rs",),
}


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("topics", type=int, nargs="*", metavar="ID", help="topic 01–14")
    topics = dict.fromkeys(parser.parse_args().topics or MODELS)
    if unknown := topics.keys() - MODELS.keys():
        parser.error(f"unknown topic IDs: {sorted(unknown)}")
    OUT.mkdir(parents=True, exist_ok=True)
    for topic in topics:
        for name in MODELS[topic]:
            source = TOOLS / name
            print(f"{topic:02} {name}", flush=True)
            if source.suffix == ".py":
                subprocess.run([sys.executable, source], check=True)
                continue
            binary = OUT / (source.stem + (".exe" if sys.platform == "win32" else ""))
            subprocess.run(["rustfmt", "--edition", "2024", "--check", source], check=True)
            subprocess.run(
                ["rustc", "--edition", "2024", "--test", "-D", "warnings", source, "-o", binary],
                check=True,
            )
            subprocess.run([binary, "--quiet"], check=True)


if __name__ == "__main__":
    main()
