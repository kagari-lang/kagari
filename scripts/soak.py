"""Run restartable Linux verification slices in Gitea or a dedicated container."""

from __future__ import annotations

import argparse
import fcntl
import os
import platform
import re
import shlex
import shutil
import signal
import subprocess
import sys
import time
from pathlib import Path

from verify import controls
from soak_findings import archive_failure, fuzz_options
from verify_process import MIB, read_json, run, write_json

NIGHTLY = "nightly-2026-10-22"
FEATURES = {
    "syntax": ("syntax", 131072),
    "compact": ("exec", 65536),
    "formatter": ("formatter", 8192),
    "frontend": ("frontend", 8192),
    "differential": ("metamorphic_jit", 256),
    "metamorphic_jit": ("metamorphic_jit", 32),
}
OWNER_PROPERTIES = ("types", "source", "format", "bytecode")
STOPPED = {"paused", "disk-budget", "free-space", "interrupted"}


class Campaign:
    def __init__(self, args, workspace, data):
        self.args = args
        self.workspace = workspace
        self.data = data
        self.logs = data / "logs"
        self.logs.mkdir(exist_ok=True)
        self.state_path = data / "health.json"
        self.state = read_json(self.state_path, {"schema": 1, "last": {}, "next": 0})
        self.env = os.environ.copy()
        self.env.pop("GITEA_TOKEN", None)
        self.env.pop("GITHUB_TOKEN", None)
        self.env["GIT_TERMINAL_PROMPT"] = "0"
        self.env["PROPTEST_CASES"] = str(args.property_cases)
        # Use independent compiled artifacts in Actions and the service.
        self.target_dir = Path(self.env.get("CARGO_TARGET_DIR", workspace / "target")).resolve()
        self.env["CARGO_TARGET_DIR"] = str(self.target_dir)
        self.triple = self.gitless("rustc", "-vV").partition("host: ")[2].splitlines()[0]

    def gitless(self, *command):
        return subprocess.check_output(
            command, cwd=self.workspace, env=self.env, text=True, timeout=30,
        ).strip()

    def save(self):
        write_json(self.state_path, self.state)

    def limit(self):
        if (self.data / "PAUSE").exists():
            return "paused"
        used = 0
        for current, dirs, files in os.walk(self.data):
            dirs[:] = [name for name in dirs if name != ".git"]
            for file in files:
                try:
                    used += (Path(current) / file).lstat().st_size + 4096
                except FileNotFoundError:
                    continue
                if used >= self.args.disk_mib * MIB:
                    return "disk-budget"
        if shutil.disk_usage(self.workspace).free < self.args.free_mib * MIB:
            return "free-space"
        return None

    def run(self, command, label, timeout, *, log=None):
        log = log or self.logs / f"{label}.log"
        print(f"[{label}] {shlex.join(map(str, command))}", flush=True)
        result = run(
            command, self.workspace, log, timeout, env=self.env,
            free_mib=self.args.free_mib, limit=self.limit,
        )
        if result.status != "exited" or result.code:
            print(f"[{label}] {result.status}/{result.code}\n{result.output()[-4200:]}", flush=True)
        return result

    def pin(self):
        if self.args.repository:
            if (self.workspace / ".git").exists():
                if not (self.workspace / ".git" / "soak-work").exists():
                    raise RuntimeError("use an empty dedicated --workspace for --repository")
            else:
                if any(self.workspace.iterdir()):
                    raise RuntimeError("expected empty soak workspace")
                self.gitless("git", "init", "-q")
                (self.workspace / ".git" / "soak-work").touch()
            ref = self.args.ref
            if not ref.startswith("refs/heads/"):
                raise ValueError("--ref must be a full branch ref")
            self.gitless("git", "check-ref-format", ref)
            result = self.run(
                ["git", "fetch", "--depth=1", "--no-tags", "--", self.args.repository, ref],
                "fetch", 180,
            )
            if result.status != "exited" or result.code:
                raise RuntimeError("trusted ref fetch failed; previous revision health retained")
            self.gitless("git", "checkout", "--detach", "FETCH_HEAD")
        revision = self.gitless("git", "rev-parse", "HEAD")
        if self.gitless("git", "status", "--porcelain", "--untracked-files=no"):
            raise RuntimeError("verification requires an immutable tracked checkout")
        config = [revision, self.args.image, self.args.property_cases, self.args.seconds]
        if config != self.state.get("config"):
            self.state.update(revision=revision, config=config, completed=[], prepared=False)
            self.save()
        return revision

    def stable_controls(self):
        for features, example in (("verification", "verify"), ("exec", "compact_exec")):
            result = self.run(
                [
                    "cargo", "build", "--locked", "-p", "kagari-syntax-fuzz",
                    "--no-default-features", "--features", features, "--example", example,
                ],
                f"build-{example}", self.args.build_timeout,
            )
            if result.status != "exited" or result.code:
                return result.status if result.status != "exited" else "build-failed"
        if not controls(
            self.target_dir / "debug" / "examples", self.data / "seeds",
            lambda command, label: self.run(command, label, 120),
        ):
            return self.limit() or "controls-failed"
        if self.args.property_cases:
            for owner in OWNER_PROPERTIES:
                result = self.run(
                    ["cargo", "test", "--locked", "-p", f"kagari-{owner}", "--lib", "property_"],
                    f"property-{owner}", self.args.build_timeout,
                )
                if result.status != "exited":
                    return result.status
                if result.code or not re.search(r"(?m)^running [1-9]\d* tests?\s*$", result.output()):
                    return "properties-failed"
        return "pass"

    def build(self, target):
        features, _ = FEATURES[target]
        result = self.run(
            [
                "cargo", f"+{NIGHTLY}", "fuzz", "build", "--dev", "--sanitizer", "address",
                "--target", self.triple, "--target-dir", self.target_dir,
                "--no-default-features", "--features", f"fuzzing,{features}", target,
            ],
            f"build-{target}", self.args.build_timeout,
        )
        if result.status != "exited":
            return None, result.status
        binary = self.target_dir / self.triple / "debug" / target
        if result.code or not binary.is_file() or self.gitless("git", "diff", "--name-only", "HEAD"):
            return None, "build-failed"
        return binary, "pass"

    def slice(self, target, revision):
        binary, status = self.build(target)
        if binary is None:
            return {"status": status}
        corpus = self.data / "corpus" / "v1" / target
        corpus.mkdir(parents=True, exist_ok=True)
        seeds = [self.workspace / "fuzz" / "seeds" / target, self.data / "seeds" / target]
        seeds = [seed for seed in seeds if seed.is_dir() and any(seed.iterdir())]
        if not seeds:
            return {"status": "seed-missing"}
        artifacts = self.data / "pending" / target
        artifacts.mkdir(parents=True, exist_ok=True)
        seed = int.from_bytes(os.urandom(4), "big") or 1
        info = {
            "schema": 1, "target": target, "revision": revision, "toolchain": NIGHTLY,
            "platform": platform.platform(), "triple": self.triple, "profile": "dev",
            "sanitizer": "address", "seed": seed, "generator": 1, "image": self.args.image,
            "features": ["fuzzing", FEATURES[target][0]],
            "max_len": FEATURES[target][1], "timeout": 10, "rss_mib": 2048,
            "seconds": self.args.seconds,
        }
        artifact = artifacts / "original"
        metadata = artifacts / "manifest.json"
        log = artifacts / "fuzz.log"
        if artifact.exists():
            previous = read_json(metadata, {})
            if previous.get("revision") != revision:
                return {"status": "pending-old-revision", "pending": str(artifacts)}
            status = archive_failure(self, binary, artifacts)
            return {"status": status, "pending": str(artifacts)}
        marker = artifacts / "coverage"
        marker.unlink(missing_ok=True)
        self.env["KAGARI_FUZZ_MARKER"] = str(marker)
        write_json(metadata, info)
        result = self.run(
            [
                binary, corpus, *seeds, *fuzz_options(info),
                f"-max_total_time={self.args.seconds}",
                f"-artifact_prefix={artifacts}/",
                f"-exact_artifact_path={artifact}",
            ],
            target, self.args.seconds + 60, log=log,
        )
        del self.env["KAGARI_FUZZ_MARKER"]
        reached = marker.is_file() and marker.read_text() == target
        result_status = result.status
        if artifact.exists():
            result_status = archive_failure(self, binary, artifacts)
        output = result.output()
        units = re.search(r"(?m)^stat::number_of_executed_units:\s*(\d+)\s*$", output)
        units = int(units[1]) if units else 0
        if result_status == "exited":
            result_status = "pass" if not result.code and units > 0 else "fuzz-infrastructure"
            if result_status == "pass" and not reached:
                result_status = "coverage-missing"
        if result_status == "pass" and target == "compact":
            result_status = self.sample_compact(corpus, seeds, seed)
        if result_status == "pass" and len(list(corpus.iterdir())) > self.args.corpus_entries:
            result_status = self.minimize_corpus(binary, corpus, info)
        return {"status": result_status, "units": units, "positive": reached, "seconds": result.seconds, "seed": seed}

    def sample_compact(self, corpus, seeds, seed):
        # Independent worker and tracked input for each sample. Keep written
        # controls first, plus a deterministic random sample of the campaign.
        import random
        choices = sorted(path for path in corpus.iterdir() if path.is_file())
        sample = random.Random(seed).sample(choices, min(len(choices), 8))
        positive = [directory / "callable" for directory in seeds if (directory / "callable").is_file()]
        if not positive:
            return "compact-control-missing"
        for index, path in enumerate([*positive, *sample]):
            result = self.run(
                [self.target_dir / "debug" / "examples" / "compact_exec", path],
                f"compact-sample-{index}", 45,
            )
            if result.status != "exited" or result.code:
                return result.status if result.status != "exited" else "compact-worker-failed"
        return "pass"

    def minimize_corpus(self, binary, corpus, info):
        minimized = corpus.with_name(corpus.name + ".merging")
        # An interrupted merge leaves the original directory authoritative.
        if minimized.exists():
            shutil.rmtree(minimized)
        minimized.mkdir()
        result = self.run(
            [binary, "-merge=1", minimized, corpus, *fuzz_options(info)],
            f"merge-{info['target']}", 45,
        )
        if result.status == "exited" and not result.code and any(minimized.iterdir()):
            for retained in minimized.iterdir():
                destination = corpus / retained.name
                if not destination.exists():
                    shutil.copyfile(retained, destination)
            for discarded in corpus.iterdir():
                if not (minimized / discarded.name).exists():
                    discarded.unlink()
        shutil.rmtree(minimized)
        return "pass" if result.status == "exited" and not result.code else "corpus-merge-incomplete"

    def rotation(self):
        if reason := self.limit():
            return reason
        revision = self.pin()
        if (
            not self.state.get("prepared")
            or not (self.target_dir / "debug" / "examples" / "compact_exec").is_file()
            or not (self.target_dir / "debug" / "examples" / "verify").is_file()
            or not (self.data / "seeds" / "compact" / "callable").is_file()
        ):
            result = self.stable_controls()
            self.state["prepared"] = result == "pass"
            self.state["controls"] = {"status": result, "revision": revision, "time": time.time()}
            self.save()
            if result != "pass":
                return result
        targets = list(FEATURES)
        start = self.state["next"]
        selected = [self.args.target] if self.args.target else targets[start:] + targets[:start]
        if self.args.target or set(self.state.get("completed", ())) == set(targets):
            self.state["completed"] = []
        for target in selected:
            reason = self.limit()
            if reason:
                self.state["deferred"] = {"target": target, "reason": reason, "time": time.time()}
                self.save()
                return reason
            if target in self.state.get("completed", ()) and not self.args.target:
                continue
            self.state["active"] = {"target": target, "revision": revision, "time": time.time()}
            self.state["next"] = (targets.index(target) + 1) % len(targets)
            self.save()
            result = self.slice(target, revision)
            counts = self.state.setdefault("slices", {})
            counts[result["status"]] = counts.get(result["status"], 0) + 1
            entry = {**result, "revision": revision, "time": time.time()}
            self.state["last"][target] = entry
            del self.state["active"]
            if result["status"] == "pass":
                if not self.args.target:
                    self.state["completed"].append(target)
                self.state.setdefault("last_success", {})[target] = entry
            self.save()
            print(f"[{target}] {entry}", flush=True)
            if result["status"] in STOPPED:
                return result["status"]
        wanted = set(selected)
        if not all(
            self.state["last"].get(target, {}).get("status") == "pass"
            and self.state["last"][target]["revision"] == revision
            for target in wanted
        ):
            return "incomplete"
        if not self.args.target:
            self.state["prepared"] = False
            self.state["last_rotation"] = {"revision": revision, "time": time.time()}
            self.save()
        return "pass"


def positive(text):
    value = int(text)
    if value < 1:
        raise argparse.ArgumentTypeError("expected a positive integer")
    return value


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=("rotation", "soak"))
    parser.add_argument("--workspace", type=Path, default=Path.cwd())
    parser.add_argument("--data", type=Path, default=Path("target/verification-nightly"))
    parser.add_argument("--repository", help="read-only trusted Git repository to fetch")
    parser.add_argument("--ref", default="refs/heads/main")
    parser.add_argument("--target", choices=FEATURES)
    parser.add_argument("--seconds", type=positive, default=300, help="libFuzzer seconds per target")
    parser.add_argument("--build-timeout", type=positive, default=1200)
    parser.add_argument("--property-cases", type=int, default=0)
    parser.add_argument("--disk-mib", type=positive, default=1024)
    parser.add_argument("--free-mib", type=positive, default=20480)
    parser.add_argument("--corpus-entries", type=positive, default=4000)
    parser.add_argument("--image", default="runner")
    args = parser.parse_args()
    os.umask(0o077)
    workspace, data = args.workspace.resolve(), args.data.resolve()
    workspace.mkdir(parents=True, exist_ok=True)
    data.mkdir(parents=True, exist_ok=True)
    with (data / "rotation.lock").open("a") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            return "already-running"
        campaign = Campaign(args, workspace, data)
        if campaign.state.get("active"):
            active = campaign.state.pop("active")
            campaign.state["interrupted"] = {**active, "detected": time.time()}
            campaign.save()
        while True:
            try:
                campaign.state["status"] = "running"
                campaign.save()
                status = campaign.rotation()
            except (RuntimeError, subprocess.SubprocessError, OSError) as exc:
                print(f"Rotation infrastructure error: {exc}", file=sys.stderr, flush=True)
                status = "infrastructure-error"
            campaign.state["status"] = status
            campaign.save()
            if args.mode == "rotation":
                return status
            time.sleep(20 if status == "pass" else 120)


def stop(_signum, _frame):
    raise KeyboardInterrupt


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, stop)
    try:
        status = main()
        print(f"Verification rotation: {status}", flush=True)
        sys.exit(0 if status == "pass" else 1)
    except KeyboardInterrupt:
        sys.exit(130)
