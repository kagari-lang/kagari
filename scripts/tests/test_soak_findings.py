"""Focused tests for failure archiving, reduction validation and issue reporting."""

from __future__ import annotations

import http.server
import json
import os
import socketserver
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path
from types import SimpleNamespace

SCRIPTS_DIR = Path(__file__).resolve().parents[1]
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))

import soak_findings  # noqa: E402
from verify_process import Result, read_json, write_json  # noqa: E402


JIT_MISMATCH_A = (
    "thread '<unnamed>' panicked at fuzz/src/differential.rs:155:9:\n"
    "VERIFY execute differential-divergence i32-branch jit expected=13 actual=14\n"
)
JIT_MISMATCH_B = (
    "thread '<unnamed>' panicked at fuzz/src/differential.rs:155:9:\n"
    "VERIFY execute differential-divergence i32-branch jit expected=13 actual=99\n"
)
ASSERT_EQ_A = (
    "thread '<unnamed>' panicked at fuzz/src/execution.rs:358:13:\n"
    "assertion `left == right` failed: VERIFY execute compact-outcome\n"
    "  left: Return(Object {\"i32\": Number(42)})\n"
    " right: Return(Object {\"i32\": Number(43)})\n"
)
ASSERT_EQ_B = (
    "thread '<unnamed>' panicked at fuzz/src/execution.rs:358:13:\n"
    "assertion `left == right` failed: VERIFY execute compact-outcome\n"
    "  left: Return(Object {\"i32\": Number(42)})\n"
    " right: Return(Object {\"i32\": Number(99)})\n"
)
PARSER_PANIC = (
    "thread '<unnamed>' panicked at crates/kagari-syntax/src/parser.rs:88:5:\n"
    "unexpected parser state\n"
)


class FakeCampaign:
    def __init__(self, data: Path, handler, seconds: int = 30):
        self.data = data
        self.handler = handler
        self.args = SimpleNamespace(seconds=seconds)
        self.calls: list[tuple[str, list[str]]] = []

    def run(self, command, label, timeout, *, log=None):
        cmd = [str(part) for part in command]
        self.calls.append((label, cmd))
        status, code, output = self.handler(label, cmd)
        log.parent.mkdir(parents=True, exist_ok=True)
        log.write_text(output, encoding="utf-8")
        return Result(status, code, 0.01, log)


def stage_pending(data: Path, target: str, payload: bytes, log_text: str | None) -> Path:
    artifacts = data / "pending" / target
    artifacts.mkdir(parents=True, exist_ok=True)
    (artifacts / "original").write_bytes(payload)
    write_json(
        artifacts / "manifest.json",
        {
            "schema": 1,
            "target": target,
            "revision": "0123456789abcdef0123456789abcdef01234567",
            "toolchain": "nightly-2026-10-22",
            "platform": "Linux-test",
            "triple": "x86_64-unknown-linux-gnu",
            "profile": "dev",
            "sanitizer": "address",
            "seed": 7,
            "generator": 1,
            "image": "kagari-verify:2026-10-22",
            "features": ["fuzzing", "metamorphic_jit"],
            "max_len": 32,
            "timeout": 10,
            "rss_mib": 2048,
            "seconds": 30,
        },
    )
    if log_text is not None:
        (artifacts / "fuzz.log").write_text(log_text, encoding="utf-8")
    return artifacts


def exact_artifact_path(cmd: list[str]) -> Path:
    for arg in cmd:
        if arg.startswith("-exact_artifact_path="):
            return Path(arg.split("=", 1)[1])
    raise AssertionError(f"missing -exact_artifact_path in {cmd}")


class SoakFindingsTests(unittest.TestCase):
    def test_reduction_timeout_and_failure_keep_original(self):
        for outcome in (("timeout", -9), ("exited", 1)):
            with self.subTest(outcome=outcome), tempfile.TemporaryDirectory() as tmp:
                data = Path(tmp)
                artifacts = stage_pending(data, "differential", b"0123456789", JIT_MISMATCH_A)

                def handler(label, cmd):
                    if label.startswith("replay-"):
                        return ("exited", 101, JIT_MISMATCH_A)
                    if label.startswith("minimize-"):
                        exact_artifact_path(cmd).write_bytes(b"0123")
                        return (outcome[0], outcome[1], "minimization did not finish")
                    raise AssertionError(label)

                campaign = FakeCampaign(data, handler)
                result = soak_findings.archive_failure(campaign, Path("/bin/fake"), artifacts)
                self.assertEqual(result, "failure-archived")
                self.assertFalse((artifacts / "original").exists())
                manifests = list((data / "findings").glob("*/*/manifest.json"))
                self.assertEqual(len(manifests), 1)
                bundle = manifests[0].parent
                info = read_json(manifests[0], {})
                self.assertTrue(info["confirmed"])
                self.assertEqual(info["selected"], "original")
                self.assertEqual((bundle / "original").read_bytes(), b"0123456789")
                self.assertFalse((bundle / "minimized").exists())
                self.assertFalse((bundle / "candidate").exists())

    def test_wrong_reduction_candidate_is_rejected_and_original_preserved(self):
        with tempfile.TemporaryDirectory() as tmp:
            data = Path(tmp)
            artifacts = stage_pending(data, "differential", b"0123456789", JIT_MISMATCH_A)

            def handler(label, cmd):
                if label.startswith("minimize-"):
                    exact_artifact_path(cmd).write_bytes(b"01")
                    return ("exited", 0, "minimized")
                if label.startswith("replay-"):
                    input_path = Path(cmd[-1])
                    if input_path.name == "original":
                        return ("exited", 101, JIT_MISMATCH_A)
                    if input_path.name == "candidate":
                        return ("exited", 101, PARSER_PANIC)
                raise AssertionError((label, cmd))

            campaign = FakeCampaign(data, handler)
            self.assertEqual(
                soak_findings.archive_failure(campaign, Path("/bin/fake"), artifacts),
                "failure-archived",
            )
            manifests = list((data / "findings").glob("*/*/manifest.json"))
            self.assertEqual(len(manifests), 1)
            bundle = manifests[0].parent
            info = read_json(manifests[0], {})
            self.assertTrue(info["confirmed"])
            self.assertEqual(info["selected"], "original")
            self.assertEqual((bundle / "original").read_bytes(), b"0123456789")
            self.assertFalse((bundle / "minimized").exists())
            self.assertFalse((bundle / "candidate").exists())

    def test_confirmed_reduction_adopted_while_preserving_original_and_replay_cmd(self):
        with tempfile.TemporaryDirectory() as tmp:
            data = Path(tmp)
            artifacts = stage_pending(data, "differential", b"0123456789", JIT_MISMATCH_A)

            def handler(label, cmd):
                if label.startswith("minimize-"):
                    # Verify libFuzzer artifact prefix stays inside the bundle, and -max_len is omitted
                    # (libFuzzer MinimizeCrashInputInternalStep asserts MaxInputLen == 0).
                    self.assertTrue(any(arg.startswith("-artifact_prefix=") for arg in cmd))
                    self.assertFalse(any(arg.startswith("-max_len=") for arg in cmd))
                    exact_artifact_path(cmd).write_bytes(b"0123")
                    return ("exited", 0, "minimized")
                if label.startswith("replay-"):
                    return ("exited", 101, JIT_MISMATCH_A)
                raise AssertionError(label)

            campaign = FakeCampaign(data, handler)
            self.assertEqual(
                soak_findings.archive_failure(campaign, Path("/bin/fake"), artifacts),
                "failure-archived",
            )
            manifests = list((data / "findings").glob("*/*/manifest.json"))
            self.assertEqual(len(manifests), 1)
            bundle = manifests[0].parent
            info = read_json(manifests[0], {})
            self.assertTrue(info["confirmed"])
            self.assertEqual(info["selected"], "minimized")
            self.assertEqual((bundle / "original").read_bytes(), b"0123456789")
            self.assertEqual((bundle / "minimized").read_bytes(), b"0123")
            self.assertIn("cargo +nightly-2026-10-22 fuzz build", info["replay"])
            self.assertIn("target/x86_64-unknown-linux-gnu/debug/differential", info["replay"])
            self.assertIn("-runs=1 input", info["replay"])

    def test_repeated_same_fingerprint_preserves_all_original_bundles(self):
        with tempfile.TemporaryDirectory() as tmp:
            data = Path(tmp)

            def handler(label, cmd):
                if label.startswith("minimize-"):
                    return ("exited", 1, "skip")
                return ("exited", 101, JIT_MISMATCH_A)

            campaign = FakeCampaign(data, handler)
            a1 = stage_pending(data, "differential", b"first-payload", JIT_MISMATCH_A)
            soak_findings.archive_failure(campaign, Path("/bin/fake"), a1)
            a2 = stage_pending(data, "differential", b"second-payload", JIT_MISMATCH_A)
            soak_findings.archive_failure(campaign, Path("/bin/fake"), a2)

            groups = list((data / "findings").iterdir())
            self.assertEqual(len(groups), 1)
            bundles = sorted(groups[0].iterdir())
            self.assertEqual(len(bundles), 2)
            originals = sorted((b / "original").read_bytes() for b in bundles)
            self.assertEqual(originals, [b"first-payload", b"second-payload"])

    def test_distinct_semantic_errors_produce_distinct_fingerprints(self):
        sig_a = soak_findings.signature(ASSERT_EQ_A)
        sig_b = soak_findings.signature(ASSERT_EQ_B)
        sig_jit_a = soak_findings.signature(JIT_MISMATCH_A)
        sig_jit_b = soak_findings.signature(JIT_MISMATCH_B)
        sig_parser = soak_findings.signature(PARSER_PANIC)
        self.assertIsNotNone(sig_a)
        self.assertNotEqual(sig_a, sig_b)
        self.assertNotEqual(sig_jit_a, sig_jit_b)
        self.assertNotEqual(sig_jit_a, sig_parser)
        # Addresses must normalize out, while preserving Kagari frames.
        asan_1 = (
            "    #0 0x7f1122334455 in kagari_runtime::vm::step\n"
            "SUMMARY: AddressSanitizer: heap-use-after-free 0x7f1122334455\n"
        )
        asan_2 = (
            "    #0 0x55aabbccdd00 in kagari_runtime::vm::step\n"
            "SUMMARY: AddressSanitizer: heap-use-after-free 0x55aabbccdd00\n"
        )
        self.assertEqual(soak_findings.signature(asan_1), soak_findings.signature(asan_2))

    def test_interrupted_archive_with_truncated_log_recovers_and_confirms(self):
        with tempfile.TemporaryDirectory() as tmp:
            data = Path(tmp)
            # Simulate a process killed after writing original, before fuzz.log flushed.
            artifacts = stage_pending(data, "differential", b"0123456789", "")

            def handler(label, cmd):
                if label.startswith("minimize-"):
                    exact_artifact_path(cmd).write_bytes(b"0123")
                    return ("exited", 0, "ok")
                return ("exited", 101, JIT_MISMATCH_A)

            campaign = FakeCampaign(data, handler)
            self.assertEqual(
                soak_findings.archive_failure(campaign, Path("/bin/fake"), artifacts),
                "failure-archived",
            )
            self.assertFalse((artifacts / "original").exists())
            manifests = list((data / "findings").glob("*/*/manifest.json"))
            self.assertEqual(len(manifests), 1)
            info = read_json(manifests[0], {})
            self.assertTrue(info["confirmed"])
            self.assertEqual(info["selected"], "minimized")
            self.assertEqual(info["failure"], soak_findings.signature(JIT_MISMATCH_A))

    def test_pause_during_original_replay_preserves_pending_artifact(self):
        with tempfile.TemporaryDirectory() as tmp:
            data = Path(tmp)
            artifacts = stage_pending(data, "differential", b"0123456789", JIT_MISMATCH_A)

            def paused_handler(label, _cmd):
                return ("paused", -9, "")

            campaign = FakeCampaign(data, paused_handler)
            status = soak_findings.archive_failure(campaign, Path("/bin/fake"), artifacts)
            self.assertEqual(status, "paused")
            # Pending artifact MUST survive for resume, and no unconfirmed finding is published.
            self.assertTrue((artifacts / "original").is_file())
            self.assertEqual(list((data / "findings").glob("*/*/manifest.json")), [])
            self.assertEqual(list(artifacts.glob("staging-*")), [])

            # On resume, archiving succeeds cleanly.
            def resume_handler(label, cmd):
                if label.startswith("minimize-"):
                    return ("exited", 1, "skip")
                return ("exited", 101, JIT_MISMATCH_A)

            campaign.handler = resume_handler
            self.assertEqual(
                soak_findings.archive_failure(campaign, Path("/bin/fake"), artifacts),
                "failure-archived",
            )
            self.assertFalse((artifacts / "original").exists())
            manifests = list((data / "findings").glob("*/*/manifest.json"))
            self.assertEqual(len(manifests), 1)
            self.assertTrue(read_json(manifests[0], {})["confirmed"])


class MockGiteaState:
    def __init__(self):
        self.issues: list[dict] = []
        self.drop_next_post_response = False
        self.last_token = None


def start_mock_gitea(state: MockGiteaState):
    class Handler(http.server.BaseHTTPRequestHandler):
        def log_message(self, format, *args):
            pass

        def do_GET(self):
            state.last_token = self.headers.get("Authorization")
            page = 1
            if "page=" in self.path:
                page = int(self.path.split("page=", 1)[1].split("&", 1)[0])
            payload = state.issues if page == 1 else []
            body = json.dumps(payload).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def do_POST(self):
            state.last_token = self.headers.get("Authorization")
            length = int(self.headers.get("Content-Length", "0"))
            req = json.loads(self.rfile.read(length).decode())
            issue = {
                "number": len(state.issues) + 1,
                "state": "open",
                "title": req["title"],
                "body": req["body"],
                "closed_at": None,
            }
            state.issues.append(issue)
            if state.drop_next_post_response:
                state.drop_next_post_response = False
                # Close socket without writing a response, simulating lost reply after creation.
                self.connection.close()
                return
            body = json.dumps(issue).encode()
            self.send_response(201)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    server = socketserver.TCPServer(("127.0.0.1", 0), Handler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    return server


def add_confirmed_bundle(
    data: Path, fp_hex: str, bundle_name: str, payload: bytes, observed: float, target: str = "syntax"
) -> Path:
    bundle = data / "findings" / fp_hex / bundle_name
    bundle.mkdir(parents=True, exist_ok=True)
    (bundle / "minimized").write_bytes(payload)
    write_json(
        bundle / "manifest.json",
        {
            "fingerprint": f"cv-fp:{fp_hex}",
            "target": target,
            "revision": "0123456789abcdef0123456789abcdef01234567",
            "sanitizer": "address",
            "triple": "x86_64-unknown-linux-gnu",
            "confirmed": True,
            "selected": "minimized",
            "input_sha256": __import__("hashlib").sha256(payload).hexdigest(),
            "observed": observed,
            "replay": f"cargo +nightly-2026-10-22 fuzz build {target} && target/debug/{target} -runs=1 input",
        },
    )
    return bundle


class IssueReporterTests(unittest.TestCase):
    def test_offline_lost_response_dedup_distinct_recurrence_and_sanitization(self):
        state = MockGiteaState()
        server = start_mock_gitea(state)
        self.addCleanup(server.shutdown)
        self.addCleanup(server.server_close)
        port = server.server_address[1]
        url = f"http://127.0.0.1:{port}/api/v1/repos/test/repo/issues"
        secret_token = "super-secret-gitea-token-xyz"

        with tempfile.TemporaryDirectory(prefix="secret-host-dir-") as tmp:
            data = Path(tmp)
            fp1 = "1" * 64
            fp2 = "2" * 64
            t0 = time.time() - 100
            add_confirmed_bundle(data, fp1, "0001-a", b"crash-a", t0)

            # 1. Offline destination keeps pending report undelivered.
            rc = soak_findings.report(data, "http://127.0.0.1:1/api/v1/repos/test/repo/issues", secret_token, None)
            self.assertEqual(rc, 1)
            self.assertFalse((data / "findings" / fp1 / "delivery.json").exists())

            # 2. Lost response after server created issue #1 -> retry reconciles with zero duplicate.
            state.drop_next_post_response = True
            rc = soak_findings.report(data, url, secret_token, None)
            self.assertEqual(rc, 1)
            self.assertEqual(len(state.issues), 1)

            rc = soak_findings.report(data, url, secret_token, None)
            self.assertEqual(rc, 0)
            self.assertEqual(len(state.issues), 1)
            delivery = read_json(data / "findings" / fp1 / "delivery.json", {})
            self.assertEqual(delivery["issue"], 1)

            # 3. Repeated submission + second hit with same fingerprint still keeps 1 issue.
            self.assertEqual(soak_findings.report(data, url, secret_token, None), 0)
            add_confirmed_bundle(data, fp1, "0002-a", b"crash-a2", t0 + 10)
            self.assertEqual(soak_findings.report(data, url, secret_token, None), 0)
            self.assertEqual(len(state.issues), 1)
            self.assertEqual(read_json(data / "findings" / fp1 / "delivery.json", {})["hits"], 2)

            # 4. Distinct failure creates a separate issue (#2).
            add_confirmed_bundle(data, fp2, "0001-b", b"crash-b", t0 + 20, target="compact")
            self.assertEqual(soak_findings.report(data, url, secret_token, None), 0)
            self.assertEqual(len(state.issues), 2)

            # 5. Close issue #1; an observation BEFORE close does not reopen, AFTER close links #1.
            closed_ts = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(t0 + 50))
            state.issues[0]["state"] = "closed"
            state.issues[0]["closed_at"] = closed_ts

            add_confirmed_bundle(data, fp1, "0003-before-close", b"crash-a3", t0 + 40)
            self.assertEqual(soak_findings.report(data, url, secret_token, None), 0)
            self.assertEqual(len(state.issues), 2)

            add_confirmed_bundle(data, fp1, "0004-after-close", b"crash-a4", t0 + 120)
            self.assertEqual(soak_findings.report(data, url, secret_token, None), 0)
            self.assertEqual(len(state.issues), 3)
            self.assertIn("Observed again after #1 closed.", state.issues[2]["body"])

            # 6. Sanitization: no token or local host path leaks in title/body.
            for issue in state.issues:
                combined = issue["title"] + "\n" + issue["body"]
                self.assertNotIn(secret_token, combined)
                self.assertNotIn("secret-host-dir", combined)
                self.assertNotIn(str(data), combined)


@unittest.skipIf(os.name == "nt", "Linux soak supervisor")
class SoakLinuxTests(unittest.TestCase):
    def test_verify_process_reaps_child_process_group_on_timeout(self):
        from verify_process import run

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            pid_file = root / "grandchild.pid"
            log = root / "timeout.log"
            result = run(
                ["bash", "-c", f"sleep 60 & echo $! > {pid_file}; wait"],
                root,
                log,
                0.6,
            )
            self.assertEqual(result.status, "timeout")
            grandchild = int(pid_file.read_text(encoding="utf-8").strip())
            # Give the kernel a brief moment to reap (or mark zombie if PID 1 is not an init).
            alive = True
            for _ in range(20):
                stat_path = Path(f"/proc/{grandchild}/stat")
                if not stat_path.exists():
                    alive = False
                    break
                stat_text = stat_path.read_text(encoding="utf-8", errors="replace")
                state = stat_text.rsplit(")", 1)[-1].split()[0]
                if state == "Z":
                    alive = False
                    break
                time.sleep(0.05)
            self.assertFalse(alive, f"grandchild {grandchild} survived process-group kill")

    def test_soak_slice_rejects_missing_coverage_and_infrastructure_failures(self):
        import subprocess
        import soak

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            workspace = root / "work"
            data = root / "data"
            workspace.mkdir()
            data.mkdir()
            subprocess.run(["git", "init", "-q"], cwd=workspace, check=True)
            (workspace / "fuzz" / "seeds" / "syntax").mkdir(parents=True)
            (workspace / "fuzz" / "seeds" / "syntax" / "seed.kgr").write_text("fn main() {}\n")

            args = SimpleNamespace(
                seconds=5,
                build_timeout=60,
                property_cases=0,
                disk_mib=1024,
                free_mib=1,
                corpus_entries=4000,
                image="test",
                repository=None,
                ref="refs/heads/main",
                target=None,
            )
            campaign = soak.Campaign(args, workspace, data)

            # 1. Non-zero exit without artifact -> fuzz-infrastructure, NO finding bundle!
            bad_bin = root / "infra_fail.sh"
            bad_bin.write_text("#!/bin/sh\necho 'missing shared lib' >&2\nexit 127\n")
            bad_bin.chmod(0o755)
            campaign.build = lambda _t: (bad_bin, "pass")
            res = campaign.slice("syntax", "rev1")
            self.assertEqual(res["status"], "fuzz-infrastructure")
            self.assertEqual(list((data / "findings").glob("*/*/manifest.json")), [])

            # 2. Exit 0 with units > 0 but NO coverage marker -> coverage-missing!
            no_cov_bin = root / "no_cov.sh"
            no_cov_bin.write_text("#!/bin/sh\necho 'stat::number_of_executed_units: 12'\nexit 0\n")
            no_cov_bin.chmod(0o755)
            campaign.build = lambda _t: (no_cov_bin, "pass")
            res = campaign.slice("syntax", "rev1")
            self.assertEqual(res["status"], "coverage-missing")
            self.assertFalse(res["positive"])

            # 3. Pending artifact from old revision is never overwritten.
            pending = data / "pending" / "syntax"
            pending.mkdir(parents=True, exist_ok=True)
            (pending / "original").write_bytes(b"old-crash")
            write_json(pending / "manifest.json", {"target": "syntax", "revision": "rev-old"})
            res = campaign.slice("syntax", "rev-new")
            self.assertEqual(res["status"], "pending-old-revision")
            self.assertEqual((pending / "original").read_bytes(), b"old-crash")


if __name__ == "__main__":
    unittest.main()
