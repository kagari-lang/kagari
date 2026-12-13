"""AWFY evidence cannot silently substitute smaller inputs or a different backend."""
import json
from pathlib import Path
import re
import sys
from tempfile import TemporaryDirectory
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))

import awfy
from awfy_results import observation, summarize
from environment import ROOT


class AwfyTests(unittest.TestCase):
    def test_manifest_matches_upstream_and_all_ports_exist(self):
        upstream = ROOT / "benchmarks/upstream/awfy"
        sizes = dict(re.findall(r"- (\w+):\s+extra_args: (\d+)", (upstream / "rebench.conf").read_text()))
        args, cases = awfy.options("run", [])
        self.assertEqual((args.scale, args.engines, args.runs, args.warmups, args.samples), ("dev", ["vm"], 1, 1, 3))
        self.assertEqual(len(cases), 14)
        self.assertTrue(all(0 < c["input"] < int(c["bench"]) < int(c["size"]) for c in cases))
        self.assertEqual([c["name"] for c in cases if c["passes"]], ["havlak"])
        _, full = awfy.options("run", ["--full"])
        self.assertTrue(all(c["input"] == int(c["size"]) and not c["passes"] for c in full))
        self.assertEqual(list(awfy.schedule(cases, args.engines, 0, "dev")), [("vm", cases)])
        self.assertEqual(len(list(awfy.schedule(full, ["vm", "lua"], 1, "full"))), 28)
        self.assertEqual({c["java"]: c["size"] for c in cases}, sizes)
        for c in cases:
            self.assertEqual(c["java"].lower(), c["name"])
            self.assertTrue((upstream / "lua" / (c["name"] + ".lua")).is_file())
            self.assertTrue((upstream / "java" / (c["java"] + ".java")).is_file())
            self.assertTrue((ROOT / awfy.SUITE / c["group"] / (c["name"] + ".kgr")).is_file())
        for flag in ("--only", "--engines"):
            with self.assertRaises(ValueError):
                awfy.options("run", [flag, "unknown"])

    def test_probe_cannot_hide_fallback_or_invalid_output(self):
        def probe(vm, jit, aot):
            return "".join(f"execution_frames_{key},list,kagari_jit,1500,1,0,0,{n}\n" for key, n in
                           (("interpreted", vm), ("jit", jit), ("aot", aot)))

        def parse(text):
            return observation(text, "list", "jit", 1500, 1)

        sample = "BATCH,1\nSAMPLE,0,300,1\nOK\n"
        self.assertEqual(parse(probe(1, 30, 0) + sample)["route"], "mixed")
        self.assertEqual(parse(probe(1, 0, 0) + "OK")["route"], "fallback")
        for text in [probe(0, 0, 1) + sample, probe(1, 0, 0) + sample, probe(0, 1, 0) + "OK",
                     probe(0, 1, 0) + "BATCH,1\nSAMPLE,0,300,0\nOK", sample, probe(0, 1, 0) + sample[:-3]]:
            with self.assertRaises(ValueError):
                parse(text)

    def test_calibration_preserves_per_invocation_time_and_native_probe_requirements(self):
        text = "BATCH,4\nSAMPLE,0,302,1\nOK"
        row = observation(text, "list", "vm", 40, 1, probe=False, batch_ms=50)
        self.assertEqual((row["ns"], row["batch"], row["frames"]), ([75.5], 4, {}))
        for engine, probe, batch_ms in [("jit", False, 50), ("vm", True, 50), ("lua", False, 0)]:
            with self.assertRaises(ValueError):
                observation(text, "list", engine, 40, 1, probe=probe, batch_ms=batch_ms)
        for bad in ["", "BATCH,0\n", "BATCH,1025\n", "BATCH,1\nBATCH,2\n"]:
            with self.assertRaises(ValueError):
                observation(bad + "SAMPLE,0,302,1\nOK", "list", "lua", 40, 1, batch_ms=50)

    def test_process_pairing_precedes_geometric_mean(self):
        names = [c["name"] for c in awfy.options("run", [])[1]]
        engines = ["lua", "jit"]
        rows = [{"name": name, "engine": engine, "route": "lua" if engine == "lua" else "full-native",
                 "process": i, "ns": [ns, ns, 20000]} for name in names for engine in engines
                for i, ns in enumerate([9, 100, 20] if engine == "lua" else [3, 100, 4])]
        _, scores = summarize(rows, names, engines, 3)
        self.assertAlmostEqual(scores["jit"]["geomean"], 3.0)
        for row in rows[-3:]:
            row["route"] = "mixed"
        summary, scores = summarize(rows, names, engines, 3)
        self.assertEqual(scores["jit"], {"eligible": 13, "geomean": None})
        self.assertEqual(summary[-1]["median_ns"], 4)
        with self.assertRaises(ValueError):
            summarize(rows[:-1], names, engines, 3)

    def test_interrupted_run_keeps_only_complete_rounds(self):
        meta = {"action": "run", "cases": [{"name": "sieve"}], "engines": ["lua"], "scale": "full",
                "revision": "test", "git_status": "", "profile": "test", "machine": {"platform": "test"},
                "runs": 1, "requested_runs": 2, "checkpoint": True, "warmups": 1, "samples": 1}
        row = observation("BATCH,1\nSAMPLE,0,15,1\nOK", "sieve", "lua", 3000, 1) | {"process": 0}
        with TemporaryDirectory() as tmp:
            out = Path(tmp)
            awfy.write_results(out, meta, [row], {})
            self.assertIn("1/2 complete rounds", (out / "report.md").read_text(encoding="utf-8"))
            self.assertIsNone(json.loads((out / "results.json").read_text())["scores"]["lua"]["geomean"])
            self.assertEqual(len((out / "samples.csv").read_text().splitlines()), 2)
