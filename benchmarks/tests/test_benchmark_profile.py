"""Guard profiling worker selection and Windows physical range and inline attribution."""
from contextlib import redirect_stderr, redirect_stdout
import csv
import io
import json
from pathlib import Path
import platform
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))

import macos

WINDOWS_X64 = (sys.platform == "win32" and sys.maxsize > 2**32
               and platform.machine().lower() in {"amd64", "x86_64"})
if WINDOWS_X64:
    import windows as sampler


def write_manifest(root):
    manifest = root / "benchmarks/suites/awfy/cases.csv"
    manifest.parent.mkdir(parents=True)
    manifest.write_text("name,java,group,size,check,dev,bench,helpers\n"
                        "nbody,NBody,micro,100,1,10,50,\n"
                        "havlak,Havlak,macro,10,1,1,5,vector dictionary set\n", encoding="utf-8")
    return manifest


class ProfileRoutingTests(unittest.TestCase):
    def test_awfy_worker_is_not_a_matched_interpreter_profile(self):
        drivers = [macos, sampler] if WINDOWS_X64 else [macos]
        for driver in drivers:
            with self.subTest(driver=driver.__name__), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                (root / "Cargo.lock").touch()
                write_manifest(root)
                for image in ("release/kagari-bench", "profiling/kagari-bench.exe", "profiling/kagari_bench.pdb"):
                    path = root / "target" / image
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.touch()
                with (patch.object(driver, "ROOT", root), patch.object(driver, "machine", return_value={}),
                      patch.object(platform, "system", return_value="Darwin"),
                      patch.object(macos, "command", return_value=""),
                      patch.object(driver.subprocess, "check_output", return_value=""),
                      patch.object(driver.subprocess, "run") as build,
                      patch.object(driver, "sample") as sample, redirect_stdout(io.StringIO())):
                    driver.main(["awfy", "--only", "havlak"])
                self.assertIn("kagari-bench", build.call_args.args[0])
                sample.assert_called_once()
                name, executable, output, worker = sample.call_args.args[:4]
                self.assertEqual((name, worker), ("havlak", ["awfy", "profile", "havlak"]))
                if driver is macos:
                    self.assertFalse(sample.call_args.kwargs["require_counts"])
                self.assertEqual(executable.stem, "kagari-bench")
                self.assertEqual(output.parent, root / "target/bench/profiles")
                metadata = json.loads((output / "metadata.json").read_text(encoding="utf-8"))
                self.assertEqual((metadata["suite"], metadata["workloads"]), ("awfy", ["havlak"]))
                self.assertIn("benchmarks/suites/awfy/cases.csv", metadata["source_sha256"])

    def test_awfy_rejects_unlisted_names_and_matched_options_before_build(self):
        with (tempfile.TemporaryDirectory() as tmp, patch.object(macos, "ROOT", Path(tmp)),
              patch.object(platform, "system", return_value="Darwin"),
              patch.object(macos.subprocess, "run") as build, redirect_stderr(io.StringIO())):
            manifest = write_manifest(Path(tmp))
            for flags in ([], ["--only", "absent"], ["--only", "Havlak"],
                          ["--only", "nbody", "--source-forms"], ["--only", "havlak", "--micro-ops"]):
                with self.subTest(flags=flags), self.assertRaises(SystemExit) as rejected:
                    macos.main(["awfy", *flags])
                self.assertEqual(rejected.exception.code, 2)
            manifest.write_text("name,java\nnbody,NBody\n", encoding="utf-8")
            with self.assertRaises(SystemExit):
                macos.main(["awfy", "--only", "nbody"])
            build.assert_not_called()
            self.assertFalse((Path(tmp) / "target").exists())


class JitSampleTests(unittest.TestCase):
    def test_leaf_counts_exclude_children_other_threads_and_padding(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            image = directory / "jit/image-42-0"
            image.mkdir(parents=True)
            for i in (0, 1):
                (image / f"funcid{i}.bin").write_bytes(bytes(8))
            (image / "perf.map").write_text("110 8 funcid1\n100 8 funcid0\n")
            (directory / "sample.txt").write_text(
                "Analysis of sampling bench (pid 42) every 1 millisecond\nCall graph:\n"
                "    10 Thread_1\n    + 10 wait [0x700]\n"
                "    10 Thread_2\n      10 ??? [0x100]\n"
                "      ! 4 ??? [0x114]\n      ! : 2 ??? [0x100]\n"
                "      ! 3 ??? [0x108]\nTotal number in stack\n"
            )
            macos.jit_leaves(directory, 42)
            with (directory / "jit-leaves.csv").open() as result:
                rows = list(csv.reader(result))
            self.assertEqual(rows[1:], [["funcid0", "0", "5"], ["outside", "", "3"],
                                        ["funcid1", "4", "2"]])
            (image / "perf.map").write_text("100 8 funcid0\n104 8 funcid1\n")
            with self.assertRaisesRegex(ValueError, "overlapping"):
                macos.jit_leaves(directory, 42)


@unittest.skipUnless(WINDOWS_X64, "Requires x64 Windows DbgHelp")
class WindowsProfileTests(unittest.TestCase):
    def test_nearest_public_symbol_is_not_a_source_or_inline_witness(self):
        with (patch.object(sampler, "D") as dbg,
              patch.object(sampler, "lookup_symbol", return_value=("previous", 0x1100, 0, 0x108))):
            dbg.SymGetModuleBase64.return_value = 0x1000
            dbg.SymFunctionTableAccess64.return_value.contents = sampler.RuntimeFunction(0x200, 0x250, 0)
            row = sampler.symbol(None, 0x1208)
            self.assertEqual(row["candidate_symbol"], "previous")
            self.assertEqual(row["symbol"], "unresolved")
            self.assertIsNone(row["source"])
            dbg.SymAddrIncludeInlineTrace.assert_not_called()
            dbg.SymGetLineFromAddrW64.assert_not_called()

    def test_rebased_inlines_require_a_matching_outer_frame_and_count_once(self):
        outer = {"symbol": "drive", "module_base": "0x1000", "range_verified": True,
                 "source": {"file": "dispatch.rs", "line": 10}, "inline_frames": []}
        rows = [dict(outer, pc="0x1208", count=7), dict(outer, pc="0x1210", count=3),
                dict(outer, pc="0x2208", module_base="0x2000", count=2),
                dict(outer, pc="0x1300", symbol="unresolved", range_verified=False, source=None, count=1)]
        leaf = {"FunctionName": "rem", "FileName": "numeric.rs", "Line": 42}
        caller = {"FunctionName": "helper", "FileName": "other.rs", "Line": 12}
        physical = {"FunctionName": "drive", "FileName": "dispatch.rs", "Line": 10}
        with patch.object(sampler.subprocess, "run") as run:
            run.return_value.stdout = "\n".join([
                json.dumps({"Address": "0x210", "Symbol": [leaf, caller]}),
                json.dumps({"Address": "0x208", "Symbol": [leaf, caller, physical]}),
            ])
            self.assertEqual(sampler.complete_inlines("benchmark.exe", 0x1000, rows, "llvm-symbolizer"), 7)
            self.assertEqual(run.call_args.kwargs["input"], "0x208\n0x210\n")
        self.assertEqual([f["symbol"] for f in rows[0]["inline_frames"]], ["rem", "helper"])
        report = sampler.hotspots(rows)
        self.assertEqual(report["symbols"], [("drive", 12), ("unresolved", 1)])
        self.assertEqual(report["source_lines"], [{"file": "dispatch.rs", "line": 10, "count": 12}])
        self.assertEqual(report["missing_source_fraction"], 1 / 13)
        self.assertEqual(report["inline_leaves"], [
            {"symbol": "rem", "file": "numeric.rs", "line": 42, "count": 7},
        ])
