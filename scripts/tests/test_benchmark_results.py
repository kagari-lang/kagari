"""Process evidence must fail closed and preserve the declared paired estimator."""
import copy
import hashlib
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from benchmark_lua import (
    cutover_evidence, locked_lua_version, parse_cost_counts, process_fixture_hashes,
    render_lua_comparison, workload_digest,
)
from benchmark_results import (
    COST_ITERATIONS, MICRO_CASES, ORIGINAL, EvidenceError, compare, compare_lua_routes,
    cost_deltas, diagnostic_process_summary, expected_rows, fixture_names, process_summary,
    summarize, validate_baseline, validate_report,
)


def metadata(paired=False, runs=1):
    return dict(rustc="test compiler", cargo="test cargo", machine={"cpu": "test"},
                profile="release", features="source,native", parallelism="default",
                environment={}, workload_sha256="a" * 64, lock_sha256="b" * 64,
                suite="original", workload="calls", samples_per_process=11,
                warmups_per_route=3, setup_samples_per_workload=1, setup_scope="per workload",
                interpreter_only=True, check=False, binary_sha256="c" * 64,
                revision="baseline", runs=runs, paired=paired,
                candidate_executable="C:/bench/candidate.exe", baseline_executable="C:/bench/baseline.exe")


def fixture(before=None, after=None):
    before = before or [100] * 7
    after = after or [90] * 7
    baseline = dict(metadata=metadata(), raw=[])
    report = dict(metadata=metadata(True, len(before)), raw=[], baseline=baseline)
    report["metadata"]["baseline_binary_sha256"] = baseline["metadata"]["binary_sha256"]
    for destination in (baseline, report):
        config = destination["metadata"]
        for run in range(config["runs"] * (2 if config["paired"] else 1)):
            pair = run // 2 if config["paired"] else run
            order = ("baseline", "candidate") if pair % 2 == 0 else ("candidate", "baseline")
            variant = order[run % 2] if config["paired"] else "candidate"
            value = (before if variant == "baseline" else after)[pair] if config["paired"] else 100
            for (phase, workload, engine), samples in expected_rows(config).items():
                for sample in range(samples):
                    destination["raw"].append(dict(phase=phase, workload=workload, engine=engine,
                        size=10, batch=1, sample=sample, ns=value,
                        checksum=42 if phase == "execute" else 0,
                        run=run, pair=pair, variant=variant))
    return report


class BenchmarkResultsTests(unittest.TestCase):
    def test_runtime_cutover_requires_frozen_harness_and_identical_workload_inputs(self):
        lock = b'[[package]]\nname = "fixture"\nversion = "1.0.0"\nsource = "registry"\n'
        changed_lock = lock + b'[[package]]\nname = "workspace"\nversion = "0.1.0"\n'

        def frozen(path):
            return lock if path == Path("Cargo.lock") else str(path).encode()

        def candidate(path):
            if path == Path("Cargo.lock"):
                return changed_lock
            return frozen(path) + (b"Compact adapter" if path.name == "main.rs" else b"")

        revision = "a" * 40
        baseline = dict(metadata(), revision=revision, git_status="", lock_sha256=hashlib.sha256(lock).hexdigest(),
                        workload_sha256=workload_digest("original", read=frozen))
        current = dict(metadata(), lock_sha256=hashlib.sha256(changed_lock).hexdigest(),
                       workload_sha256=workload_digest("original", read=candidate))

        def git_show(args, cwd):
            self.assertEqual(args[:2], ["git", "show"])
            before, path = args[2].split(":", 1)
            self.assertEqual(before, revision)
            return frozen(Path(path))

        with patch("benchmark_lua.subprocess.check_output", side_effect=git_show), \
                patch("benchmark_lua.read_input", side_effect=candidate) as read:
            evidence = cutover_evidence(current, baseline)
            self.assertNotEqual(evidence["baseline_workload_sha256"], evidence["candidate_workload_sha256"])
            with self.assertRaisesRegex(EvidenceError, "frozen harness or lockfile"):
                cutover_evidence(current, dict(baseline, workload_sha256="f" * 64))
            read.side_effect = lambda path: candidate(path) + (b"new input" if path.name == "calls.kgr" else b"")
            with self.assertRaisesRegex(EvidenceError, "changed measured workload input"):
                cutover_evidence(current, baseline)
            read.side_effect = lambda path: candidate(path).replace(b'1.0.0', b'1.0.1')
            with self.assertRaisesRegex(EvidenceError, "changed external package identities"):
                cutover_evidence(current, baseline)

    def test_workload_identity_tracks_inputs_without_tracking_runtime_changes(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            benchmark = root / "benchmarks/lua-comparison"
            originals = [f"workloads/{name}.{ext}" for name in ORIGINAL for ext in ("kgr", "lua")]
            forms = ["workloads/source_forms.kgr", "workloads/source_forms_numeric.kgr"]
            migration = [f"workloads/source_forms_shared_generic_{variant}.kgr" for variant in ("legacy", "fixed")]
            for name in ["src/main.rs", "src/workloads.rs", "src/forms.rs", "src/profile.rs",
                         *originals, *forms, *migration]:
                path = benchmark / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(name)
            with patch("benchmark_lua.ROOT", root):
                original = workload_digest("original")
                strict = workload_digest("forms")
                legacy = workload_digest("forms-migration", "legacy")
                fixed = workload_digest("forms-migration", "fixed")
                (root / "runtime.rs").write_text("changed runtime")
                (benchmark / "src/profile.rs").write_text("changed profiler")
                (benchmark / migration[1]).write_text("changed fixed fixture")
                self.assertEqual(workload_digest("forms-migration", "legacy"), legacy)
                self.assertNotEqual(workload_digest("forms-migration", "fixed"), fixed)
                self.assertEqual(workload_digest("forms"), strict)
                for index, name in enumerate(forms):
                    with self.subTest(fixture=name):
                        (benchmark / name).write_text(f"changed input {index}")
                        new_strict = workload_digest("forms")
                        self.assertNotEqual(new_strict, strict)
                        strict = new_strict
                self.assertEqual(workload_digest("original"), original)
                (benchmark / "workloads/calls.kgr").write_text("changed input")
                self.assertNotEqual(workload_digest("original"), original)

    def test_process_evidence_hashes_exact_embedded_bytes_and_rejects_duplicates(self):
        with tempfile.TemporaryDirectory() as directory:
            stderr = Path(directory) / "process.stderr.log"
            source = b"// non-ASCII: \xc3\xa9\r\n"
            line = b"BENCH_FIXTURE,source_forms.kgr," + source.hex().encode() + b"\r\n"
            stderr.write_bytes(b"unrelated diagnostic\n" + line)
            self.assertEqual(process_fixture_hashes(stderr), {"source_forms.kgr": hashlib.sha256(source).hexdigest()})
            stderr.write_bytes(line + line)
            with self.assertRaisesRegex(EvidenceError, "duplicate fixture"):
                process_fixture_hashes(stderr)

    def test_cost_increments_subtract_controls_inside_each_process(self):
        config = dict(metadata(runs=3), suite="cost", workload=None, samples_per_process=1)
        config["fixture_sha256"] = {name: "d" * 64 for name in fixture_names("cost")}
        report = dict(metadata=config, raw=[], process_fixtures=[config["fixture_sha256"]] * 3)
        control = (1000, 20000, 100000)
        case = (25000, 21000, 99000)
        for run in range(3):
            for phase, workload, engine in expected_rows(config):
                ns = 5000
                if engine == "kagari_vm" and workload == "cost_numeric_control":
                    ns = control[run]
                if engine == "kagari_vm" and workload == "cost_numeric_casts":
                    ns = case[run]
                report["raw"].append(dict(run=run, pair=run, variant="candidate", phase=phase,
                                          workload=workload, engine=engine, size=COST_ITERATIONS,
                                          batch=1, sample=0, ns=ns, checksum=0))
        cast = next(row for row in cost_deltas(process_summary(report)) if row["case"] == "numeric_casts")
        self.assertEqual(cast["kagari_vm"], {"median_ns": 0.2, "min_ns": -0.2, "max_ns": 4.8})
        self.assertEqual(cast["lua54"]["median_ns"], 0)
        self.assertEqual(cast["gap"], cast["kagari_vm"])
        report["raw"][0]["size"] -= 1
        with self.assertRaisesRegex(EvidenceError, "one complete fixed-size loop"):
            process_summary(report)

    def test_micro_comparison_pairs_by_process_and_requires_full_size(self):
        config = dict(metadata(runs=3), suite="micro", workload=None, samples_per_process=1)
        config["fixture_sha256"] = {name: "d" * 64 for name in fixture_names("micro")}
        report = dict(metadata=config, raw=[], process_fixtures=[config["fixture_sha256"]] * 3)
        for run in range(3):
            for phase, workload, engine in expected_rows(config):
                ns = 100
                if phase == "execute" and workload == "tail_recursion":
                    ns = ((10, 10, 100) if engine == "kagari_vm" else (10, 100, 100))[run]
                report["raw"].append(dict(run=run, pair=run, variant="candidate", phase=phase,
                                          workload=workload, engine=engine, size=MICRO_CASES[workload],
                                          batch=1, sample=0, ns=ns, checksum=0))
        counts = {"tail_recursion": {"kagari_total": 10016, "units": 1000}}
        comparison = compare_lua_routes(process_summary(report), counts)
        tail = next(row for row in comparison if row["workload"] == "tail_recursion")
        self.assertEqual((tail["kagari_ns"], tail["lua_ns"], tail["ratio"], tail["ratio_min"]),
                         (10, 100, 1, 0.1))
        self.assertEqual(tail["compact_per_unit"], 10.016)
        self.assertNotIn("compact_per_unit", next(row for row in comparison if row is not tail))
        report["raw"][0]["size"] -= 1
        with self.assertRaisesRegex(EvidenceError, "one complete fixed-size entry"):
            process_summary(report)

    def test_focused_vm_pair_consumes_only_its_frozen_artifacts(self):
        config = dict(metadata(), suite="micro", workload=None, kagari_only=True, precompiled=True,
                      fixture_sha256={name: "d" * 64 for name in fixture_names("micro")},
                      micro_cases=["enum_match", "result_chain"],
                      kbc_sha256={"enum_match": "e" * 64, "result_chain": "f" * 64})
        current = dict(config, paired=True, runs=7, micro_cases=["result_chain"],
                       baseline_binary_sha256=config["binary_sha256"], binary_sha256="1" * 64,
                       baseline_kbc_sha256={"result_chain": "f" * 64}, kbc_sha256={"result_chain": "2" * 64})

        def evidence(meta, runs):
            rows = []
            for run in range(runs):
                variant = "baseline" if meta["paired"] and run % 4 in (0, 3) else "candidate"
                for name in meta["micro_cases"]:
                    for phase in ("artifact_read", "artifact_prepare", "program_link", "runtime_init", "execute"):
                        for sample in range(11 if phase == "execute" else 1):
                            rows.append(dict(run=run, pair=run // 2, variant=variant, phase=phase, workload=name,
                                             engine="kagari_vm", size=50_003, batch=1, sample=sample, ns=90,
                                             checksum=42 if phase == "execute" else 0))
            return dict(metadata=meta, raw=rows, process_fixtures=[meta["fixture_sha256"]] * runs)

        baseline = evidence(config, 1)
        report = dict(evidence(current, 14), baseline=baseline)
        result = compare(report)
        self.assertEqual([gate["workload"] for gate in result["gates"]], ["result_chain"])
        self.assertIn("1/29", result["scope"])
        for change, message in ((dict(kagari_only=False), "kagari_only"),
                                (dict(micro_cases=["array_ref_rw"]), "absent"),
                                (dict(baseline_kbc_sha256=current["kbc_sha256"]), "baseline KBC")):
            with self.subTest(change=change), self.assertRaisesRegex(EvidenceError, message):
                validate_baseline(current | change, baseline)
        report["raw"].pop()
        with self.assertRaisesRegex(EvidenceError, "missing/duplicate samples"):
            compare(report)

    def test_lua_comparison_ignores_baseline_and_jit_but_requires_complete_pairs(self):
        report = fixture(before=[80, 80, 80], after=[10, 10, 100])
        for row in report["raw"]:
            if row["variant"] == "candidate" and row["phase"] == "execute" and row["engine"] == "lua54":
                row["ns"] = (10, 100, 100)[row["pair"]]
        processes = process_summary(report)
        jit = dict(processes[-1], engine="kagari_jit", phase="execute", workload="calls",
                   variant="candidate", median_ns=3_500)
        processes.append(jit)
        comparison, = compare_lua_routes(processes)
        self.assertEqual((comparison["processes"], comparison["ratio"], comparison["ratio_min"]),
                         (3, 1, 0.1))
        self.assertNotIn("compact_per_unit", comparison)
        config = dict(report["metadata"], git_status="", interpreter_only=False,
                      machine={"cpu": "test CPU", "platform": "test OS"},
                      lua_version=locked_lua_version(b'[[package]]\nname="lua-src"\nversion="551.0.2"\n'))
        markdown = render_lua_comparison(config, [comparison], summarize(processes))
        self.assertIn("PUC Lua 5.4.9", markdown)
        self.assertIn("| `original` / `calls` | 0.010 | 0.100 | 1.00× [0.10, 1.00] | 3 |  |", markdown)
        self.assertIn("## Separate Kagari JIT timings", markdown)
        self.assertIn("| `calls` | 3.500 |", markdown)
        processes = [row for row in processes if not (row["run"] == 1 and row["engine"] == "lua54"
                                                      and row["phase"] == "execute")]
        with self.assertRaisesRegex(EvidenceError, "missing same-process"):
            compare_lua_routes(processes)

    def test_cost_opcode_observation_requires_matching_workload_and_totals(self):
        sample = ("PROFILE_WORKLOAD,cost_numeric_casts\nLUA_INSTRUCTION_TOTAL,3\n"
                  "INSTRUCTION_TOTAL,5\nINSTRUCTION,NumericConvert,4\nINSTRUCTION,ReturnScalar,1\n")
        stats = parse_cost_counts("cost_numeric_casts", sample)
        self.assertEqual(stats["kagari_opcodes"]["NumericConvert"], 4)
        self.assertEqual(stats["lua_hook_events"], 3)
        with self.assertRaisesRegex(EvidenceError, "incomplete instruction evidence"):
            parse_cost_counts("cost_numeric_bits", sample)
        with self.assertRaisesRegex(EvidenceError, "incomplete instruction evidence"):
            parse_cost_counts("cost_numeric_casts", sample.replace("NumericConvert,4", "NumericConvert,3"))

    def test_setup_and_lua_changes_are_diagnostics_only(self):
        report = fixture(after=[88] * 7)
        for row in report["raw"]:
            if row["variant"] == "candidate" and (row["phase"] != "execute" or row["engine"] == "lua54"):
                row["ns"] = 200
        result = compare(report, {"calls": 0.90})
        self.assertTrue(result["passed"])
        self.assertEqual(len(result["gates"]), 1)
        self.assertTrue(all(row["ratio"] == 2 for row in result["diagnostics"]))
        self.assertTrue(all("status" not in row for row in result["diagnostics"]))
        # Diagnostic timings do not gate execution, but incomplete evidence still fails.
        report["raw"].pop()
        with self.assertRaises(EvidenceError):
            compare(report)

    def test_image_paths_are_recorded(self):
        for field in ("candidate_executable", "baseline_executable"):
            for replacement in (None, "relative.exe"):
                with self.subTest(field=field, replacement=replacement):
                    report = fixture()
                    report["metadata"][field] = replacement
                    with self.assertRaises(EvidenceError):
                        compare(report)

    def test_summary_uses_process_medians_instead_of_pooling(self):
        distributions = [[0, 0, 0], [1, 10, 10], [2, 11, 11]]
        rows = [dict(phase="execute", workload="calls", engine="kagari_vm", run=run,
                     pair=run, variant="candidate", ns=2 * value, batch=2)
                for run, values in enumerate(distributions) for value in values]
        self.assertEqual(summarize(diagnostic_process_summary(rows))[0]["median_ns"], 10)

    def test_paired_median_is_not_ratio_of_aggregate_medians(self):
        result = compare(fixture([10, 10, 10, 100, 100, 100, 100], [9, 9, 9, 9, 90, 90, 90]))
        self.assertTrue(result["passed"])
        self.assertAlmostEqual(result["gates"][0]["ratio"], 0.9)
        self.assertAlmostEqual(result["gates"][0]["min_ratio"], 0.09)
        self.assertAlmostEqual(result["gates"][0]["max_ratio"], 0.9)

    def test_missing_and_duplicate_rows_or_processes_are_rejected(self):
        for operation in (lambda rows: rows.pop(), lambda rows: rows.append(rows[0].copy()),
                          lambda rows: rows.__setitem__(slice(None), [r for r in rows if r["run"] != 3]),
                          lambda rows: rows.__setitem__(slice(None), [r for r in rows if r["phase"] != "execute"])):
            with self.subTest(operation=operation):
                report = fixture()
                operation(report["raw"])
                with self.assertRaises(EvidenceError):
                    compare(report)

    def test_pair_sample_checksum_and_configuration_tampering_is_rejected(self):
        for key, value in (("pair", 1), ("variant", "candidate"), ("sample", 1),
                           ("checksum", -1), ("size", 11), ("batch", 2), ("ns", -1)):
            with self.subTest(key=key):
                report = fixture()
                report["raw"][0][key] = value
                with self.assertRaises(EvidenceError):
                    compare(report)
        for key in ("workload_sha256", "lock_sha256", "rustc", "machine", "baseline_binary_sha256"):
            with self.subTest(key=key):
                report = fixture()
                report["metadata"][key] = "different"
                with self.assertRaises(EvidenceError):
                    compare(report)

    def test_consistently_changed_checksum_is_not_a_new_baseline(self):
        report = fixture()
        for row in report["raw"]:
            if row["phase"] == "execute":
                row["checksum"] = 43
        with self.assertRaises(EvidenceError):
            compare(report)

    def test_thresholds_use_one_ratio_without_an_extra_margin(self):
        self.assertTrue(compare(fixture(after=[88] * 7), {"calls": 0.90})["passed"])
        self.assertFalse(compare(fixture(after=[91] * 7), {"calls": 0.90})["passed"])
        result = compare(fixture(after=[90] * 7), {"calls": 0.90})
        self.assertTrue(result["passed"])
        with self.assertRaises(EvidenceError):
            compare(fixture(), {"absent": 0.9})

    def test_zero_timing_and_insufficient_samples_cannot_pass(self):
        result = compare(fixture(before=[0] * 7))
        self.assertFalse(result["passed"])
        self.assertTrue(all(row["status"] == "inconclusive" for row in result["gates"]))
        with self.assertRaises(EvidenceError):
            compare(fixture(before=[100] * 6, after=[90] * 6))

    def test_baseline_configuration_cannot_be_omitted(self):
        report = fixture()
        del report["baseline"]["metadata"]["machine"]
        with self.assertRaises(EvidenceError):
            compare(report)

    def test_focused_workload_uses_the_full_frozen_contract(self):
        report = fixture(after=[88] * 7)
        baseline = report["baseline"]
        baseline["metadata"]["workload"] = None
        baseline["raw"] = [dict(row, workload=name) for name in ORIGINAL for row in baseline["raw"]]
        self.assertTrue(compare(report, {"calls": 0.9})["passed"])
        baseline["raw"] = [row for row in baseline["raw"] if row["workload"] != "fibonacci"]
        with self.assertRaises(EvidenceError):
            compare(report)

    def test_forms_require_separate_setup_and_all_expected_workloads(self):
        report = fixture()["baseline"]
        fixtures = {"source_forms.kgr": "0" * 64, "source_forms_numeric.kgr": "1" * 64}
        report["metadata"].update(suite="forms", workload=None, fixture_sha256=fixtures)
        report["process_fixtures"] = [fixtures.copy()]
        report["raw"] = []
        for (phase, workload, engine), count in expected_rows(report["metadata"]).items():
            for sample in range(count):
                report["raw"].append(dict(phase=phase, workload=workload, engine=engine,
                    size=5000, batch=1, ns=100, checksum=42 if phase == "execute" else 0,
                    sample=sample, run=0, pair=0, variant="candidate"))
        validate_report(report)
        missing = copy.deepcopy(report)
        missing["raw"] = [row for row in missing["raw"] if row["workload"] != "forms_helper"]
        with self.assertRaises(EvidenceError):
            validate_report(missing)
        with self.assertRaisesRegex(EvidenceError, "unexpected row"):
            with_legacy = copy.deepcopy(report)
            with_legacy["raw"].append(dict(report["raw"][0], workload="forms_shared_generic"))
            validate_report(with_legacy)
        for evidence in ([], [{"source_forms.kgr": "0" * 64}], [{**fixtures, "source_forms.kgr": "2" * 64}]):
            with self.subTest(evidence=evidence):
                with self.assertRaises(EvidenceError):
                    validate_report(dict(report, process_fixtures=evidence))
        current = dict(report["metadata"], baseline_binary_sha256=report["metadata"]["binary_sha256"])
        validate_baseline(current, report)
        current["fixture_sha256"] = {**fixtures, "source_forms_numeric.kgr": "2" * 64}
        with self.assertRaisesRegex(EvidenceError, "baseline fixture manifest differs"):
            validate_baseline(current, report)

    def test_migration_is_not_a_strict_pair(self):
        config = dict(metadata(), suite="forms-migration", workload=None, migration="fixed")
        rows = expected_rows(config)
        self.assertEqual({workload for _, workload, _ in rows}, {"forms_shared_generic", "forms_migration_module"})
        with self.assertRaisesRegex(EvidenceError, "migration is not a strict pair"):
            expected_rows(dict(config, paired=True))
        with self.assertRaisesRegex(EvidenceError, "migration is not a strict pair"):
            validate_baseline(config, fixture()["baseline"])

    def test_session_controls_keep_retirement_and_collection_separate(self):
        report = fixture()["baseline"]
        report["metadata"].update(suite="controls", workload=None, setup_samples_per_workload=1)
        report["raw"] = []
        for (phase, workload, engine), count in expected_rows(report["metadata"]).items():
            for sample in range(count):
                report["raw"].append(dict(phase=phase, workload=workload, engine=engine,
                    size=256, batch=1, ns=100, checksum=256 if phase == "retire" else 0,
                    sample=sample, run=0, pair=0, variant="candidate"))
        validate_report(report)
        report["raw"] = [row for row in report["raw"] if row["phase"] != "collect"]
        with self.assertRaises(EvidenceError):
            validate_report(report)


if __name__ == "__main__":
    unittest.main()
