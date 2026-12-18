"""Compile and launch the vendored Are We Fast Yet Java benchmarks."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory

ROOT = Path(__file__).resolve().parents[2]
CACHE = ROOT / "target/bench/cache"
JAVA = ROOT / "benchmarks/upstream/awfy/java"
RUNNER = Path(__file__).with_name("AwfyRunner.java").resolve()
JAVAC_FLAGS = ["-encoding", "UTF-8"]
# Havlak's recursive graph traversal needs more than the default thread stack.
FLAGS = {"java-int": ["-Xint", "-Xss16m"], "java-jit": ["-Xss16m"]}


def _version(tool: str) -> str:
    return subprocess.check_output([tool, "-version"], stderr=subprocess.STDOUT, text=True).strip()


def sources():
    return [path.relative_to(ROOT) for path in [RUNNER, *sorted(JAVA.rglob("*.java"))]]


def identity() -> dict:
    """Identify the pinned Java run without compiling or starting benchmarks."""
    metadata = {
        "java_version": _version("java"),
        "javac_version": _version("javac"),
        "javac_flags": JAVAC_FLAGS,
        "flags": FLAGS,
        "environment": {key: os.environ[key] for key in (
            "JAVA_TOOL_OPTIONS", "JDK_JAVA_OPTIONS", "_JAVA_OPTIONS", "JDK_JAVAC_OPTIONS"
        ) if key in os.environ},
    }
    digest = hashlib.sha256(json.dumps(metadata, sort_keys=True).encode())
    for source in sources():
        digest.update(source.as_posix().encode() + b"\0")
        digest.update(hashlib.sha256((ROOT / source).read_bytes()).digest())
    metadata["digest"] = digest.hexdigest()
    return metadata


def prepare() -> tuple[Path, dict]:
    """Return compiled classes and JSON-serializable evidence for this build."""
    metadata = identity()
    classes = CACHE / f"java-awfy-{metadata['digest']}"
    if not classes.is_dir():
        CACHE.mkdir(parents=True, exist_ok=True)
        # Publish only complete builds, even if javac fails or another worker races us.
        with TemporaryDirectory(dir=CACHE) as tmp:
            output = Path(tmp) / "classes"
            output.mkdir()
            subprocess.run(["javac", *JAVAC_FLAGS, "-d", output, *sources()], cwd=ROOT, check=True)
            try:
                output.rename(classes)
            except OSError:
                if not classes.is_dir():
                    raise
    return classes, metadata


def worker(classes: Path, engine: str, class_name: str, size: int, warmups: int, samples: int,
           batch_ms: int, passes: int) -> list[str]:
    if engine not in FLAGS:
        raise ValueError(f"unknown Java engine: {engine}")
    return ["java", *FLAGS[engine], "-cp", str(classes), "AwfyRunner", class_name,
            str(size), str(warmups), str(samples), str(batch_ms), str(passes)]
