"""Resource and recovery contracts for the scale measurements."""

import os
from pathlib import Path
import sys
import unittest
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from scale04_process import execute


class ResourceTests(unittest.TestCase):
    def test_artifact_paths_rebase_only_the_published_directory(self):
        from tempfile import TemporaryDirectory
        from scale04_build import product_path

        with TemporaryDirectory(dir="target") as tmp:
            directory = Path(tmp).resolve()
            root = directory / "products"
            root.mkdir()
            file = root / "cache" / "game.kapp"
            file.parent.mkdir()
            file.touch()
            if os.name == "nt":
                file = Path("\\\\?\\" + str(file))
            self.assertEqual(product_path(file, root), Path("cache/game.kapp"))
            sibling = directory / "other/products/game.kapp"
            sibling.parent.mkdir(parents=True)
            sibling.touch()
            with self.assertRaisesRegex(ValueError, "outside output"):
                product_path(sibling, root)

    def test_large_output_and_peak(self):
        # A Windows venv launcher runs Python in a grandchild. The resource
        # contract measures the direct child, which must own the allocation.
        python = sys._base_executable if os.name == "nt" else sys.executable
        row = execute([python, "-c", """
import sys
import time
held = bytearray(32 * 1024**2)
for i in range(0,len(held),4096): held[i]=1
# Ensure CPU use crosses a Windows process accounting tick even on fast hosts.
while time.process_time() < 0.03:
    sum(range(10000))
sys.stderr.write("x"*1048576)
sys.stdout.write("y"*1048576)
"""])
        self.assertEqual(row.status, 0)
        self.assertTrue(32 * 1024**2 <= row.peak_bytes < 1024**3)
        self.assertEqual((len(row.stdout), len(row.stderr)), (1048576, 1048576))
        self.assertGreater(row.cpu_ns, 0)
        self.assertEqual(execute([sys.executable, "-c", "exit(17)"]).status, 17)

    @unittest.skipUnless(os.name == "posix", "waitpid")
    def test_interrupt_reaps_process(self):
        def interrupt(child):
            self.pid = child.pid
            raise KeyboardInterrupt

        with mock.patch("scale04_process.finish", interrupt), self.assertRaises(KeyboardInterrupt):
            execute([sys.executable, "-c", "import signal; signal.pause()"])
        with self.assertRaises(ChildProcessError):
            os.waitpid(self.pid, os.WNOHANG)


class JournalTests(unittest.TestCase):
    def test_reconcile_crash_preserve_success_and_require_oracle(self):
        from tempfile import TemporaryDirectory
        from scale04_journal import Journal, read, save

        with TemporaryDirectory(dir="target") as tmp, mock.patch("scale04_journal.health", dict):
            root = Path(tmp) / "test"
            cases = {k: {"group": k} for k in ("clean", "next", "bad")}
            journal = Journal(root, {}, cases, "resume")
            journal.attempt("clean", lambda row: row.update(oracle=[42], wall_ns=10))
            save(root / "samples/1-next.json", dict(series=journal.key, id="next",
                 case=cases["next"], status="running"))
            resumed = Journal(root, {}, cases, "resume")
            self.assertEqual(read(root / "progress.json")["status"],
                             dict(clean="passed", next="interrupted", bad="pending"))
            resumed.attempt("clean", self.fail)
            resumed.attempt("bad", lambda row: None)
            resumed.attempt("next", lambda row: row.update(oracle=[43], wall_ns=20))
            self.assertEqual(read(root / "summary.json")["clean"]["n"], 1)
            self.assertEqual(read(root / "progress.json")["status"]["bad"], "failed")
            with self.assertRaises(ValueError):
                Journal(root, {"different": True}, cases, "resume")
