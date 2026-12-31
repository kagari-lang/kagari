"""Keep JIT, debugger and cancellation graph checks fail-closed."""

from pathlib import Path
import sys
import tempfile
import tomllib
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

import check_features


WEB_ARTIFACT_GRAPH = """kagari-web v0.0.0|
kagari-stdlib v0.0.0|
kagari-runtime v0.0.0|
kagari-exec v0.0.0|
"""
WEB_SOURCE_GRAPH = WEB_ARTIFACT_GRAPH.replace(
    "kagari-web v0.0.0|", "kagari-web v0.0.0|source"
) + "kagari v0.0.0|source,stdlib\nkagari-compiler v0.0.0|source\nkagari-source v0.0.0|\n"
WEB_ARTIFACT_CANCEL_GRAPH = """kagari-web v0.0.0|cancellation
kagari-stdlib v0.0.0|cancellation
kagari-runtime feature "cancellation"
kagari-runtime v0.0.0|cancellation
kagari-exec feature "cancellation"
kagari-exec v0.0.0|cancellation (*)
"""
WEB_SOURCE_CANCEL_GRAPH = WEB_ARTIFACT_CANCEL_GRAPH.replace(
    "kagari-web v0.0.0|cancellation", "kagari-web v0.0.0|cancellation,source"
) + "kagari v0.0.0|cancellation,source,stdlib\nkagari-compiler v0.0.0|source\nkagari-source v0.0.0|\n"


DAP_GRAPH = """kagari-dap v0.0.0|
kagari-runtime feature "debugger"
kagari-runtime v0.0.0|default,debugger (*)
serde v1.0.0|derive
serde_json v1.0.0|
"""


def dap_dependencies():
    return [
        {"name": name, "features": features, "kind": None, "optional": False, "target": None}
        for name, features in (("kagari-runtime", ["debugger"]), ("serde", ["derive"]), ("serde_json", []))
    ]


class FeatureTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.addCleanup(self.directory.cleanup)
        self.root = Path(self.directory.name)
        self.output = self.root / "architecture-features"
        self.output.mkdir()

    def test_jit_only_runs_both_policies_in_the_same_source_free_consumer(self):
        (self.root / "Cargo.lock").write_text("version = 3\npackage = []\n")
        artifact = self.root / "jit_scalar.kbc"
        graph = "\n".join(f"{name} v0.0.0" for name in (
            "kagari-feature-consumer", "kagari", "kagari-base", "kagari-bytecode",
            "kagari-runtime", "kagari-core-image", "kagari-exec", "kagari-codegen",
            "kagari-codegen-cranelift", "cranelift-jit",
        ))
        with patch.object(check_features, "ROOT", self.root), \
                patch.object(check_features, "OUTPUT", self.output), \
                patch.object(check_features, "emit_fixture", return_value=artifact) as emit, \
                patch.object(check_features, "check_web_cancellation_boundaries") as web, \
                patch.object(check_features.subprocess, "check_output", return_value=graph) as tree, \
                patch.object(check_features.subprocess, "run") as cargo, \
                patch.dict(check_features.os.environ, {"KAGARI_EXPECT_EXECUTION_CANCELLATION": "inherited"}):
            check_features.run("jit")

        output = self.output / "jit"
        manifest_path = output / "Cargo.toml"
        manifest = tomllib.loads(manifest_path.read_text())
        self.assertEqual(manifest["features"], {
            "default": [], "jit": ["kagari/jit", "kagari/jit-entry-counts"],
            "cancellation": ["kagari/cancellation"],
        })
        self.assertEqual(set(manifest["dependencies"]), {
            "kagari", "kagari-base", "kagari-bytecode", "kagari-exec",
        })
        self.assertFalse(manifest["dependencies"]["kagari"]["default-features"])
        self.assertEqual(manifest["test"], [{
            "name": "jit_artifact",
            "path": str(self.root / "crates/kagari/tests/artifact_features/jit.rs"),
        }])
        emit.assert_called_once_with(
            self.root / "crates/kagari/tests/fixtures/embedding/jit/scalar-before.kgr",
            "jit_scalar.kbc", provider_flag="--core-release")
        web.assert_called_once_with(output)
        self.assertEqual(tree.call_count, 2)
        self.assertEqual(cargo.call_count, 2)
        for index, (features, expected) in enumerate((("jit", "false"), ("jit,cancellation", "true"))):
            with self.subTest(features=features):
                args = ["--manifest-path", str(manifest_path), "--no-default-features", "--features", features]
                self.assertEqual(tree.call_args_list[index].args[0], [
                    "cargo", "tree", "--offline", *args, "--edges", "normal,build", "--prefix", "none",
                ])
                call = cargo.call_args_list[index]
                self.assertEqual(call.args[0], [
                    "cargo", "test", "--locked", "--offline", *args,
                    "--target-dir", str(self.root / "target"), "--test", "jit_artifact",
                ])
                self.assertEqual(call.kwargs["env"]["KAGARI_EXPECT_EXECUTION_CANCELLATION"], expected)
                self.assertEqual(call.kwargs["env"]["KAGARI_JIT_ARTIFACT"], str(artifact))
                label = features.replace(",", "-")
                self.assertEqual((output / f"{label}-graph.log").read_text(), graph)
                self.assertEqual(Path(call.kwargs["stdout"].name), output / f"{label}-tests.log")
                self.assertTrue(call.kwargs["check"])
        self.assertIsNot(cargo.call_args_list[0].kwargs["env"], cargo.call_args_list[1].kwargs["env"])

    def test_dap_checks_all_targets_features_and_dependency_kinds(self):
        workspace = {"kagari-dap": {"dependencies": dap_dependencies()}}
        with patch.object(check_features.subprocess, "check_output", return_value=DAP_GRAPH) as tree:
            check_features.check_dap_boundary(self.output, workspace)
        self.assertEqual(tree.call_args.args[0], [
            "cargo", "tree", "--locked", "--offline", "-p", "kagari-dap", "--all-features",
            "--target", "all", "--edges", "normal,build,dev,features", "--prefix", "none", "--format", "{p}|{f}",
        ])

    def test_dap_rejects_extra_missing_or_conditional_dependencies_before_resolution(self):
        deps = dap_dependencies()
        cases = [deps[:-1], deps + [deps[0]], deps + [{"name": "other", "kind": "dev"}],
                 deps + [{"name": "other", "kind": "build"}]]
        for change in ({"features": []}, {"features": ["debugger", "cancellation"]},
                       {"kind": "dev"}, {"kind": "build"}, {"optional": True}, {"target": "cfg(unix)"}):
            cases.append([deps[0] | change, *deps[1:]])
        with patch.object(check_features.subprocess, "check_output") as tree:
            for dependencies in cases:
                with self.subTest(deps=dependencies), self.assertRaisesRegex(AssertionError, "kagari-dap"):
                    check_features.check_dap_boundary(self.output, {"kagari-dap": {"dependencies": dependencies}})
            tree.assert_not_called()

    def test_dap_rejects_transitive_leaks_and_feature_labels_without_activation(self):
        workspace = {"kagari-dap": {"dependencies": dap_dependencies()}}
        for package in ("kagari", "kagari-cli", "kagari-compiler", "kagari-stdlib", "debugger"):
            graph = (DAP_GRAPH.replace("default,debugger", "default") if package == "debugger"
                     else DAP_GRAPH + f"{package} v0.0.0|default\n")
            with self.subTest(package=package), \
                    patch.object(check_features.subprocess, "check_output", return_value=graph), \
                    self.assertRaisesRegex(AssertionError, package):
                check_features.check_dap_boundary(self.output, workspace)

    def test_minimal_sdk_rejects_dap_and_transitive_opt_ins(self):
        graph = """kagari v0.0.0|
kagari-runtime v0.0.0|default
kagari-exec v0.0.0|default
kagari-bytecode v0.0.0|
kagari-core-image v0.0.0|
kagari-image-data v0.0.0|
"""
        for dep, feature in (("kagari-dap", ""), ("kagari-runtime", "debugger"), ("kagari-exec", "cancellation")):
            with self.subTest(dep=dep), patch.object(check_features.subprocess, "check_output",
                    return_value=graph + f"{dep} v0.0.0|{feature} (*)\n") as tree, \
                    self.assertRaisesRegex(AssertionError, f"sdk-interpreted.*{dep}.*{feature}"):
                check_features.check_sdk_execution_boundaries(self.output, set(), set())
            self.assertIn("--no-default-features", tree.call_args.args[0])
            self.assertNotIn("--features", tree.call_args.args[0])

    def test_default_cli_excludes_dap_debugger_and_cancellation_not_std_debug(self):
        graph = """kagari-cli v0.0.0|default,jit
kagari v0.0.0|source,std-debug,stdlib
kagari-stdlib v0.0.0|debug
kagari-runtime v0.0.0|default
"""
        check_features.check_debugger_isolation("cli-default", {"kagari-runtime": set(), "kagari-stdlib": {"debug"}})
        for dep, feature in (("kagari-dap", ""), ("kagari-runtime", "debugger"), ("kagari", "cancellation")):
            with self.subTest(dep=dep), patch.object(check_features.subprocess, "check_output",
                    return_value=graph + f"{dep} v0.0.0|{feature}\n") as tree, \
                    self.assertRaisesRegex(AssertionError, f"cli-default.*{dep}.*{feature}"):
                check_features.check_debugger_consumers(self.output, "x86_64-unknown-linux-gnu", set())
            command = tree.call_args.args[0]
            self.assertIn("kagari-cli", command)
            self.assertFalse({"--features", "--all-features", "--no-default-features"} & set(command))

    def test_debugger_consumers_resolve_native_and_wasm_separately(self):
        host = "x86_64-unknown-linux-gnu"
        wasm = "wasm32-unknown-unknown"
        sdk = "kagari v0.0.0|default,source,native\nkagari-runtime v0.0.0|default\nkagari-compiler v0.0.0|source\n"
        cli = "kagari-cli v0.0.0|default,jit\n" + sdk
        debugger = "kagari v0.0.0|debugger\nkagari-runtime v0.0.0|default,debugger (*)\n"
        server = debugger.replace("|debugger", "|debugger,debug-server")
        cli_server = "kagari-cli v0.0.0|default,jit,debug-server\n" + server + "kagari-compiler v0.0.0|source\n"
        dap = "kagari-dap v0.0.0|\n"
        cases = [
            ("kagari-cli", (), "all", cli),
            ("kagari", (), "all", sdk),
            (None, (), "all", cli),
            ("kagari", ("--no-default-features", "--features", "debugger"), host, debugger),
            ("kagari", ("--no-default-features", "--features", "debug-server"), host, server + dap),
            ("kagari-cli", ("--features", "debug-server"), host, cli_server + dap),
            ("kagari", ("--no-default-features", "--features", "debugger"), wasm, debugger),
            ("kagari", ("--no-default-features", "--features", "debug-server"), wasm, server),
            ("kagari-cli", ("--features", "debug-server"), wasm, cli_server),
        ]
        with patch.object(check_features.subprocess, "check_output", side_effect=[case[3] for case in cases]) as tree:
            check_features.check_debugger_consumers(self.output, host, {"kagari-compiler"})
        self.assertEqual(tree.call_count, len(cases))
        for call, (package, flags, target, _) in zip(tree.call_args_list, cases):
            selection = ["-p", package] if package else []
            self.assertEqual(call.args[0], [
                "cargo", "tree", "--locked", "--offline", *selection, *flags, "--target", target,
                "--edges", "normal,build,features", "--prefix", "none", "--format", "{p}|{f}",
            ])

    def test_debugger_consumers_reject_missing_forwarding_and_leaks(self):
        sdk = {"kagari": set(), "kagari-runtime": {"default"}}
        debugger = {"kagari": {"debugger"}, "kagari-runtime": {"debugger"}}
        server = debugger | {"kagari": {"debugger", "debug-server"}}
        cli = server | {"kagari-cli": {"debug-server"}}
        missing_server = cli | {"kagari": {"debugger"}}
        workspace = sdk | {"kagari-cli": {"default", "jit"}}
        dap = {"kagari-dap": set()}
        cases = (
            ("workspace-default", workspace | dap, "unexpected kagari-dap"),
            ("workspace-default", workspace | {"kagari-runtime": {"debugger"}}, "kagari-runtime debugger unexpectedly"),
            ("sdk-default", sdk | dap, "unexpected kagari-dap"),
            ("sdk-default", sdk | {"kagari": {"debug-server"}}, "debug-server unexpectedly"),
            ("sdk-default", sdk | {"kagari-exec": {"cancellation"}}, "cancellation unexpectedly"),
            ("kagari-debugger-native", debugger | dap, "unexpected kagari-dap"),
            ("kagari-debugger-wasm", debugger | {"kagari-runtime": set()}, "missing features.*debugger"),
            ("kagari-debugger-native", debugger | {"kagari-compiler": set()}, "forbidden.*kagari-compiler"),
            ("kagari-debug-server-native", server, "missing kagari-dap"),
            ("kagari-debug-server-native", server | dap | {"kagari-stdlib": set()}, "forbidden.*kagari-stdlib"),
            ("kagari-debug-server-wasm", server | dap, "unexpected kagari-dap"),
            ("kagari-debug-server-wasm", server | {"kagari": {"debug-server"}}, "missing features.*debugger"),
            ("kagari-cli-debug-server-native", missing_server | dap, "kagari missing features.*debug-server"),
            ("kagari-cli-debug-server-wasm", missing_server, "kagari missing features.*debug-server"),
            ("kagari-cli-debug-server-native", cli, "missing kagari-dap"),
            ("kagari-cli-debug-server-native", cli | dap | {"kagari-cli": {"jit"}}, "missing features.*debug-server"),
            ("kagari-cli-debug-server-wasm", cli | {"kagari-runtime": set()}, "missing features.*debugger"),
            ("kagari-cli-debug-server-native", cli | dap | {"kagari-runtime": {"debugger", "cancellation"}},
             "cancellation unexpectedly"),
            ("kagari-cli-debug-server-wasm", cli | dap, "unexpected kagari-dap"),
        )
        for label, broken, message in cases:
            def graph(output, name, package, features, *, target="all"):
                if name == label:
                    return broken
                if name == "workspace-default":
                    return workspace
                if not features:
                    return sdk
                if features[-1] == "debugger":
                    return debugger
                result = cli if package == "kagari-cli" else server
                return result | dap if target == "x86_64-unknown-linux-gnu" else result

            with self.subTest(label=label, message=message), \
                    patch.object(check_features, "read_feature_graph", side_effect=graph), \
                    self.assertRaisesRegex(AssertionError, message):
                check_features.check_debugger_consumers(self.output, "x86_64-unknown-linux-gnu", {"kagari-compiler"})

    def test_runtime_all_features_rejects_dap(self):
        with patch.object(check_features, "read_workspace_graph", side_effect=[set(), set(), {"kagari-dap"}]) as read, \
                self.assertRaisesRegex(RuntimeError, "runtime.*kagari-dap"):
            check_features.check_executable_boundaries(self.output)
        self.assertEqual(read.call_args.args[2], "kagari-runtime")
        self.assertEqual(read.call_args.kwargs["features"], ("--all-features",))
        self.assertTrue(read.call_args.kwargs["all_targets"])

    def test_web_graphs_select_only_production_wasm_features(self):
        with patch.object(check_features.subprocess, "check_output", side_effect=[
            WEB_SOURCE_GRAPH,
            WEB_ARTIFACT_GRAPH,
            WEB_SOURCE_CANCEL_GRAPH,
            WEB_ARTIFACT_CANCEL_GRAPH,
            WEB_SOURCE_GRAPH,
        ]) as tree:
            check_features.check_web_cancellation_boundaries(self.output)

        self.assertEqual(tree.call_count, 5)
        for index, (label, features, graph) in enumerate((
            ("source", ["--features", "source"], WEB_SOURCE_GRAPH),
            ("artifact-only", [], WEB_ARTIFACT_GRAPH),
            ("source-cancellation", ["--features", "source,cancellation"], WEB_SOURCE_CANCEL_GRAPH),
            ("artifact-only-cancellation", ["--features", "cancellation"], WEB_ARTIFACT_CANCEL_GRAPH),
            ("default", [], WEB_SOURCE_GRAPH),
        )):
            with self.subTest(label=label):
                call = tree.call_args_list[index]
                self.assertEqual(call.args[0], [
                    "cargo", "tree", "--locked", "--offline", "-p", "kagari-web",
                    *([] if label == "default" else ["--no-default-features"]), *features,
                    "--target", "wasm32-unknown-unknown",
                    "--edges", "normal,build,features", "--prefix", "none", "--format", "{p}|{f}",
                ])
                self.assertEqual(call.kwargs["timeout"], 120)
                self.assertEqual((self.output / f"web-{label}-cancellation-graph.log").read_text(), graph)

    def test_web_rejects_unexpected_or_missing_cancellation_and_artifact_frontend_leaks(self):
        # Feature-edge labels alone must not stand in for the resolved package mode.
        cases = (
            ([WEB_SOURCE_GRAPH + "kagari-dap v0.0.0|\n"], "unexpected kagari-dap"),
            ([WEB_SOURCE_GRAPH + "kagari v0.0.0|debug-server\n"], "debug-server unexpectedly enabled"),
            ([WEB_SOURCE_GRAPH, WEB_ARTIFACT_GRAPH + "kagari-runtime v0.0.0|debugger (*)\n"],
             "kagari-runtime.*debugger unexpectedly enabled"),
            ([WEB_SOURCE_GRAPH, WEB_ARTIFACT_GRAPH, WEB_SOURCE_CANCEL_GRAPH + "kagari v0.0.0|debugger\n"],
             "debugger unexpectedly enabled"),
            ([WEB_SOURCE_GRAPH, WEB_ARTIFACT_GRAPH, WEB_SOURCE_CANCEL_GRAPH, WEB_ARTIFACT_CANCEL_GRAPH,
              WEB_SOURCE_GRAPH + "kagari-web v0.0.0|cancellation\n"], "kagari-web.*cancellation unexpectedly enabled"),
            ([WEB_SOURCE_GRAPH.replace("kagari-exec v0.0.0|", "")], "kagari-exec.*missing package"),
            ([WEB_SOURCE_GRAPH, WEB_ARTIFACT_GRAPH.replace("kagari-stdlib v0.0.0|", "")],
             "kagari-stdlib.*missing package"),
            ([WEB_SOURCE_GRAPH, WEB_ARTIFACT_GRAPH,
              WEB_SOURCE_CANCEL_GRAPH.replace("|cancellation,source,stdlib", "|source,stdlib")],
             "kagari.*cancellation disabled"),
            ([WEB_SOURCE_GRAPH, WEB_ARTIFACT_GRAPH,
              WEB_SOURCE_CANCEL_GRAPH.replace("kagari-stdlib v0.0.0|cancellation", "kagari-stdlib v0.0.0|")],
             "kagari-stdlib.*cancellation disabled"),
            ([WEB_SOURCE_GRAPH, WEB_ARTIFACT_CANCEL_GRAPH], "kagari-runtime.*cancellation unexpectedly enabled"),
            ([WEB_SOURCE_GRAPH, WEB_ARTIFACT_GRAPH + "kagari-source v0.0.0|\n"], "frontend dependencies"),
            ([
                WEB_SOURCE_GRAPH,
                WEB_ARTIFACT_GRAPH,
                WEB_SOURCE_CANCEL_GRAPH,
                WEB_ARTIFACT_CANCEL_GRAPH.replace("kagari-runtime v0.0.0|cancellation", "kagari-runtime v0.0.0|"),
            ], "kagari-runtime.*cancellation disabled"),
            ([
                WEB_SOURCE_GRAPH,
                WEB_ARTIFACT_GRAPH,
                WEB_SOURCE_CANCEL_GRAPH,
                WEB_ARTIFACT_CANCEL_GRAPH.replace("kagari-exec v0.0.0|cancellation", "kagari-exec v0.0.0|"),
            ], "kagari-exec.*cancellation disabled"),
        )
        for graphs, message in cases:
            with self.subTest(message=message), \
                    patch.object(check_features.subprocess, "check_output", side_effect=graphs), \
                    self.assertRaisesRegex(AssertionError, message):
                check_features.check_web_cancellation_boundaries(self.output)

    def test_cli_defaults_to_boundaries_and_requires_full_matrix_flag(self):
        parser = check_features.build_parser()
        self.assertEqual(parser.parse_args([]).mode, "boundaries")
        self.assertEqual(parser.parse_args(["--boundaries-only"]).mode, "boundaries")
        self.assertEqual(parser.parse_args(["--full-matrix"]).mode, "matrix")
        self.assertEqual(parser.parse_args(["-j", "4"]).jobs, 4)

    def test_run_parallel_preserves_order_and_propagates_errors(self):
        self.assertEqual(
            check_features.run_parallel([lambda i=i: i * 2 for i in range(6)], jobs=3),
            [0, 2, 4, 6, 8, 10],
        )

        def fail():
            raise AssertionError("boom")

        with self.assertRaisesRegex(AssertionError, "boom"):
            check_features.run_parallel([lambda: 1, fail, lambda: 3], jobs=3)
