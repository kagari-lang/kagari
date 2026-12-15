"""Exercise the unified CLI without building or starting benchmark workers."""
from contextlib import redirect_stderr, redirect_stdout
import io
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "scripts"))

import bench


class BenchmarkCliTests(unittest.TestCase):
    def test_inventory_does_not_load_awfy_or_platform_drivers(self):
        with (patch.dict(sys.modules, {"awfy": None, "windows": None, "macos": None}),
              redirect_stdout(io.StringIO()) as output):
            self.assertEqual(bench.main(["list"]), 0)
            for suite in ("awfy", "matched", "micro", "embedding", "runtime", "stdlib", "frontend"):
                self.assertIn(f"{suite}:", output.getvalue())
            bench.main(["list", "micro"])
            self.assertIn("calls: switch_call, delta_call, delta_pair, delta_window, tail_recursion, call_one_arg_scalar",
                          output.getvalue())

    def test_awfy_owns_options_and_exit_status_but_not_sampling(self):
        awfy = Mock()
        awfy.main.return_value = 7
        with patch.dict(sys.modules, {"awfy": awfy}):
            for action in ("list", "check", "run", "count"):
                extra = [] if action == "list" else ["--engines", "vm,lua", "--only=havlak"]
                with self.subTest(action=action):
                    self.assertEqual(bench.main([action, "awfy", *extra]), 7)
                    awfy.main.assert_called_once_with(action, extra)
                    awfy.main.reset_mock()
        for system, module in (("Windows", "windows"), ("Darwin", "macos")):
            sampler = Mock()
            with (self.subTest(system=system), patch.object(bench.platform, "system", return_value=system),
                  patch.dict(sys.modules, {module: sampler, "awfy": None})):
                self.assertEqual(bench.main(["profile", "awfy", "--only", "havlak"]), 0)
                sampler.main.assert_called_once_with(["awfy", "--only", "havlak"])

    def test_awfy_reference_and_named_baselines(self):
        awfy = Mock()
        awfy.main.return_value = 7
        options = ["--only=havlak", "--runs", "2"]
        with patch.dict(sys.modules, {"awfy": awfy}):
            self.assertEqual(bench.main(["reference", "awfy", *options]), 7)
            awfy.main.assert_called_once_with("reference", options)
            awfy.main.reset_mock()
            self.assertEqual(bench.main(["freeze", "--name", "before", "--suite", "awfy", *options]), 7)
            awfy.main.assert_called_once_with("freeze", ["--name", "before", *options])
            awfy.main.reset_mock()
            self.assertEqual(bench.main(["run", "awfy", "--baseline", "before", *options]), 7)
            awfy.main.assert_called_once_with("run", ["--baseline", "before", *options])

    def test_reference_is_awfy_only(self):
        with (patch.object(bench.matched, "main") as run, redirect_stderr(io.StringIO()),
              self.assertRaises(SystemExit) as status):
            bench.main(["reference", "matched"])
        self.assertEqual(status.exception.code, 2)
        run.assert_not_called()

    def test_matched_routes_reach_the_existing_argument_contract(self):
        for command, suite, option in (
            ("check matched --all-native --runs 1", "all-native", "aot"),
            ("run matched --only entry", "original", "workload"),
            ("run matched --group numeric", "numeric", "numeric_matrix"),
            ("check embedding", "forms", "source_forms"),
            ("run runtime --group controls", "controls", "execution_controls"),
            ("count matched --group cost", "cost", "cost_counts"),
            ("count micro --group calls", "micro", "micro_counts"),
        ):
            with self.subTest(command=command), patch.object(bench.matched, "main") as run:
                self.assertEqual(bench.main(command.split()), 0)
                _, args, selected = bench.matched.parse_args(*run.call_args.args)
                self.assertEqual(selected, suite)
                self.assertTrue(getattr(args, option))
                self.assertEqual(args.check, not command.startswith("run"))
                if args.check:
                    self.assertEqual(args.runs, 1)

    def test_sampling_expands_micro_groups_without_loading_awfy(self):
        with (patch.object(bench, "profile", return_value=0) as sample,
              patch.dict(sys.modules, {"awfy": None})):
            bench.main(["profile", "micro", "--group", "calls"])
            sample.assert_called_once_with(["--micro-ops", *bench.MICRO_GROUPS["calls"]])
            sample.reset_mock()
            bench.main(["profile", "embedding", "--only", "host_callback"])
            sample.assert_called_once_with(["--source-forms", "--only", "host_callback"])

    def test_freeze_and_pair_resolve_the_same_micro_image(self):
        flags = ["--group", "calls", "--kagari-only", "--precompile"]
        with (tempfile.TemporaryDirectory() as tmp, patch.object(bench.baseline, "ROOT", Path(tmp)),
              patch.object(bench.matched, "main") as run):
            bench.main(["freeze", "--name", "before-1"])
            _, original, suite = bench.matched.parse_args(*run.call_args.args)
            self.assertEqual(suite, "original")
            bench.main(["freeze", "--name", "before-1", "--suite", "micro", *flags])
            _, frozen, suite = bench.matched.parse_args(*run.call_args.args)
            self.assertEqual(suite, "micro")
            self.assertEqual(frozen.freeze_baseline, original.freeze_baseline)
            self.assertEqual(frozen.freeze_baseline.parent, Path(tmp) / "target/bench/baselines/before-1")
            bench.main(["run", "micro", "--baseline", "before-1", *flags])
            _, paired, suite = bench.matched.parse_args(*run.call_args.args)
            self.assertEqual(paired.baseline_executable, frozen.freeze_baseline)
            self.assertEqual((frozen.runs, paired.runs), (1, 7))
            for options in (frozen, paired):
                self.assertTrue(options.precompile and options.kagari_only and options.interpreter_only)
                self.assertEqual(options.micro_cases, list(bench.MICRO_GROUPS["calls"]))

    def test_no_freeze_path_escape_or_overrides(self):
        with patch.object(bench.matched, "main") as run, redirect_stderr(io.StringIO()):
            for name in ("", ".", "..", "../escape", r"..\escape", "/abs", "C:drive", "CON", "a."):
                with self.subTest(name=name), self.assertRaises(SystemExit):
                    bench.main(["freeze", "--name", name])
            with self.assertRaises(SystemExit):
                bench.main(["freeze", "--name", "before", "--freeze-baseline=outside"])
            run.assert_not_called()

    def test_awfy_rejects_baseline_paths_before_dispatch(self):
        awfy = Mock()
        with patch.dict(sys.modules, {"awfy": awfy}), redirect_stderr(io.StringIO()):
            for command in (
                "freeze --name ../escape --suite awfy",
                "freeze --name before --suite awfy --freeze-baseline=outside",
                "run awfy --baseline ../escape",
                "run awfy --baseline=C:drive",
                "run awfy --baseline-executable outside",
                "run awfy --baseline before --baseline-report=outside",
            ):
                with self.subTest(command=command), self.assertRaises(SystemExit) as status:
                    bench.main(command.split())
                self.assertEqual(status.exception.code, 2)
            awfy.main.assert_not_called()

    def test_experiment_and_frontend_forward_driver_arguments(self):
        with patch.object(bench.experiments, "run", return_value=0) as run:
            bench.main(["check", "stdlib", "--group", "collections", "--only", "hashmap_hit", "--", "--reverse"])
            run.assert_called_once_with("stdlib", "collections", True, "hashmap_hit", ["--reverse"])
        with patch.object(bench.frontend, "run", return_value=0) as run:
            bench.main(["run", "frontend", "--group", "lsp", "--", "--files", "250"])
            run.assert_called_once_with("lsp", False, ["--files", "250"])

    def test_gates_preserve_failure_exit(self):
        with patch.object(bench.gates, "main", side_effect=SystemExit(1)) as gates, self.assertRaises(SystemExit) as status:
            bench.main(["gates", "results.json", "--target", "calls=0.9"])
        self.assertEqual(status.exception.code, 1)
        gates.assert_called_once_with(["results.json", "--target", "calls=0.9"])
