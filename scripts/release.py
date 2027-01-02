# Prepare and publish the SDK and CLI dependency closure on crates.io.
from __future__ import annotations

import argparse
from graphlib import TopologicalSorter
from http.client import IncompleteRead
import json
from pathlib import Path
import re
import subprocess
import sys
import time
import tomllib
from urllib.error import HTTPError, URLError
from urllib.request import Request, urlopen

ROOT = Path(__file__).resolve().parents[1]
PUBLIC = ("kagari", "kagari-cli")


def command(*args: str) -> str:
    return subprocess.check_output(args, cwd=ROOT, text=True, encoding="utf-8").strip()


def plan(packages: list[dict], internal: bool) -> tuple[str, list[str]]:
    members = {p["name"]: p for p in packages}
    version = members["kagari"]["version"]
    if internal and "-" not in version.split("+")[0]:
        raise ValueError("internal-only batches require a prerelease version")
    pending = list(PUBLIC)
    graph = {}
    while pending:
        name = pending.pop()
        if name in graph:
            continue
        pkg = members[name]
        if pkg["publish"] not in (None, ["crates-io"]) or pkg["version"] != version:
            raise ValueError(f"{name}: not publishable at {version}")
        if not all(pkg[key] for key in ("description", "repository", "license")):
            raise ValueError(f"{name}: incomplete registry metadata")
        deps = set()
        for dep in pkg["dependencies"]:
            if not dep.get("path"):
                continue
            # Cargo strips only unversioned path dev-dependencies on packaging.
            if dep["kind"] == "dev" and dep["req"] == "*":
                continue
            child = dep["name"]
            if child not in members or dep["req"] != "=" + version:
                raise ValueError(f"{name}: expected workspace dependency {child} ={version}")
            deps.add(child)
        graph[name] = sorted(deps)
        pending.extend(graph[name])
    if internal:
        for name in PUBLIC:
            del graph[name]
        if any(set(deps).intersection(PUBLIC) for deps in graph.values()):
            raise ValueError("internal crate depends on a public entry point")
    return version, list(TopologicalSorter(graph).static_order())


def workspace(internal: bool = False) -> tuple[str, list[str]]:
    data = command("cargo", "metadata", "--format-version=1", "--no-deps", "--locked")
    return plan(json.loads(data)["packages"], internal)


def set_version(version: str) -> None:
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?", version):
        raise ValueError("expected a release or prerelease version, e.g. 0.1.0-alpha.1")
    old, _ = workspace()
    manifest, lock = ROOT / "Cargo.toml", ROOT / "Cargo.lock"
    saved = {p: p.read_bytes() for p in (manifest, lock)}
    text = saved[manifest].decode()
    section = text.index("[workspace.package]")
    prefix, body = text[:section], text[section:]
    body = body.replace(f"version = \"{old}\"", f"version = \"{version}\"", 1)
    for name, dep in tomllib.loads(text)["workspace"]["dependencies"].items():
        if isinstance(dep, dict) and "path" in dep and dep.get("version") == "=" + old:
            body = body.replace(name + " = { version = \"=" + old + "\"",
                                name + " = { version = \"=" + version + "\"")
    try:
        manifest.write_bytes((prefix + body).encode())
        command("cargo", "update", "--workspace", "--offline")
        if workspace()[0] != version:
            raise ValueError("workspace version not updated")
    except BaseException:
        for path, data in saved.items():
            path.write_bytes(data)
        raise


def api(path: str) -> dict:
    time.sleep(1.1)  # crates.io data access policy: at most one request/second.
    request = Request("https://crates.io/api/v1/crates/" + path, headers={
        "User-Agent": "kagari-release/1 (https://github.com/kagari-lang/kagari)",
    })
    for attempt in range(3):
        try:
            with urlopen(request, timeout=30) as response:
                return json.load(response)
        except HTTPError as error:
            if error.code not in (429, 500, 502, 503, 504) or attempt == 2:
                raise
            retry = error.headers.get("Retry-After", "")
            if retry and not retry.isdigit():
                raise
            time.sleep(max(5, int(retry or 0)))
        except (URLError, TimeoutError, ConnectionError, IncompleteRead):
            if attempt == 2:
                raise
            time.sleep(2 ** (attempt + 1))


def status(name: str, version: str, owner: str) -> str:
    try:
        data = api(name)
    except HTTPError as error:
        if error.code == 404 and name not in PUBLIC:
            return "new"
        raise
    if data["crate"]["id"] != name:
        raise ValueError(f"{name}: registry spelling conflict")
    if owner not in {user["login"] for user in api(name + "/owners")["users"]}:
        raise ValueError(f"{name}: not owned by {owner}")
    for release in data["versions"]:
        if release["num"] == version:
            if release["yanked"]:
                raise ValueError(f"{name}@{version} was yanked; choose a new version")
            return "skip"
    return "update"


# Independent account limits: https://crates.io/docs/rate-limits
LIMITS = {"new": (5, 600), "update": (30, 60)}


def upload(name: str, kind: str, deadlines: dict[str, float], head: str) -> None:
    burst, interval = LIMITS[kind]
    now = time.monotonic()
    deadline = max(now, deadlines.get(kind, now))
    delay = deadline - (burst - 1) * interval - now
    if delay > 0:
        print(f"Waiting {delay:.0f}s for {kind} quota", flush=True)
        time.sleep(delay)
    deadlines[kind] = deadline + interval
    for attempt in range(3):
        if clean_head() != head:
            raise ValueError("release commit changed; stop and review")
        result = subprocess.run(
            ["cargo", "publish", "--registry", "crates-io", "--locked", "-p", name],
            cwd=ROOT, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
            encoding="utf-8", errors="replace",
        )
        print(result.stdout, flush=True)
        if result.returncode == 0:
            return
        if attempt == 2 or not re.search(r"\b429\b|too many requests", result.stdout, re.I):
            result.check_returncode()
        print(f"Rate limited; waiting {interval + 5}s", flush=True)
        time.sleep(interval + 5)


def clean_head() -> str:
    if command("git", "--no-optional-locks", "status", "--porcelain"):
        raise ValueError("publish requires a clean worktree")
    return command("git", "--no-pager", "rev-parse", "HEAD")


def main() -> None:
    parser = argparse.ArgumentParser(description="Plan a Kagari release. Only publish uploads crates.",
                                     allow_abbrev=False)
    parser.add_argument("action", nargs="?", default="plan",
                        choices=("plan", "set-version", "check", "dry-run", "publish"))
    parser.add_argument("--version", help="target for set-version; required confirmation for publish")
    parser.add_argument("--internal-only", action="store_true", help="omit SDK and CLI for a prerelease")
    parser.add_argument("--owner", help="required crates.io login for check and publish")
    args = parser.parse_args()
    if args.action == "set-version":
        if not args.version or args.internal_only:
            parser.error("set-version requires --version and applies to the entire workspace")
        set_version(args.version)
        return
    version, names = workspace(args.internal_only)
    publish = args.action == "publish"
    if (publish or args.version is not None) and args.version != version:
        parser.error(f"expected --version {version}")
    if args.action in ("check", "publish") and not args.owner:
        parser.error("supply --owner LOGIN to check registry ownership")
    head = clean_head() if publish else None
    print(f"{version}: {len(names)} packages", flush=True)
    pending = {}
    for name in names:
        kind = status(name, version, args.owner) if args.action in ("check", "publish") else "local"
        print(f"{kind:6} {name}", flush=True)
        if kind != "skip":
            pending[name] = kind
    if args.action not in ("dry-run", "publish") or not pending:
        return
    # Verify the entire batch against a temporary Cargo registry before the first upload.
    args_cargo = ["cargo", "publish", "--registry", "crates-io", "--dry-run", "--locked"]
    if not publish:
        args_cargo.append("--allow-dirty")
    for name in pending:
        args_cargo.extend(["-p", name])
    subprocess.run(args_cargo, cwd=ROOT, check=True)
    if publish:
        deadlines = {}
        for name, kind in pending.items():
            upload(name, kind, deadlines, head)


if __name__ == "__main__":
    try:
        main()
    except (ValueError, OSError, subprocess.CalledProcessError) as error:
        sys.exit(str(error))
