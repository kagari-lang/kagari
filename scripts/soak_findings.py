"""Preserve libFuzzer evidence locally. Only the explicit reporter contacts Gitea."""

from __future__ import annotations

import argparse
import base64
import hashlib
import json
import os
import re
import shlex
import shutil
import time
from datetime import datetime
from pathlib import Path
from urllib.parse import urlencode
from urllib.request import Request, urlopen

from verify_process import read_json, write_json


STOPPED = {"paused", "disk-budget", "free-space", "interrupted"}
MAX_INLINE_INPUT_BYTES = 48 * 1024


def fuzz_options(info: dict, *, include_max_len: bool = True) -> list[str]:
    options = [f"-seed={info['seed']}"]
    if include_max_len:
        options.append(f"-max_len={info['max_len']}")
    options.extend([
        f"-timeout={info['timeout']}",
        f"-rss_limit_mb={info['rss_mib']}",
        "-print_final_stats=1",
    ])
    return options


def signature(log: str) -> str | None:
    """Prefer a missed reduction over substituting a different failure."""
    normalized = log.replace("\r\n", "\n")
    panic = re.search(r"panicked at ([^\n]+?:\d+:\d+):\s*([^\n]+)", normalized)
    if panic:
        site, message = panic.groups()
        # Rust assert_eq! emits the compared values on separate lines.
        values = re.match(r"(?:\n *(?:left|right): [^\n]+){1,2}", normalized[panic.end():])
        filename = site.replace("\\", "/").rsplit("/", 1)[-1]
        detail = f"panic {filename} {message}" + (values[0] if values else "")
    else:
        summary = re.search(r"(?m)^SUMMARY: (.+)$", normalized)
        frames = list(dict.fromkeys(re.findall(r"\bkagari_\w+(?:::[\w<>]+)+", normalized)))
        if not summary or not frames:
            return None
        detail = summary[1] + " " + " ".join(frames[:3])
    return re.sub(r"\b0x[0-9a-fA-F]{8,}\b", "<address>", detail)


def replay_command(info: dict) -> str:
    """Replay the instrumented route from the recorded checkout, with input on disk."""
    target = info["target"]
    build = [
        "cargo", f"+{info['toolchain']}", "fuzz", "build", "--dev",
        "--sanitizer", info["sanitizer"], "--target", info["triple"], "--target-dir", "target",
        "--no-default-features", "--features", ",".join(info["features"]), target,
    ]
    run = [f"target/{info['triple']}/debug/{target}", *fuzz_options(info), "-runs=1", "input"]
    return shlex.join(build) + " && " + shlex.join(run)


def _unique_bundle(root: Path, digest: str) -> Path:
    root.mkdir(parents=True, exist_ok=True)
    stamp = time.time_ns()
    for attempt in range(100):
        suffix = "" if attempt == 0 else f"-{attempt}"
        candidate = root / f"{stamp}-{digest[:12]}{suffix}"
        if not candidate.exists():
            return candidate
    raise RuntimeError("unable to allocate unique bundle directory")


def archive_failure(campaign, binary: Path, artifacts: Path) -> str:
    """Archive every original before replay. Publish the manifest last."""
    original = artifacts / "original"
    if not original.is_file():
        return "missing-artifact"
    info = read_json(artifacts / "manifest.json", {})
    target = info["target"]
    log = artifacts / "fuzz.log"
    failure = signature(log.read_text(encoding="utf-8", errors="replace")) if log.exists() else None
    original_bytes = original.read_bytes()
    digest = hashlib.sha256(original_bytes).hexdigest()

    for stale in artifacts.glob("staging-*"):
        shutil.rmtree(stale, ignore_errors=True)
    staging = artifacts / f"staging-{time.time_ns()}"
    staging.mkdir(parents=True)
    shutil.copyfile(original, staging / "original")
    shutil.copyfile(artifacts / "manifest.json", staging / "campaign.json")
    if log.exists():
        shutil.copyfile(log, staging / "fuzz.log")

    def run_replay(directory: Path, name: str, log_name: str | None = None):
        label = log_name or name
        result = campaign.run(
            [binary, *fuzz_options(info), "-runs=1", directory / name],
            f"replay-{target}", info["timeout"] + 30, log=directory / f"{label}.log",
        )
        info[label + "_replay"] = {"status": result.status, "code": result.code}
        if result.status in STOPPED:
            return result.status, None
        if result.status == "exited" and result.code != 0:
            return "crashed", signature(result.output())
        return "no-crash", None

    status, replayed = run_replay(staging, "original")
    if status in STOPPED:
        shutil.rmtree(staging, ignore_errors=True)
        return status

    if failure is not None:
        confirmed = status == "crashed" and replayed == failure
    elif status == "crashed" and replayed is not None:
        # fuzz.log may be truncated if the worker was killed right after writing the artifact.
        confirm_status, second = run_replay(staging, "original", "original_confirm")
        if confirm_status in STOPPED:
            shutil.rmtree(staging, ignore_errors=True)
            return confirm_status
        confirmed = confirm_status == "crashed" and second == replayed
        if confirmed:
            failure = replayed
    else:
        confirmed = False

    key = hashlib.sha256(f"v2\n{target}\n{failure or digest}".encode()).hexdigest()
    bundle = _unique_bundle(campaign.data / "findings" / key, digest)
    shutil.move(str(staging), str(bundle))

    selected = "original"
    if confirmed:
        candidate = bundle / "candidate"
        result = campaign.run(
            [binary, *fuzz_options(info, include_max_len=False), "-minimize_crash=1",
             f"-max_total_time={min(60, campaign.args.seconds)}",
             f"-artifact_prefix={bundle}/",
             f"-exact_artifact_path={candidate}", bundle / "original"],
            f"minimize-{target}", 90, log=bundle / "minimize.log",
        )
        info["reduction"] = {"status": result.status, "code": result.code}
        if (
            result.status == "exited" and result.code == 0 and candidate.is_file()
            and candidate.stat().st_size < len(original_bytes)
        ):
            cand_status, cand_sig = run_replay(bundle, "candidate")
            if cand_status == "crashed" and cand_sig == failure:
                candidate.rename(bundle / "minimized")
                selected = "minimized"
        candidate.unlink(missing_ok=True)
        for stray in (*bundle.glob("crash-*"), *bundle.glob("minimized-from-*")):
            stray.unlink(missing_ok=True)

    info.update(
        fingerprint=f"cv-fp:{key}", failure=failure, confirmed=confirmed, selected=selected,
        original_sha256=digest, observed=time.time(), replay=replay_command(info),
        input_sha256=hashlib.sha256((bundle / selected).read_bytes()).hexdigest(),
    )
    write_json(bundle / "manifest.json", info)
    original.unlink()
    print(f"{info['fingerprint']} confirmed={confirmed} bundle={bundle}", flush=True)
    return "failure-archived"


def _issues(url, token, body=None):
    headers = {"Authorization": f"token {token}", "Content-Type": "application/json"}
    payload = json.dumps(body).encode() if body else None
    with urlopen(Request(url, data=payload, headers=headers), timeout=10) as response:
        return json.load(response)


def _matching_issues(url, token, marker):
    # Search indexing can lag a successful POST. Inspect the exact marker, including
    # closed issues, before retrying an uncertain request.
    page = 1
    while True:
        query = urlencode({"state": "all", "type": "issues", "limit": 50, "page": page})
        rows = _issues(f"{url}?{query}", token)
        if not rows:
            return
        for issue in rows:
            if marker in (issue.get("body") or "").splitlines():
                yield issue
        page += 1


def _deliver(url, token, group, manifests):
    """An undelivered confirmed manifest is a durable pending report."""
    state_file = group / "delivery.json"
    state = read_json(state_file, {})
    latest = manifests[-1]
    info = read_json(latest, {})
    if state.get("destination") != url:
        state = {"destination": url}
    if state.get("delivered") == latest.parent.name:
        return
    fp = info["fingerprint"]
    marker = f"<!-- kagari {fp} -->"
    related = list(_matching_issues(url, token, marker))
    current = next((item for item in related if item["state"] == "open"), None)
    previous = max(related, key=lambda row: row["number"], default=None)
    if not current and previous and previous.get("closed_at"):
        closed_at = datetime.fromisoformat(previous["closed_at"].replace("Z", "+00:00"))
        if info["observed"] <= closed_at.timestamp():
            current = previous

    if not current:
        if time.time() < state.get("retry_after", 0):
            raise RuntimeError("waiting to reconcile a previous delivery")
        data = (latest.parent / info["selected"]).read_bytes()
        if hashlib.sha256(data).hexdigest() != info["input_sha256"]:
            raise ValueError("archived input changed")
        recurrence = f"Observed again after #{previous['number']} closed.\n" if previous else ""
        if len(data) <= MAX_INLINE_INPUT_BYTES:
            input_setup = f"printf %s '{base64.b64encode(data).decode()}' | base64 -d > input\n"
        else:
            input_setup = (
                f"# Input exceeds inline limit ({len(data)} bytes, sha256={info['input_sha256']}).\n"
                "# Copy the archived witness to ./input before running:\n"
            )
        body = (
            f"{marker}\n{recurrence}Revision `{info['revision']}`\n\n"
            f"Confirmed hits {len(manifests)} ({info['selected']}, {info['sanitizer']}, `{info['triple']}`). "
            f"Reproduce in a clean checkout of this revision.\n\n"
            f"```sh\n{input_setup}"
            f"{info['replay']}\n```"
        )
        # Save before sending so a crash or a lost reply cannot cause a blind retry.
        state["retry_after"] = time.time() + 60
        write_json(state_file, state)
        current = _issues(url, token, {"title": f"[CV] {info['target']} ({fp})", "body": body})

    write_json(state_file, {
        "destination": url, "issue": current["number"], "delivered": latest.parent.name,
        "hits": len(manifests),
    })
    print(f"{fp} issue #{current['number']}")


def report(data: Path, url: str, token: str, fingerprint: str | None) -> int:
    failures = 0
    for group in sorted((data / "findings").glob("*")):
        if not group.is_dir() or fingerprint and f"cv-fp:{group.name}" != fingerprint:
            continue
        manifests = sorted(
            path for path in group.glob("*/manifest.json") if read_json(path, {}).get("confirmed")
        )
        print(f"cv-fp:{group.name} confirmed={len(manifests)}")
        if not url or not manifests:
            continue
        try:
            _deliver(url, token, group, manifests)
        except (OSError, ValueError, KeyError, RuntimeError) as error:
            print(f"Report pending ({type(error).__name__}) for {group.name}")
            failures += 1
    return int(failures != 0)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--data", type=Path, required=True)
    parser.add_argument("--fingerprint", help="restrict to one reviewed cv-fp:... group")
    parser.add_argument("--report", action="store_true", help="send confirmed inputs to Gitea")
    args = parser.parse_args()
    if not args.report:
        return report(args.data, "", "", args.fingerprint)
    if not all(os.environ.get(name) for name in ("GITEA_URL", "GITEA_REPO", "GITEA_TOKEN")):
        parser.error("--report needs GITEA_URL, GITEA_REPO and GITEA_TOKEN")
    url = os.environ["GITEA_URL"].rstrip("/") + "/api/v1/repos/" + os.environ["GITEA_REPO"] + "/issues"
    # Serialize reporters independently of the soak worker, releasing the lock on exit.
    args.data.mkdir(parents=True, exist_ok=True)
    with (args.data / "report.lock").open("a+b") as lock:
        if os.name == "nt":
            import msvcrt
            lock.seek(0)
            msvcrt.locking(lock.fileno(), msvcrt.LK_NBLCK, 1)
        else:
            import fcntl
            fcntl.flock(lock.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
        return report(args.data, url, os.environ["GITEA_TOKEN"], args.fingerprint)


if __name__ == "__main__":
    raise SystemExit(main())
