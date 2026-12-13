"""Standalone probes, not matched comparisons or performance gates."""
from datetime import datetime, timezone
import json
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parents[2]
GROUPS = {
    "stdlib": ["collections", "native_pilot", "vec", "hash"],
    "runtime": ["storage", "initialization", "architecture", "foundation", "lua_field_access"],
}

# The SDK explicitly registers these examples with required features. In particular,
# the architecture probe needs compiler internals not linked by kagari-bench.
SDK_EXAMPLES = {
    "vec": ("vec_microbenchmark", ["--no-default-features", "--features", "stdlib"]),
    "hash": ("hash_microbenchmark", ["--no-default-features", "--features", "stdlib"]),
    "initialization": ("runtime_initialization", ["--features", "stdlib"]),
    "architecture": ("architecture_baseline", ["--features", "stdlib,jit"]),
    "foundation": ("foundation_baseline", ["--features", "stdlib"]),
}


def _command(suite: str, group: str, check: bool, only: str | None, extra: list[str]) -> list[str]:
    if group not in GROUPS.get(suite, ()):
        raise ValueError(f"unknown experiment {suite}/{group}; choose from {GROUPS}")
    if only is not None and group != "collections":
        raise ValueError("--only selects one stdlib collections case, e.g. hashmap_hit")
    if any(arg.split("=", 1)[0] in {"--check", "--only"} for arg in extra):
        raise ValueError("pass --check and --only through the benchmark command")

    cargo = ["cargo", "run", "--release", "--locked", "-p"]
    if group in SDK_EXAMPLES:
        example, features = SDK_EXAMPLES[group]
        if group == "initialization":
            if check or len(set(extra)) != len(extra) or set(extra) - {"--compiled", "--reverse"}:
                raise ValueError("initialization is a measurement accepting --compiled and --reverse")
        elif group in {"architecture", "foundation"}:
            if check or extra:
                raise ValueError(f"{group} is a fixed measurement with no check mode or arguments")
        elif check:
            if extra:
                raise ValueError(f"{group} smoke checks use a fixed 64 elements and one sample")
            extra = ["64", "1"]
        return [*cargo, "kagari", *features, "--example", example, "--", *extra]

    example = {"collections": "script_collections", "storage": "runtime_storage"}.get(group, group)
    args = ["--check"] if check else []
    if group == "collections":
        if only is not None:
            args.extend(["--only", only])
        if extra not in ([], ["--reverse"]):
            raise ValueError("collections accepts only --reverse as an extra option")
    elif group == "storage" and not extra:
        args.append("--reload")
    elif group == "native_pilot" and extra:
        raise ValueError("native_pilot takes no extra arguments")
    return [*cargo, "kagari-bench", "--example", example, "--", *args, *extra]


def run(suite: str, group: str, check: bool, only: str | None, extra: list[str]) -> int:
    """Run one probe and retain raw output; SDK smoke checks discard timing rows."""
    command = _command(suite, group, check, only, extra)
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%S%fZ")
    mode = "check" if check else "run"
    output = ROOT / "target/bench/runs" / f"{stamp}-{suite}-{group}-{mode}"
    output.mkdir(parents=True)
    print(f"Output: {output}", flush=True)
    metadata = {"suite": suite, "group": group, "check_only": check, "only": only, "command": command}
    (output / "metadata.json").write_text(json.dumps(metadata, indent=2), encoding="utf-8")
    result = subprocess.run(command, cwd=ROOT, stdout=subprocess.PIPE, check=True)
    if check and group in SDK_EXAMPLES:
        text = f"{group} checksum smoke check passed (64 elements); timing discarded.\n"
    else:
        text = result.stdout.decode("utf-8")
    (output / "stdout.log").write_text(text, encoding="utf-8")
    print(text, end="")
    return 0
