"""AWFY evidence cannot silently substitute smaller inputs or a different backend."""
from contextlib import redirect_stderr, redirect_stdout
import io
import json
import os
from pathlib import Path
import re
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))

import awfy
import awfy_controls
import awfy_pair
from awfy_results import observation, summarize
import awfy_screen as screen
from environment import ROOT


class AwfyTests(unittest.TestCase):
    def test_only_precision_can_filter_the_official_screen(self):
        for action, flags in (("quick", []), ("accept", ["--baseline", "base"])):
            _, args, cases = screen.options(action, flags)
            self.assertEqual((len(cases), args.scale, args.engines), (14, "full", ["vm", "jit"]))
            with redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
                screen.options(action, [*flags, "--only", "list"])
        for action, flags in (("accept", []), ("accept", ["--baseline="]), ("quick", ["--save", ""])):
            with redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
                screen.options(action, flags)
        with self.assertRaises(ValueError):
            screen.options("precise", ["--only", ""])
        _, args, cases = screen.options("precise", ["--only", "list", "--engines", "jit"])
        self.assertEqual(([c["name"] for c in cases], args.engines, args.scale), (["list"], ["jit"], "full"))

    @staticmethod
    def output(case, engine, args, probe):
        frames = {"interpreted": int(engine == "vm"), "jit": int(engine == "jit"), "aot": 0}
        header = "".join(f"execution_frames_{k},{case['name']},kagari_{engine},{case['input']},1,0,0,{v}\n"
                         for k, v in frames.items()) if probe else ""
        return header + "BATCH,1\n" + "".join(f"SAMPLE,{i},30,1\n" for i in range(args.samples)) + "OK\n"

    def test_live_pairs_reverse_and_probe_each_jit_process(self):
        _, args, cases = screen.options("accept", ["--baseline", "base"])
        seen = []

        def run(worker, engine, group, args, artifacts, probe, *, deadline):
            seen.append((worker, engine, probe, deadline))
            return [self.output(group[0], engine, args, probe)]

        workers = {"A": "before", "B": "after"}
        with TemporaryDirectory() as tmp, patch.object(awfy, "rust_worker", run), redirect_stdout(io.StringIO()):
            awfy_pair.collect(Path(tmp), cases[:1], dict.fromkeys(workers, args), workers, workers, deadline=42)
        self.assertEqual(seen, [(worker, engine, engine == "jit" or i == 0, 42)
                                for i, order in enumerate((("before", "after"), ("after", "before")))
                                for engine in ("vm", "jit") for worker in order])

    def test_frozen_screen_validates_environment_and_raw_samples(self):
        _, args, cases = screen.options("quick", [])
        driver = dict.fromkeys((*screen.snapshots.BUILD, "machine", "profile", "environment", "parallelism",
                                "workload_sha256"), "original")
        with TemporaryDirectory() as tmp:
            out = Path(tmp)
            saved, worker = out / "saved", out / screen.WORKER
            worker.write_bytes(b"worker")
            meta = dict(action="quick", status="complete", cases=cases, driver=driver, settings=vars(args),
                        B={"binary_sha256": screen.digest(worker)})
            for case in cases:
                for engine in args.engines:
                    log = out / f"{case['name']}-{engine}-0-B.log"
                    log.write_text(self.output(case, engine, args, True), encoding="utf-8")
            screen.freeze(saved, out, meta, worker)
            self.assertEqual(len(screen.load(saved, meta)[1]), 28)
            with self.assertRaisesRegex(ValueError, "machine"):
                screen.load(saved, meta | {"driver": driver | {"machine": "different"}})
            (saved / log.name).write_text("OK", encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "changed baseline samples"):
                screen.load(saved, meta)

    def test_only_a_different_producer_can_change_stripped_bytes_for_the_same_work(self):
        flags, _, cases = screen.options("accept", ["--baseline", "base", "--compare-producers"])
        with redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
            screen.options("quick", ["--compare-producers"])
        case = cases[0]
        name = case["name"]

        def worker(binary, source, artifact):
            return {"binary_sha256": binary, "cache": {name: {"input_sha256": source, "artifact_sha256": artifact}}}

        frozen = worker("A", "official", "old")
        current = worker("B", "official", "new")
        self.assertEqual(screen.compare_inputs([case], frozen, current, producers=flags.compare_producers), [name])
        with self.assertRaisesRegex(ValueError, "artifact_sha256"):
            screen.compare_inputs([case], frozen, current)
        with self.assertRaisesRegex(ValueError, "artifact_sha256"):
            screen.compare_inputs([case], frozen, worker("A", "official", "new"), producers=True)
        with self.assertRaisesRegex(ValueError, "input_sha256"):
            screen.compare_inputs([case], frozen, worker("B", "reduced", "old"), producers=True)

    def test_timed_out_screen_cannot_publish_a_baseline(self):
        with TemporaryDirectory() as tmp, redirect_stdout(io.StringIO()), patch.dict(os.environ, {}, clear=True):
            root = Path(tmp)
            worker = root / screen.WORKER
            worker.write_bytes(b"worker")
            with (patch.object(screen, "ROOT", root), patch.object(screen, "directory", return_value=root / "base"),
                  patch.object(screen, "run_metadata", return_value={"binary_sha256": screen.digest(worker)}),
                  patch.object(screen, "build_benchmark", return_value=worker),
                  patch.object(awfy, "prepare", side_effect=TimeoutError),
                  self.assertRaisesRegex(ValueError, "inconclusive")):
                screen.main("quick", ["--save", "base"])
            self.assertFalse((root / "base").exists())
            path, = root.rglob("metadata.json")
            self.assertEqual(json.loads(path.read_bytes())["status"], "inconclusive")
            self.assertFalse(path.with_name("results.json").exists())
        with self.assertRaises(TimeoutError):
            awfy.remaining(0)

    def test_retained_gate_is_per_cancellation_mode(self):
        values = {"off/loop": [1.05, 1.15], "on/loop": [1.20, 1.22], "off/entry": [2, 2]}
        with (patch.object(awfy_controls, "embedding", return_value={"retained_ratios": values}),
              patch.object(awfy_controls, "calls") as calls,
              self.assertRaisesRegex(ValueError, "cancellation on")):
            awfy_controls.measure(None, {}, 0)
        calls.assert_not_called()

    def test_broad_vm_regression_can_cross_the_budget_without_a_single_outlier(self):
        _, _, cases = screen.options("accept", ["--baseline", "base"])
        rows = [{"name": case["name"], "engine": "vm"} for case in cases]
        pairs = [row | {"ratios": [1.04, 1.035]} for row in rows]
        report = {"summary": rows, "pairs": pairs}
        self.assertEqual(list(screen.investigation(report)), ["vm/all"])
        for pair in pairs:
            pair["ratios"][1] = 1.0
        self.assertEqual(list(screen.investigation(report)), [])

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
