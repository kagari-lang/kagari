"""Keep the isolated JIT policies and Web cancellation graph checks fail-closed."""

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

    def test_web_graphs_select_only_production_wasm_features(self):
        with patch.object(check_features.subprocess, "check_output", side_effect=[
            WEB_SOURCE_GRAPH,
            WEB_ARTIFACT_GRAPH,
            WEB_SOURCE_CANCEL_GRAPH,
            WEB_ARTIFACT_CANCEL_GRAPH,
        ]) as tree:
            check_features.check_web_cancellation_boundaries(self.output)

        self.assertEqual(tree.call_count, 4)
        for index, (label, features, graph) in enumerate((
            ("source", ["--features", "source"], WEB_SOURCE_GRAPH),
            ("artifact-only", [], WEB_ARTIFACT_GRAPH),
            ("source-cancellation", ["--features", "source,cancellation"], WEB_SOURCE_CANCEL_GRAPH),
            ("artifact-only-cancellation", ["--features", "cancellation"], WEB_ARTIFACT_CANCEL_GRAPH),
        )):
            with self.subTest(label=label):
                call = tree.call_args_list[index]
                self.assertEqual(call.args[0], [
                    "cargo", "tree", "--locked", "--offline", "-p", "kagari-web",
                    "--no-default-features", *features, "--target", "wasm32-unknown-unknown",
                    "--edges", "normal,build,features", "--prefix", "none", "--format", "{p}|{f}",
                ])
                self.assertEqual(call.kwargs["timeout"], 120)
                self.assertEqual((self.output / f"web-{label}-cancellation-graph.log").read_text(), graph)

    def test_web_rejects_unexpected_or_missing_cancellation_and_artifact_frontend_leaks(self):
        # Feature-edge labels alone must not stand in for the resolved package mode.
        cases = (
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
