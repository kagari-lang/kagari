"""Exercise the native harness with the runner's CSV and fixture-evidence protocol."""
import copy
import csv
from contextlib import redirect_stderr, redirect_stdout
import hashlib
import io
import json
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from benchmark_lua import main, parse_args
from benchmark_results import FORMS, MICRO_CASES, ORIGINAL, EvidenceError, fixture_names, native_report


FIELDS = ("phase", "workload", "engine", "size", "batch", "sample", "ns", "checksum")


def runner_rows(suite, *, aot=True):
    vm, jit, aot_engine, lua = "kagari_vm", "kagari_jit", "kagari_aot", "lua54"
    workloads = {"original": dict.fromkeys(ORIGINAL, 10), "micro": MICRO_CASES,
                 "forms": dict.fromkeys((f"forms_{name}" for name in FORMS), 5000)}[suite]
    images = {"forms_module": 5000} if suite == "forms" else workloads
    common_setup = ("source_to_artifact", "artifact_prepare", "program_link")
    for image, size in images.items():
        for phase in common_setup:
            yield phase, image, vm, size, 1, 0, 9000, 0
        if suite == "original":
            yield "engine_init", image, vm, size, 1, 0, 2500, 0
            for phase in ("engine_init", "source_to_chunk", "module_init"):
                yield phase, image, lua, size, 1, 0, 2500, 0
        for phase, ns in (("native_backend_init", 7000), ("native_prepare", 13000)):
            yield phase, image, jit, size, 1, 0, ns, 0
        yield "code_bytes", image, vm, size, 1, 0, 0, 0
        yield "code_bytes", image, jit, size, 1, 0, 0, 733
        if aot:
            yield "aot_emit", image, aot_engine, size, 1, 0, 17000, 0
            no_image = image == "maps"
            yield "code_bytes", image, aot_engine, size, 1, 0, 0, 0 if no_image else 977
            if not no_image:
                for phase, ns in (("aot_link", 19000), ("aot_load", 23000), ("program_link", 29000)):
                    yield phase, image, aot_engine, size, 1, 0, ns, 0
    for name, size in workloads.items():
        yield "runtime_init", name, vm, size, 1, 0, 6000, 0
        frames = {vm: (2, 0, 0), jit: (2, 0, 0) if name == "forms_native" else (0, 2, 0)}
        if aot:
            frames[aot_engine] = (0, 0, 0) if name == "maps" else (1, 0, 1)
        for engine, observed in frames.items():
            for backend, count in zip(("interpreted", "jit", "aot"), observed, strict=True):
                yield f"execution_frames_{backend}", name, engine, size, 1, 0, 0, count
            if engine != vm and not observed[1 if engine == jit else 2]:
                yield "native_unsupported_probe", name, engine, size, 1, 0, 0, 0
            else:
                batch = 4 if name == "entry" else 1
                yield "execute", name, engine, size, batch, 0, batch * 3000, -42 * batch
        batch = 4 if name == "entry" else 1
        yield "execute", name, lua, size, batch, 0, batch * 2000, -42 * batch


class LuaNativeHarnessTests(unittest.TestCase):
    def test_combined_command_builds_once_and_publishes_all_47_classified_workloads(self):
        calls = []
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            executable = root / "target/release" / ("kagari-lua-benchmark.exe" if os.name == "nt"
                                                     else "kagari-lua-benchmark")

            def runner(argv, *, cwd, stdout, stderr, check):
                calls.append(argv)
                self.assertEqual(cwd, root)
                self.assertTrue(check)
                if argv[0] == "cargo":
                    executable.parent.mkdir(parents=True, exist_ok=True)
                    executable.write_bytes(b"synthetic runner")
                    return
                suite = "forms" if "--source-forms" in argv else "micro" if "--micro-ops" in argv else "original"
                self.assertEqual(argv[0], str(executable.resolve()))
                self.assertIn("--aot", argv)
                self.assertIn("--check", argv)
                self.assertNotIn("--interpreter-only", argv)
                self.assertEqual("--fixture-evidence" in argv, suite != "original")
                self.assertEqual("--reverse" in argv, len(calls) % 2 == 1)
                writer = csv.writer(stdout)
                writer.writerow(FIELDS)
                writer.writerows(runner_rows(suite))
                for name in fixture_names(suite):
                    stderr.write(f"BENCH_FIXTURE,{name},{name.encode().hex()}\n".encode())

            with patch("benchmark_lua.ROOT", root), patch("benchmark_lua.command", return_value="synthetic"), \
                    patch("benchmark_lua.machine", return_value={"platform": "test"}), \
                    patch("benchmark_lua.read_input", return_value=b'[[package]]\nname="lua-src"\nversion="551.0.2"\n'), \
                    patch("benchmark_lua.workload_digest", return_value="a" * 64), \
                    patch("benchmark_lua.fixture_hashes", side_effect=lambda names: {
                        name: hashlib.sha256(name.encode()).hexdigest() for name in names}), \
                    patch("benchmark_lua.subprocess.run", side_effect=runner), \
                    patch.object(sys, "argv", ["benchmark_lua.py", "--all-native", "--check", "--runs", "2"]), \
                    redirect_stdout(io.StringIO()):
                main()

            self.assertEqual(len(calls), 7)
            self.assertEqual(calls[0][:4], ["cargo", "build", "--release", "--locked"])
            output, = (root / "target/lua-comparison").glob("*-all-native-check")
            report = json.loads((output / "results.json").read_text(encoding="utf-8"))
            native = {(row["suite"], row["workload"]): row for row in report["native_comparison"]}
            self.assertEqual(len(report["lua_comparison"]), 47)
            self.assertEqual(len(native), 47)
            for row in native.values():
                self.assertEqual(set(row["routes"]), {"kagari_vm", "kagari_jit", "kagari_aot", "lua54"})
                for engine in ("kagari_jit", "kagari_aot"):
                    self.assertIn(row["routes"][engine]["status"], ("full-native", "mixed", "unsupported"))
            self.assertEqual(native["original", "entry"]["routes"]["kagari_jit"]["hot_median_ns"], 3000)
            self.assertEqual(native["original", "entry"]["routes"]["kagari_aot"]["status"], "mixed")
            self.assertIsNone(native["original", "maps"]["routes"]["kagari_aot"]["hot_median_ns"])
            fallback = native["forms", "forms_native"]["routes"]["kagari_jit"]
            self.assertEqual(fallback["status"], "unsupported")
            self.assertEqual([probe["run"] for probe in fallback["probes"]], [0, 1])
            self.assertEqual(fallback["probes"][0]["frames"], {"interpreted": 2, "jit": 0, "aot": 0})
            forms, = [row for row in report["native_images"] if row["suite"] == "forms"]
            self.assertEqual((forms["image"], forms["code_bytes"]["kagari_jit"], forms["code_bytes"]["kagari_aot"]),
                             ("forms_module", [733, 733], [977, 977]))
            self.assertEqual(len(report["native_images"]), 37)
            per_suite = json.loads((output / report["suites"]["original"]).read_text(encoding="utf-8"))
            self.assertEqual(per_suite["metadata"]["suite"], "original")
            self.assertIn("code_bytes", {row["phase"] for row in per_suite["raw"]})
            self.assertNotIn("code_bytes", {row["phase"] for row in per_suite["summary"]})
            markdown = (output / "lua-comparison.md").read_text(encoding="utf-8")
            self.assertIn("| `original` / `entry` | 3.000 (interpreted) | 3.000 (full-native) | 3.000 (mixed) | 2.000 |", markdown)
            self.assertIn("unsupported (image not deployed)", markdown)
            self.assertIn("| `forms` / `forms_module` | 7.000 | 13.000 | 17.000 | 19.000 | 23.000 | 29.000 |", markdown)
            self.assertIn("| `forms` / `forms_module` | 0 | 733 | 977 |", markdown)

    def test_no_requested_native_route_can_be_silently_omitted_or_mislabeled(self):
        report = {"metadata": dict(suite="original", workload=None, interpreter_only=False, aot=False,
                                   paired=False, runs=1, samples_per_process=1, setup_samples_per_workload=1),
                  "raw": [dict(zip(FIELDS, row, strict=True), run=0, pair=0, variant="candidate")
                          for row in runner_rows("original", aot=False)]}
        actual = native_report(report)
        self.assertTrue(all("kagari_aot" not in row["routes"] for row in actual["native_comparison"]))
        for phase, field, value, error in (
            ("execution_frames_jit", "drop", None, "missing/duplicate samples"),
            ("execution_frames_aot", "checksum", 1, "unexpected backend observed"),
            ("execution_frames_jit", "ns", 10, "invalid observation"),
            ("execute", "checksum", -43, "changed execution size/batch/checksum"),
        ):
            with self.subTest(phase=phase, field=field):
                broken = copy.deepcopy(report)
                row = next(row for row in broken["raw"] if row["phase"] == phase
                           and row["workload"] == "entry" and row["engine"] == "kagari_jit")
                if field == "drop":
                    broken["raw"].remove(row)
                else:
                    row[field] = value
                with self.assertRaisesRegex(EvidenceError, error):
                    native_report(broken)

    def test_focused_micro_modes_are_explicit_and_interpreter_only(self):
        _, args, _ = parse_args(["--micro-ops", "--group", "enum", "--kagari-only", "--precompile"])
        self.assertTrue(args.interpreter_only)
        self.assertEqual(args.micro_cases, ["enum_match", "enum_construct_match", "option_chain", "result_chain"])
        _, args, _ = parse_args(["--micro-ops", "--only", "result_chain,option_chain"])
        self.assertEqual(args.micro_cases, ["result_chain", "option_chain"])
        for flags in (["--only", ""], ["--only", "missing"], ["--only", "enum_match,enum_match"],
                      ["--only", "enum_match", "--group", "calls"], ["--kagari-only", "--aot"],
                      ["--precompile", "--micro-counts"]):
            with self.subTest(flags=flags), redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
                parse_args(["--micro-ops", *flags])
        with redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
            parse_args(["--source-forms", "--kagari-only"])

    def test_route_selection_keeps_interpreter_evidence_separate(self):
        for selection in ((), ("--source-forms",), ("--micro-ops",), ("--workload", "entry")):
            for extra in ((), ("--aot",)):
                with self.subTest(selection=selection, extra=extra):
                    _, args, _ = parse_args([*selection, *extra])
                    self.assertFalse(args.interpreter_only)
                    self.assertEqual(args.aot, bool(extra))
        for selection in (("--source-forms", "--interpreter-only"), ("--micro-ops", "--micro-counts"),
                          ("--cost-breakdown", "--cost-counts"), ("--execution-controls",), ("--numeric-matrix",),
                          ("--shared-generic-migration", "fixed"), ("--freeze-baseline", "before.exe"),
                          ("--baseline-executable", "before.exe")):
            with self.subTest(selection=selection):
                _, args, _ = parse_args(selection)
                self.assertTrue(args.interpreter_only)
                with redirect_stderr(io.StringIO()), self.assertRaises(SystemExit) as error:
                    parse_args(["--aot", *selection])
                self.assertEqual(error.exception.code, 2)
        with redirect_stderr(io.StringIO()), self.assertRaises(SystemExit) as error:
            parse_args(["--all-native", "--workload", "entry"])
        self.assertEqual(error.exception.code, 2)


if __name__ == "__main__":
    unittest.main()
