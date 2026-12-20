# /// script
# requires-python = ">=3.11"
# ///
"""Read workspace manifests directly from the viewer's Git revision."""
import json
from pathlib import Path
import subprocess
import sys
import tomllib

root = Path(__file__).resolve().parents[3]
revision = sys.argv[1]
anchors = json.loads(sys.stdin.buffer.read())


def git(*args, data=None):
    return subprocess.check_output(["git", *args], cwd=root, input=data)


def sources(paths):
    request = "".join(f"{revision}:{path}\n" for path in paths).encode()
    stream = git("cat-file", "--batch", data=request)
    start = 0
    result = {}
    for path in paths:
        header = stream.index(b"\n", start)
        meta = stream[start:header].split()
        if len(meta) != 3 or meta[1] != b"blob":
            raise ValueError(f"Missing source {path}")
        start = header + 1
        end = start + int(meta[2])
        result[path] = stream[start:end].decode("utf8")
        start = end + 1
    return result


files = set(git("ls-tree", "-r", "--name-only", revision).decode().splitlines())
members = tomllib.loads(sources(["Cargo.toml"])["Cargo.toml"])["workspace"]["members"]
manifests = sources([f"{m}/Cargo.toml" for m in members])
packages = {}
for folder in members:
    manifest = tomllib.loads(manifests[f"{folder}/Cargo.toml"])
    packages[manifest["package"]["name"]] = (folder, manifest)
if set(anchors) != set(packages):
    raise ValueError(f"Workspace mismatch {set(anchors) ^ set(packages)}")


def dependencies(manifest):
    # Include conditional dependencies. Exclude build and dev tables.
    deps = set()
    for table in [manifest, *manifest.get("target", {}).values()]:
        for name, config in table.get("dependencies", {}).items():
            if isinstance(config, dict):
                name = config.get("package", name)
            if name in packages:
                deps.add(name)
    return sorted(deps)


def roots(folder, manifest):
    targets = [manifest.get("lib", {}).get("path", "src/lib.rs"), "src/main.rs"]
    targets.extend(b["path"] for b in manifest.get("bin", []) if "path" in b)
    return sorted({f"{folder}/{t}" for t in targets if f"{folder}/{t}" in files})


entries = {name: roots(*info) for name, info in packages.items()}
paths = {path for target in entries.values() for path in target}
paths.update(loc.rsplit(":", 1)[0] for loc in anchors.values())
texts = sources(sorted(paths))
inventory = {}
for name, (folder, manifest) in packages.items():
    src, number = anchors[name].rsplit(":", 1)
    line = int(number)
    lines = texts[src].splitlines()
    if not 1 <= line <= len(lines) or not lines[line - 1].strip():
        raise ValueError(f"Stale example {name} {src}:{line}")
    start = max(1, line - 9)
    inventory[name] = {
        "folder": folder,
        "dependencies": dependencies(manifest),
        "roots": {path: texts[path] for path in entries[name]},
        "snippet": {"path": src, "start": start, "line": line,
                    "src": "\n".join(lines[start - 1:line + 29])},
    }
sys.stdout.buffer.write(json.dumps(inventory, ensure_ascii=False).encode())
