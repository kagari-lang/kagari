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
from argparse import Namespace
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))

import gates
import jit_pair
import jit_reference
import matched
from matched import parse_args
from results import FORMS, MICRO_CASES, ORIGINAL, EvidenceError, fixture_names, native_report


FIELDS = ("phase", "workload", "engine", "size", "batch", "sample", "ns", "checksum")
LOCK = b'[[package]]\nname="lua-src"\nversion="551.0.2"\n'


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


def micro_rows(cases, *, counts=False):
    for entry in runner_rows("micro", aot=False):
        row = dict(zip(FIELDS, entry, strict=True))
        if row["workload"] not in cases:
            continue
        if row["phase"] == "source_to_artifact":
            row["phase"] = "artifact_read"
        if row["phase"] == "execute":
            if counts:
                row.update(phase="entry_check", ns=0)
            for i in range(11):
                yield dict(row, sample=i)
        else:
            yield row


class MatchedHarnessTests(unittest.TestCase):
    def test_combined_command_builds_once_and_publishes_all_classified_workloads(self):
        calls = []
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "Cargo.lock").write_bytes(LOCK.replace(b"\n", b"\r\n"))
            executable = root / "custom/release" / ("kagari-bench.exe" if os.name == "nt" else "kagari-bench")
            stale = root / "target/release" / executable.name
            stale.parent.mkdir(parents=True)
            stale.write_bytes(b"stale runner")

            def runner(argv, *, cwd, stdout, stderr, check):
                calls.append(argv)
                self.assertEqual(cwd, root)
                self.assertTrue(check)
                if argv[0] == "cargo":
                    executable.parent.mkdir(parents=True, exist_ok=True)
                    executable.write_bytes(b"synthetic runner")
                    artifact = {"reason": "compiler-artifact", "target": {"name": "kagari-bench", "kind": ["bin"]},
                                "fresh": True, "executable": str(executable)}
                    return Namespace(stdout=json.dumps(artifact).encode())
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

            with patch("environment.ROOT", root), patch("environment.command", return_value="synthetic"), \
                    patch("environment.machine", return_value={"platform": "test"}), \
                    patch("matched.workload_digest", return_value="a" * 64), \
                    patch("matched.fixture_hashes", side_effect=lambda names: {
                        name: hashlib.sha256(name.encode()).hexdigest() for name in names}), \
                    patch("matched.subprocess.run", side_effect=runner), redirect_stdout(io.StringIO()):
                matched.main(["--all-native", "--check", "--runs", "2"])

            self.assertEqual(len(calls), 7)
            self.assertEqual(calls[0], ["cargo", "build", "--release", "--locked",
                                        "-p", "kagari-bench", "--bin", "kagari-bench",
                                        "--message-format=json-render-diagnostics"])
            output, = (root / "target/bench/runs").iterdir()
            report = json.loads((output / "results.json").read_text(encoding="utf-8"))
            metadata = report["metadata"]
            self.assertEqual(metadata["timestamp_utc"], output.name)
            self.assertEqual(metadata["lock_sha256"], hashlib.sha256(LOCK).hexdigest())
            self.assertEqual(metadata["lua_version"], "PUC Lua 5.4.9 (vendored lua-src 551.0.2)")
            self.assertEqual(metadata["binary_sha256"], hashlib.sha256(b"synthetic runner").hexdigest())
            self.assertGreaterEqual(metadata["build_wall_seconds"], 0)
            native = {(row["suite"], row["workload"]): row for row in report["native_comparison"]}
            individual = {("original", name) for name in ORIGINAL} | {("micro", name) for name in MICRO_CASES}
            expected = individual | {("forms", f"forms_{name}") for name in FORMS}
            self.assertEqual(len(report["lua_comparison"]), len(expected))
            self.assertEqual(set(native), expected)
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
            images = [(row["suite"], row["image"]) for row in report["native_images"]]
            self.assertCountEqual(images, individual | {("forms", "forms_module")})
            per_suite = json.loads((output / report["suites"]["original"]).read_text(encoding="utf-8"))
            self.assertEqual(per_suite["metadata"]["suite"], "original")
            self.assertIn("code_bytes", {row["phase"] for row in per_suite["raw"]})
            self.assertNotIn("code_bytes", {row["phase"] for row in per_suite["summary"]})
            markdown = (output / "report.md").read_text(encoding="utf-8")
            self.assertIn("Lua/VM", markdown)
            self.assertIn("0.67× [0.67, 0.67]", markdown)
            self.assertEqual(report["lua_comparison"][0]["ratio"], 1.5)
            self.assertIn("| `original` / `entry` | 3.000 (interpreted) | 3.000 (full-native) | 3.000 (mixed) | 2.000 |", markdown)
            self.assertIn("unsupported (image not deployed)", markdown)
            self.assertIn("| `forms` / `forms_module` | 7.000 | 13.000 | 17.000 | 19.000 | 23.000 | 29.000 |", markdown)
            self.assertIn("| `forms` / `forms_module` | 0 | 733 | 977 |", markdown)

    def test_precompiled_freeze_and_paired_run_use_their_own_images(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            (root / "Cargo.lock").write_bytes(LOCK)
            frozen = root / "reference.exe"
            image = root / "candidate.exe"
            case = "result_chain"
            flags = ["--micro-ops", "--only", case, "--kagari-only", "--precompile"]

            def build(output, metadata, *, micro_counts=False):
                image.write_bytes(b"after" if frozen.exists() else b"before")
                metadata.update(candidate_executable=str(image), build_wall_seconds=0,
                                binary_sha256=hashlib.sha256(image.read_bytes()).hexdigest())
                return image

            def runner(argv, output, stem, fixtures):
                binary = Path(argv[0]).read_bytes()
                self.assertIn(f"--only={case}", argv)

                def row(phase, sample=0):
                    return dict(phase=phase, workload=case, engine="kagari_vm", size=MICRO_CASES[case],
                                batch=1, sample=sample, ns=100 if binary == b"before" else 110,
                                checksum=42 if phase == "execute" else 0)

                if stem == "precompile":
                    self.assertIn(f"--emit-kbc={output / 'kbc'}", argv)
                    (output / "kbc" / f"{case}.kbc").write_bytes(binary)
                    return [row("source_to_artifact")], 0, fixtures
                self.assertIn("--kagari-only", argv)
                kbc = Path(f"{frozen}.micro.kbc") if Path(argv[0]) == frozen else output / "kbc"
                self.assertIn(f"--load-kbc={kbc}", argv)
                self.assertEqual((kbc / f"{case}.kbc").read_bytes(), binary)
                rows = [row(phase) for phase in ("artifact_read", "artifact_prepare", "program_link", "runtime_init")]
                rows.extend(row("execute", i) for i in range(11))
                return rows, 1, fixtures

            with patch("environment.ROOT", root), patch("environment.command", return_value="synthetic"), \
                    patch("environment.machine", return_value={"platform": "test"}), \
                    patch("environment.build_benchmark", side_effect=build), patch("matched.run_csv", side_effect=runner), \
                    redirect_stdout(io.StringIO()):
                matched.main([*flags, "--freeze-baseline", str(frozen)])
                runs = root / "target/bench/runs"
                before, = runs.iterdir()
                self.assertIn(case, (before / "report.md").read_text(encoding="utf-8"))
                matched.main([*flags, "--baseline-executable", str(frozen)])
                after, = set(runs.iterdir()) - {before}
                (Path(f"{frozen}.micro.kbc") / f"{case}.kbc").write_bytes(b"changed")
                with self.assertRaisesRegex(EvidenceError, "baseline KBC differs"):
                    matched.main([*flags, "--baseline-executable", str(frozen)])

            self.assertIn("+10.00%", (after / "report.md").read_text(encoding="utf-8"))
            with redirect_stdout(io.StringIO()) as output, self.assertRaises(SystemExit) as status:
                gates.main([str(after / "results.json")])
            self.assertEqual(status.exception.code, 1)
            self.assertIn("candidate/baseline", output.getvalue())
            self.assertIn("change=+10.00%", output.getvalue())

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

    def test_saved_jit_workers_must_agree_on_inputs_and_show_native_execution(self):
        case = "array_i32_rw"
        fixtures = {name: "c" * 64 for name in fixture_names("micro")}
        info = dict(argv=["worker"], micro_cases=[case], fixture_sha256=fixtures)
        rows = list(micro_rows([case]))
        contracts = {}

        def read(**kwargs):
            with patch("matched.run_csv", return_value=(copy.deepcopy(rows), 0, fixtures)):
                return jit_pair.process("micro", info, Path("."), "run", [], contracts, **kwargs)

        processes, sizes = read()
        self.assertEqual(sizes, {case: 733})
        self.assertEqual([r["samples"] for r in processes if r["phase"] == "execute"], [11] * 3)
        frame = next(r for r in rows if r["phase"] == "execution_frames_interpreted" and r["engine"] == "kagari_jit")
        frame["checksum"] = 1
        with self.assertRaisesRegex(EvidenceError, "not full native"):
            read()
        frame["checksum"] = 0
        # Consistency within one worker would still allow a different result across revisions.
        for row in rows:
            if row["phase"] == "execute":
                row["checksum"] += 1
        with self.assertRaisesRegex(EvidenceError, "changed input or result"):
            read()
        with self.assertRaisesRegex(EvidenceError, "require a private entry count worker"):
            read(entry_counts=True)
        rows = list(micro_rows([case], counts=True))
        with self.assertRaisesRegex(EvidenceError, "cannot supply timings"):
            read()
        for row in rows:
            if row["phase"] == "entry_check":
                row["checksum"] += 1
        with self.assertRaisesRegex(EvidenceError, "changed input or result"):
            read(entry_counts=True)

    def test_saved_raw_batches_compare_exact_results_and_pair_process_medians(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            first, second = root / "A", root / "B"
            first.write_bytes(b"first")
            second.write_bytes(b"second")
            args = jit_pair.options(["raw", str(first), str(second)])
            seen = []

            def capture(argv, output, stem, fixtures, *, numeric):
                batch = 3 if Path(argv[0]) == first else 8
                seen.append((Path(argv[0]).name, "--reverse" in argv))
                ns = (100, 200, 300, 400) if batch == 3 else (200, 600, 300, 1600)
                elapsed = ns[int(stem[-1])] * batch
                rows = [dict(workload="case", size=9, sample=i, ns=elapsed if i < 10 else 1,
                             batch=batch, checksum=batch * -42) for i in range(11)]
                return rows, 0, None

            with patch("jit_pair.ROOT", root), patch("jit_pair.run_metadata", return_value={}), \
                    patch("matched.run_csv", side_effect=capture), redirect_stdout(io.StringIO()):
                jit_pair.run(args)
            self.assertEqual(seen, list(zip("ABBAABBA", [False] * 2 + [True] * 4 + [False] * 2, strict=True)))
            out, = (root / "target/bench/runs").iterdir()
            result = json.loads((out / "results.json").read_text(encoding="utf-8"))
            row, = result["comparison"]
            self.assertEqual(row["pair_ratios"], [2, 3, 1, 4])
            self.assertEqual(row["ratio"], 2.5)
            self.assertNotEqual(row["candidate_ns"] / row["baseline_ns"], row["ratio"])

    def test_reference_keeps_one_implementation_and_checks_even_losing_controls(self):
        times = [{("jit", "script"): 300, ("speed", "plain"): slow,
                  ("speed", "bounded"): fast, ("none", "bounded"): other,
                  ("none", "plain"): 450}
                 for slow, fast, other in [(300, 150, 100), (140, 210, 600), (280, 200, 700)]]
        contracts = {("execute", name): (250, 42, None) for name in ("script", "plain", "bounded")}
        with patch.object(jit_reference, "CASES", {"script": (1.1, ("plain", "bounded"))}), \
                patch.object(jit_reference, "LEVELS", ("none", "speed")):
            row, = jit_reference.compare(times, contracts, boundaries={})
            self.assertEqual(row["reference"], "speed/bounded")
            self.assertEqual(row["ratio"], 1.5)
            contracts["execute", "plain"] = (249, 42, None)
            with self.assertRaisesRegex(EvidenceError, "mismatch for script/plain"):
                jit_reference.compare(times, contracts, boundaries={})

    def test_reference_screens_only_physical_entries_on_the_same_warmed_artifact(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            args = Namespace(jit=root / "timed", entry_counts=root / "counts", raw=root / "raw",
                             rounds=2, overflow_checks="on")
            for path in (args.jit, args.entry_counts, args.raw):
                path.write_bytes(path.name.encode())
            cases = {name: (1.30, (name,)) for name in jit_reference.CALLS}
            orders = []

            def runner(argv, output, stem, fixtures, **kwargs):
                path = Path(argv[0])
                log = output / f"{stem}.stderr.log"
                if path == args.raw:
                    log.write_text("(overflow checks true)\nRAW_LOOP_LATCH,false", encoding="utf-8")
                    rows = [dict(workload=name, size=MICRO_CASES[name], batch=1, sample=i, checksum=-42, ns=2000)
                            for name in cases for i in range(11)]
                    return rows, 0, fixtures
                if stem == "precompile":
                    self.assertEqual(path, args.jit)
                    for name in cases:
                        (output / "kbc" / f"{name}.kbc").write_bytes(name.encode())
                    rows = [dict(phase="source_to_artifact", workload=name, engine="kagari_vm",
                                 size=MICRO_CASES[name], batch=1, sample=0, ns=1, checksum=0) for name in cases]
                    return rows, 0, fixtures
                orders.append((path, "--reverse" in argv))
                self.assertIn(f"--load-kbc={output.parent / 'micro/kbc'}", argv)
                counts = path == args.entry_counts
                mode, total = ("physical", 550044) if counts else ("runtime", 11)
                lines = ["BENCH_OVERFLOW_CHECKS,on",
                         *(f"UNOBSERVED_JIT_ENTRIES,{name},{mode},false,3,50007,11,{total}" for name in cases)]
                log.write_text("\n".join(lines), encoding="utf-8")
                return list(micro_rows(cases, counts=counts)), 0, fixtures

            with patch("jit_reference.ROOT", root), patch("jit_reference.run_metadata", return_value={}), \
                    patch("jit_reference.ORDER", ("micro", "speed")), patch("jit_reference.LEVELS", ("speed",)), \
                    patch("jit_reference.CASES", cases), patch("matched.run_csv", side_effect=runner), \
                    redirect_stdout(io.StringIO()):
                jit_reference.run(args)
            self.assertEqual(orders, [(p, reverse) for p in (args.jit, args.entry_counts) for reverse in (False, True)])
            out, = (root / "target/bench/runs").iterdir()
            result = json.loads((out / "results.json").read_text(encoding="utf-8"))
            self.assertEqual(result["runtime_entries_per_invocation"], [dict.fromkeys(cases, 1)] * 2)
            self.assertEqual(result["physical_entries_per_invocation"], [dict.fromkeys(cases, 50004)] * 2)
            self.assertEqual(result["call_screen"], dict.fromkeys(cases, "candidate"))
            self.assertTrue(all(r["jit_ns"] == [3000, 3000] for r in result["comparison"]))
            workers = json.loads((out / "metadata.json").read_text(encoding="utf-8"))["workers"]
            self.assertEqual(workers["entry_counts"]["binary_sha256"], jit_pair.digest(args.entry_counts))
            with self.assertRaisesRegex(EvidenceError, "distinct workers"):
                jit_reference.counter_worker(args.jit, workers["micro"])

    def test_cold_capacity_miss_does_not_count_as_a_warm_call(self):
        with tempfile.TemporaryDirectory() as directory:
            log = Path(directory) / "micro.log"
            lines = ["BENCH_OVERFLOW_CHECKS,on",
                     "UNOBSERVED_JIT_ENTRIES,switch_dispatch,physical,false,3,4,11,11",
                     "UNOBSERVED_JIT_ENTRIES,switch_call,physical,false,3,50007,11,11",
                     "UNOBSERVED_JIT_ENTRIES,delta_call,physical,false,3,50007,11,11",
                     "UNOBSERVED_JIT_ENTRIES,delta_pair,physical,false,3,50007,11,22",
                     "UNOBSERVED_JIT_ENTRIES,delta_window,physical,false,3,150015,11,550055",
                     "UNOBSERVED_JIT_ENTRIES,palette_call,physical,false,3,150015,11,550044"]
            expected = dict(switch_dispatch=1, switch_call=1, delta_call=1, delta_pair=2,
                            delta_window=50005, palette_call=50004)
            info = dict(overflow_checks="on", micro_cases=list(expected))
            log.write_text("\n".join(lines), encoding="utf-8")
            self.assertEqual(jit_reference.evidence("entry_counts", log, info), (expected, False))
            with self.assertRaisesRegex(EvidenceError, "invalid runtime entry evidence"):
                jit_reference.evidence("micro", log, info)
            for values, message in (("3,50007,11,12", "irregular switch_call"),
                                    ("0,0,1,1", "invalid switch_call warmup")):
                lines[2] = f"UNOBSERVED_JIT_ENTRIES,switch_call,physical,false,{values}"
                log.write_text("\n".join(lines), encoding="utf-8")
                with self.assertRaisesRegex(EvidenceError, message):
                    jit_reference.evidence("entry_counts", log, info)

    def test_window_cannot_lend_its_call_allowance_to_a_folded_pair(self):
        measured = dict(delta_pair=2, delta_window=50005, palette_call=50004)
        boundaries = jit_reference.call_screen([measured])
        self.assertEqual(boundaries, dict(delta_pair="folded", delta_window="candidate", palette_call="candidate"))
        combined = jit_reference.call_screen([measured, dict(delta_pair=50004, delta_window=50004.5,
                                                            palette_call=2)])
        self.assertEqual(combined, dict(delta_pair="ambiguous", delta_window="ambiguous", palette_call="ambiguous"))
        cases = {k: jit_reference.CASES[k] for k in ("delta_pair", "delta_pair/inline")}
        variants = (*cases["delta_pair"][1], *cases["delta_pair/inline"][1])
        contracts = {("execute", k): (250, 42, None) for k in variants}
        costs = {("speed", k): 150 for k in variants}
        costs["jit", "delta_pair"] = 130
        costs["speed", "delta_pair_bounded"] = 100
        costs["speed", "delta_pair_scalarized_bounded"] = 50
        with patch.object(jit_reference, "CASES", cases), patch.object(jit_reference, "LEVELS", ("speed",)):
            surviving = jit_reference.call_screen([dict(delta_pair=50004, delta_window=1, palette_call=2)])
            call, inline = jit_reference.compare([costs], contracts, boundaries=surviving)
            self.assertEqual((call["ratio"], call["limit"]), (1.30, 1.30))
            self.assertEqual(inline["jit_ns"], call["jit_ns"])
            self.assertIsNone(inline["limit"])
            folded, _ = jit_reference.compare([costs], contracts, boundaries=boundaries)
            self.assertEqual(folded["reference"], "speed/delta_pair_scalarized_bounded")
            self.assertEqual((folded["ratio"], folded["limit"]), (2.60, 1.10))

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
                          ("--freeze-baseline", "before.exe"),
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
