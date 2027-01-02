from contextlib import redirect_stdout
from io import StringIO
from pathlib import Path
import subprocess
import sys
import unittest
from unittest.mock import patch
from urllib.error import HTTPError

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import release


def package(name, *deps):
    return dict(name=name, publish=None, version="0.1.0-alpha.1", description=name,
                license="MIT", repository="repo", dependencies=deps)


def dependency(name, kind=None, req="=0.1.0-alpha.1"):
    return dict(name=name, kind=kind, path=name, req=req, optional=True)


class ReleaseTests(unittest.TestCase):
    def test_internal_prerelease_includes_optional_build_and_versioned_dev_edges(self):
        graph = [package("kagari-cli", dependency("kagari")),
                 package("kagari", dependency("compiler"), dependency("local", "dev", "*")),
                 package("compiler", dependency("base", "build"), dependency("test", "dev")),
                 package("base"), package("test"), package("unrelated")]
        self.assertEqual(release.plan(graph, True)[1], ["base", "test", "compiler"])
        self.assertEqual(release.plan(graph, False)[1][-2:], ["kagari", "kagari-cli"])
        graph[1]["version"] = "0.1.0"
        with self.assertRaisesRegex(ValueError, "prerelease"):
            release.plan(graph, True)

    def test_rejects_missing_pin_and_disabled_dependency(self):
        graph = [package("kagari-cli"), package("kagari", dependency("base", req="*")), package("base")]
        with self.assertRaisesRegex(ValueError, "expected workspace dependency"):
            release.plan(graph, False)
        graph[1] = package("kagari", dependency("base"))
        graph[2]["publish"] = []
        with self.assertRaisesRegex(ValueError, "not publishable"):
            release.plan(graph, False)

    @patch("release.api")
    def test_resume_requires_matching_owner_and_live_version(self, api):
        data = {"crate": {"id": "kagari"}, "versions": [{"num": "0.1.0", "yanked": False}]}
        owner = {"users": [{"login": "alice"}]}
        api.side_effect = [data, owner] * 4
        self.assertEqual(release.status("kagari", "0.1.0", "alice"), "skip")
        self.assertEqual(release.status("kagari", "0.1.1", "alice"), "update")
        with self.assertRaisesRegex(ValueError, "not owned"):
            release.status("kagari", "0.1.0", "bob")
        data["versions"][0]["yanked"] = True
        with self.assertRaisesRegex(ValueError, "yanked"):
            release.status("kagari", "0.1.0", "alice")
        api.side_effect = HTTPError("url", 404, "missing", {}, None)
        self.assertEqual(release.status("base", "0.1.0", "alice"), "new")
        with self.assertRaises(HTTPError):
            release.status("kagari", "0.1.0", "alice")

    @patch("release.clean_head", return_value="abc")
    @patch("release.time.monotonic", return_value=0)
    @patch("release.time.sleep")
    @patch("release.subprocess.run")
    def test_independent_quotas_and_bounded_retry(self, run, sleep, clock, head):
        ok = subprocess.CompletedProcess([], 0, "ok")
        run.return_value = ok
        deadlines = {}
        with redirect_stdout(StringIO()):
            for _ in range(6):
                release.upload("base", "new", deadlines, "abc")
            release.upload("sdk", "update", deadlines, "abc")
            sleep.assert_called_once_with(600)
            run.side_effect = [subprocess.CompletedProcess([], 1, "HTTP 429"), ok]
            release.upload("cli", "update", deadlines, "abc")
            sleep.assert_called_with(65)
            run.side_effect = [subprocess.CompletedProcess([], 1, "build failed")]
            with self.assertRaises(subprocess.CalledProcessError):
                release.upload("cli", "update", deadlines, "abc")

    @patch("release.workspace", return_value=("0.1.0", ["kagari"]))
    @patch("release.subprocess.run")
    def test_default_is_read_only_and_dry_run_never_uploads(self, run, workspace):
        with redirect_stdout(StringIO()):
            with patch.object(sys, "argv", ["release.py"]):
                release.main()
            run.assert_not_called()
            with patch.object(sys, "argv", ["release.py", "dry-run"]):
                release.main()
            self.assertIn("--dry-run", run.call_args.args[0])
            run.assert_called_once()

    @patch("release.workspace", return_value=("0.1.0", ["kagari"]))
    @patch("release.command", return_value=" M Cargo.toml")
    @patch("release.subprocess.run")
    def test_publish_requires_confirmation_and_clean_tree(self, run, command, workspace):
        argv = ["release.py", "publish", "--owner", "alice"]
        with patch.object(sys, "argv", argv), patch.object(sys, "stderr", StringIO()):
            with self.assertRaises(SystemExit):
                release.main()
            argv.extend(["--version", "0.1.0"])
            with self.assertRaisesRegex(ValueError, "clean worktree"):
                release.main()
        run.assert_not_called()

    @patch("release.workspace", return_value=("0.1.0", ["base", "kagari"]))
    @patch("release.clean_head", return_value="abc")
    @patch("release.status", side_effect=["skip", "update"])
    @patch("release.subprocess.run", side_effect=subprocess.CalledProcessError(1, "dry-run"))
    @patch("release.upload")
    def test_failed_batch_preflight_stops_before_upload(self, upload, run, status, head, workspace):
        argv = ["release.py", "publish", "--owner", "alice", "--version", "0.1.0"]
        with patch.object(sys, "argv", argv), redirect_stdout(StringIO()):
            with self.assertRaises(subprocess.CalledProcessError):
                release.main()
        self.assertIn("--dry-run", run.call_args.args[0])
        self.assertNotIn("--allow-dirty", run.call_args.args[0])
        self.assertNotIn("base", run.call_args.args[0])
        upload.assert_not_called()
