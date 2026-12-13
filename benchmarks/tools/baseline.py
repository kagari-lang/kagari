"""Identify matched harness inputs and manage frozen executable and KBC snapshots."""
from __future__ import annotations

import hashlib
import json
import os
from pathlib import Path
import re
import shutil

from environment import ROOT
from results import ORIGINAL, EvidenceError, fixture_names, validate_baseline

BENCHMARK = Path("benchmarks")
SOURCE = BENCHMARK / "src"
WORKLOADS = BENCHMARK / "suites/matched"


def named_executable(name: str) -> Path:
    """Keep a checkpoint's binary, suite reports and KBC together under one portable name."""
    if (not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_-]*(?:\.[A-Za-z0-9_-]+)*", name)
            or len(name) > 64 or re.match(r"(?i)(con|prn|aux|nul|com[1-9]|lpt[1-9])(\.|$)", name)):
        raise ValueError("use a safe baseline name: 1–64 letters, digits, hyphens, underscores or internal dots")
    directory = ROOT / "target/bench/baselines"
    image = directory / name / ("kagari-bench.exe" if os.name == "nt" else "kagari-bench")
    if image.resolve() != directory.resolve() / name / image.name:
        raise ValueError("baseline name must not redirect to another location")
    return image


def read_input(path: Path) -> bytes:
    return (ROOT / path).read_bytes()


def fixture_hashes(names: tuple[str, ...]) -> dict[str, str]:
    return {name: hashlib.sha256(read_input(WORKLOADS / name)).hexdigest() for name in names}


def digest_inputs(paths) -> str:
    digest = hashlib.sha256()
    for path in paths:
        data = read_input(path)
        digest.update(path.as_posix().encode() + b"\0" + str(len(data)).encode() + b"\0" + data)
    return digest.hexdigest()


def workload_digest(suite: str) -> str:
    """Hash only the shared harness and this suite, not runtime or other benchmark sources."""
    modules = {
        "original": ("workloads.rs",),
        "forms": ("forms.rs",),
        "controls": ("execution_controls.rs",),
        "numeric": ("numeric.rs",),
        "cost": ("cost_breakdown.rs", "forms.rs", "profile.rs"),
        "micro": ("micro_ops.rs", "forms.rs", "profile.rs"),
    }[suite]
    paths = [SOURCE / name for name in ("main.rs", "cli.rs", "artifact.rs", *modules)]
    if suite == "original":
        # Keep the full inventory so a focused run can use a full freeze.
        paths.extend(WORKLOADS / f"{name}.{ext}" for name in ORIGINAL for ext in ("kgr", "lua"))
    elif suite == "controls":
        paths.append(WORKLOADS / "execution_controls.kgr")
    else:
        paths.extend(WORKLOADS / name for name in fixture_names(suite))
    return digest_inputs(paths)


def native_harness_digest() -> str:
    return digest_inputs((SOURCE / "comparison.rs", SOURCE / "comparison/aot.rs"))


def kbc_hashes(directory: Path, names: list[str]) -> dict[str, str]:
    return {name: hashlib.sha256((directory / f"{name}.kbc").read_bytes()).hexdigest() for name in names}


def load_baseline(executable: Path, report_path: Path | None, metadata: dict) -> tuple[dict, Path | None]:
    metadata["baseline_executable"] = str(executable)
    metadata["baseline_binary_sha256"] = hashlib.sha256(executable.read_bytes()).hexdigest()
    metadata["process_order"] = "baseline,candidate,candidate,baseline (alternating by pair)"
    path = report_path or Path(f"{executable}.{metadata['suite']}.json")
    baseline = json.loads(path.read_text(encoding="utf-8"))
    directory = None
    if metadata.get("precompiled"):
        frozen = baseline["metadata"].get("kbc_sha256", {})
        metadata["baseline_kbc_sha256"] = {n: frozen[n] for n in metadata["micro_cases"] if n in frozen}
        directory = Path(f"{executable}.micro.kbc")
    validate_baseline(metadata, baseline)
    if directory and kbc_hashes(directory, metadata["micro_cases"]) != metadata["baseline_kbc_sha256"]:
        raise EvidenceError("baseline KBC differs from frozen report")
    return baseline, directory


def freeze_baseline(frozen: Path, executable: Path, report: dict, artifacts: Path | None) -> Path:
    metadata = report["metadata"]
    if frozen == executable.resolve():
        raise EvidenceError("freeze destination must be separate from the Cargo output")
    frozen.parent.mkdir(parents=True, exist_ok=True)
    if frozen.exists() and hashlib.sha256(frozen.read_bytes()).hexdigest() != metadata["binary_sha256"]:
        raise EvidenceError("freeze destination contains a different binary; use a new checkpoint path")
    snapshot = Path(f"{frozen}.{metadata['suite']}.json")
    if snapshot.exists():
        raise EvidenceError("frozen matrix report already exists; preserve it and select another path")
    if artifacts:
        shutil.copytree(artifacts, Path(f"{frozen}.micro.kbc"))
    if not frozen.exists():
        shutil.copy2(executable, frozen)
    snapshot.write_text(json.dumps(report, indent=2), encoding="utf-8")
    return snapshot
