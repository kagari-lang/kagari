"""Evidence, resumption and reduction controls for Compact streams."""

import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

import check_compact as checks


class CompactChecks(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        (checks.ROOT / "target").mkdir(exist_ok=True)

    def test_missing_duplicate_or_incomplete_receipt_fails(self):
        receipt = b"KAGARI-COMPACT 10 4\n"
        with patch.object(subprocess, "run") as process:
            for status, output in [(0, b""), (0, receipt * 2), (0, b"KAGARI-COMPACT 11 4\n"),
                                   (101, receipt), (0, receipt)]:
                process.return_value = subprocess.CompletedProcess([], status, output)
                self.assertEqual(checks.run("test", 10, 4) is None, status == 0 and output == receipt)

    def test_resume_repeats_only_unfinished_range_on_same_build(self):
        with tempfile.TemporaryDirectory(dir=checks.ROOT / "target") as tmp, \
                patch.object(checks, "OUTPUT", Path(tmp)), \
                patch.object(checks, "build", return_value=("test", {"binary": "a"}, {})) as build, \
                patch.object(checks, "batch", side_effect=[None, KeyboardInterrupt(), None]) as batch:
            args = ["check_compact", "soak", "--count", "4", "--batches"]
            with patch.object(sys, "argv", args + ["2"]), self.assertRaises(KeyboardInterrupt):
                checks.main()
            with patch.object(sys, "argv", args + ["1"]):
                checks.main()
                build.return_value = ("test", {"binary": "b"}, {})
                with self.assertRaisesRegex(SystemExit, "Build or initial seed changed"):
                    checks.main()
            self.assertEqual([call.args[-2:] for call in batch.call_args_list],
                             [(8, 4), (12, 4), (12, 4)])
            state = json.loads((Path(tmp) / "soak/state.json").read_text(encoding="utf-8"))
            self.assertEqual((state["start"], state["next"]), (8, 16))

    def test_reduction_preserves_original_assertion_and_route(self):
        log = ("KAGARI-CHECK reload jit=true action=Resume version=2\n"
               "thread 'test' panicked at history.rs:10:5:\n")
        other_route = log.replace("jit=true", "jit=false")
        other_site = log.replace("10:5", "30:5")
        with tempfile.TemporaryDirectory(dir=checks.ROOT / "target") as tmp:
            folder = Path(tmp)
            original = {"seed": 3, "kind": "Reload", "steps": [{"Create": 1}, "Publish", "Resume"]}
            checks.write_json(folder / "input.json", original)
            with patch.object(checks, "run", side_effect=[log, other_route, log, other_site]):
                checks.reduce_case("test", folder, log)
            self.assertEqual(json.loads((folder / "input.json").read_text()), original)
            reduced = json.loads((folder / "reduced.json").read_text())
            self.assertEqual(reduced["steps"], [{"Create": 1}, "Resume"])
