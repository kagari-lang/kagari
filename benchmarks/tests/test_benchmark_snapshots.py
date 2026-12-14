"""AWFY snapshots are validated historical results, not live score inputs."""
from contextlib import redirect_stderr
from copy import deepcopy
import csv
import io
import json
import os
from pathlib import Path
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))

from awfy_results import summarize
import awfy_snapshots as snapshots
import baseline
import java_awfy


def metadata(action="run", engines=("vm",)):
    manifest = Path(__file__).resolve().parents[1] / "suites/awfy/cases.csv"
    with manifest.open(encoding="utf-8", newline="") as stream:
        cases = [dict(name=c["name"], input=i + 10, passes=5 if c["name"] == "havlak" else 0)
                 for i, c in enumerate(csv.DictReader(stream))]
    meta = dict(suite="awfy", action=action, engines=list(engines), cases=cases, scale="dev", batch_ms=10,
                workload_sha256="a" * 64, upstream_sha256="b" * 64, timestamp_utc="20261213T100000.000000Z",
                machine={"cpu": "test"}, profile="release", environment={}, parallelism="default",
                runs=2, warmups=1, samples=3, rustc="rustc test", cargo="cargo test", features="vm,lua",
                lock_sha256="c" * 64, lua_version="5.4", revision="before", binary_sha256="d" * 64)
    if "vm" in engines:
        meta["overflow_checks"] = "on"
    if set(engines).intersection(java_awfy.FLAGS):
        meta["java"] = dict(java_version="runtime", javac_version="compiler", flags=deepcopy(java_awfy.FLAGS),
                            environment={})
    return meta


def report(meta, elapsed=100):
    records = []
    for case in meta["cases"]:
        for engine in meta["engines"]:
            for process in range(meta["runs"]):
                time = elapsed + process - 0.5
                probe = engine == "vm" and meta["scale"] == "full" and process == 0
                frames = dict(interpreted=12, jit=0, aot=0) if probe else {}
                records.append(dict(name=case["name"], engine=engine, route=engine, frames=frames, process=process,
                                    size=case["input"], batch=4 + process, ns=[time + 30, time, time - 1]))
    summary, scores = summarize(records, [c["name"] for c in meta["cases"]], meta["engines"], meta["runs"])
    return dict(metadata=meta, records=records, summary=summary, scores=scores)


class AwfySnapshotTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(TemporaryDirectory()))
        self.enterContext(patch.object(snapshots, "ROOT", self.root))
        self.enterContext(patch.object(baseline, "ROOT", self.root))
        self.enterContext(patch.dict(os.environ, {}, clear=True))
        self.version = self.enterContext(patch.object(java_awfy, "_version", return_value="runtime"))
        self.enterContext(patch.object(java_awfy, "prepare", side_effect=AssertionError("unexpected Java build")))
        self.references = self.root / "target/bench/references/awfy/dev"
        self.frozen = self.root / "target/bench/baselines/before/awfy.json"

    def test_subset_uses_preflight_results_and_original_per_engine_provenance(self):
        snapshots.save(report(metadata("freeze")), "before")
        lua = metadata("reference", ["lua"])
        snapshots.save(report(lua, 150), None)
        java = metadata("reference", ["java-int", "java-jit"])
        java["timestamp_utc"] = "20261213T110000.000000Z"
        snapshots.save(report(java, 300), None)
        meta = metadata()
        meta.update(cases=meta["cases"][-2:][::-1], revision="after", binary_sha256="e" * 64,
                    timestamp_utc="20261213T120000.000000Z")
        loaded = snapshots.validate(meta, None, "before")
        self.version.assert_called_once_with("java")
        snapshots.save(report(lua, 900), None)
        candidate = report(meta, 75)
        scores = deepcopy(candidate["scores"])
        snapshots.compare(candidate, loaded)
        self.assertEqual(candidate["scores"], scores)
        self.assertNotIn("gates", candidate)
        for row in candidate["summary"]:
            self.assertEqual(row["baseline_ns"], 100)
            self.assertEqual(row["change_percent"], -25)
            self.assertEqual(row["reference_ratios"], {"lua": 2, "java-int": 4, "java-jit": 4})
            self.assertNotIn("lua_over_engine", row)
        sources = candidate["comparisons"]
        self.assertEqual(sources["baseline"]["revision"], "before")
        self.assertEqual(sources["baseline"]["name"], "before")
        self.assertEqual(sources["references"]["lua"]["timestamp_utc"], lua["timestamp_utc"])
        self.assertEqual(sources["references"]["java-int"]["timestamp_utc"], java["timestamp_utc"])
        self.assertEqual(json.loads((self.references / "lua.json").read_text())["summary"][0]["median_ns"], 900)
        self.assertFalse(baseline.named_executable("before").exists())

    def test_live_engines_and_non_vm_runs_do_not_consult_their_references(self):
        snapshots.save(report(metadata("reference", ["lua", "java-int", "java-jit"]), 600), None)
        (self.references / "lua.json").write_text("broken")
        (self.references / "java-int.json").write_text("broken")
        with redirect_stderr(io.StringIO()) as notices:
            self.assertEqual(snapshots.validate(metadata(engines=["lua"]), None, None), {})
            self.version.assert_not_called()
            candidate = report(metadata(engines=["lua", "vm", "java-int"]))
            loaded = snapshots.validate(candidate["metadata"], None, None)
        self.assertEqual(notices.getvalue(), "")
        self.assertEqual(set(loaded), {"java-jit"})
        scores = deepcopy(candidate["scores"])
        snapshots.compare(candidate, loaded)
        self.assertEqual(candidate["scores"], scores)
        self.assertEqual(candidate["scores"]["vm"]["eligible"], 14)
        for row in candidate["summary"]:
            self.assertEqual(row["lua_over_engine"], 1)
            if row["engine"] == "vm":
                self.assertEqual(row["reference_ratios"], {"java-jit": 6})
            else:
                self.assertNotIn("reference_ratios", row)

    def test_named_freeze_refuses_missing_unsafe_or_occupied_destination(self):
        meta = metadata()
        for freeze, name in [(None, "before"), ("../away", None), (None, "../away")]:
            with self.subTest(freeze=freeze, name=name), self.assertRaises(ValueError):
                snapshots.validate(meta, freeze, name)
        snapshots.validate(meta, "before", None)
        snapshots.save(report(meta), "before")
        original = self.frozen.read_bytes()
        with self.assertRaisesRegex(ValueError, "already exists"):
            snapshots.validate(meta, "before", None)
        with self.assertRaisesRegex(ValueError, "already exists"):
            snapshots.save(report(meta, 200), "before")
        self.assertEqual(self.frozen.read_bytes(), original)
        with self.assertRaises(ValueError):
            snapshots.validate(metadata(engines=["lua"]), None, "before")

    def test_incompatible_baseline_fails_but_automatic_reference_only_warns(self):
        snapshots.save(report(metadata()), "before")
        snapshots.save(report(metadata("reference", ["lua"])), None)
        wrapping = metadata() | {"overflow_checks": "off"}
        with self.assertRaisesRegex(ValueError, "overflow_checks"):
            snapshots.validate(wrapping, None, "before")
        self.assertIn("lua", snapshots.validate(wrapping, None, None))
        for key, value in dict(machine={"cpu": "other"}, environment={"CC": "other"}, profile="debug",
                               features="other", rustc="other", cargo="other", workload_sha256="1" * 64,
                               upstream_sha256="2" * 64, runs=1, samples=5, warmups=3, batch_ms=30,
                               name="unknown", input=999, passes=2).items():
            with self.subTest(key=key):
                meta = metadata()
                target = meta["cases"][0] if key in ("name", "input", "passes") else meta
                target[key] = value
                with self.assertRaisesRegex(ValueError, "baseline"):
                    snapshots.validate(meta, None, "before")
                with redirect_stderr(io.StringIO()) as notices:
                    self.assertEqual(snapshots.validate(meta, None, None), {})
                self.assertIn("lua", notices.getvalue())
        with redirect_stderr(io.StringIO()) as notices:
            self.assertEqual(snapshots.validate(metadata() | {"scale": "bench"}, None, None), {})
        self.assertEqual(notices.getvalue(), "")
        with self.assertRaisesRegex(ValueError, "scale"):
            snapshots.validate(metadata() | {"scale": "bench"}, None, "before")
        with redirect_stderr(io.StringIO()) as notices:
            loaded = snapshots.validate(metadata() | {"lua_version": "other"}, None, "before")
        self.assertEqual(set(loaded), {"vm"})
        self.assertIn("lua_version", notices.getvalue())

    def test_java_runtime_flags_and_environment_are_checked_without_a_jdk(self):
        snapshots.save(report(metadata("reference", ["java-int", "java-jit"])), None)
        with patch.dict(java_awfy.FLAGS, {"java-int": ["-Xint"]}), redirect_stderr(io.StringIO()) as notices:
            self.assertEqual(set(snapshots.validate(metadata(), None, None)), {"java-jit"})
        self.assertIn("flags", notices.getvalue())
        with patch.dict(os.environ, {"JAVA_TOOL_OPTIONS": "-Xmx64m"}), redirect_stderr(io.StringIO()) as notices:
            self.assertEqual(snapshots.validate(metadata(), None, None), {})
        self.assertIn("environment", notices.getvalue())
        self.version.return_value = "different runtime"
        with redirect_stderr(io.StringIO()) as notices:
            self.assertEqual(snapshots.validate(metadata(), None, None), {})
        self.assertIn("version", notices.getvalue())
        self.version.side_effect = FileNotFoundError("java")
        with redirect_stderr(io.StringIO()) as notices:
            self.assertEqual(snapshots.validate(metadata(), None, None), {})
        self.assertIn("unavailable", notices.getvalue())

    def test_partial_or_invalid_refresh_preserves_previous_results(self):
        meta = metadata("reference", ["lua", "java-jit"])
        snapshots.save(report(meta), None)
        original = {p.name: p.read_bytes() for p in self.references.iterdir()}
        partial = meta | {"cases": meta["cases"][:-1]}
        with self.assertRaisesRegex(ValueError, "14"):
            snapshots.validate(partial, None, None)
        for invalid in [partial, meta | {"checkpoint": True}, meta | {"workload_sha256": ""},
                        meta | {"cases": [meta["cases"][0]] * 14}]:
            with self.assertRaises(ValueError):
                snapshots.save({"metadata": invalid}, None)
        refresh = report(meta, 200)
        refresh["records"][-1]["ns"].pop()
        with self.assertRaisesRegex(ValueError, "samples"):
            snapshots.save(refresh, None)
        self.assertEqual({p.name: p.read_bytes() for p in self.references.iterdir()}, original)

    def test_revalidate_all_raw_workers_even_outside_requested_subset(self):
        snapshots.save(report(metadata()), "before")
        original = json.loads(self.frozen.read_text())
        meta = metadata()
        meta["cases"] = meta["cases"][1:2]
        for key, value in [("batch", 0), ("batch", True), ("batch", 1025), ("process", 1), ("size", 99),
                           ("route", "jit"), ("ns", [0, 99.5, 200]), ("ns", [True, 99.5, 200]),
                           ("ns", [1, 99.5, float("inf")]),
                           ("ns", [1, 99.5]), ("ns", [1, 2, 3]), ("frames", {"interpreted": 1, "jit": 1, "aot": 0})]:
            with self.subTest(key=key, value=value), self.assertRaisesRegex(ValueError, "baseline"):
                broken = deepcopy(original)
                broken["records"][0][key] = value
                self.frozen.write_text(json.dumps(broken))
                snapshots.validate(meta, None, "before")
        broken = deepcopy(original)
        broken["records"][0]["ns"][0] += 1
        self.frozen.write_text(json.dumps(broken))
        with self.assertRaisesRegex(ValueError, "raw AWFY samples changed"):
            snapshots.validate(meta, None, "before")
        original["summary"][0]["process_ns"].reverse()
        for text in [json.dumps(original), "{", "null", "{}"]:
            self.frozen.write_text(text)
            with self.assertRaisesRegex(ValueError, "baseline"):
                snapshots.validate(meta, None, "before")
        snapshots.save(report(metadata("reference", ["lua"])), None)
        (self.references / "lua.json").write_text("{")
        with redirect_stderr(io.StringIO()) as notices:
            self.assertEqual(snapshots.validate(meta, None, None), {})
        self.assertIn("lua", notices.getvalue())
