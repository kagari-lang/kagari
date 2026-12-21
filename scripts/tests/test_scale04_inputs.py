"""Compare generated layouts, closure coverage and independent edit inputs."""

import json
from pathlib import Path
import re
import sys
from tempfile import TemporaryDirectory
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from scale04_inputs import apply_edit, generate


class MixedInputs(unittest.TestCase):
    def setUp(self):
        self.temp = TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.base = Path(self.temp.name)

    def test_partition_preserves_every_business_body_and_broad_call(self):
        single, split = self.base / "single", self.base / "split"
        reference = generate(single, 5000, "single")
        result = generate(split, 5000, "split")
        self.assertEqual(result["business_lines"], reference["business_lines"])
        self.assertEqual(result["packages"], {
            "rules": [], "combat": ["rules"], "inventory": ["rules"],
            "game": ["combat", "inventory"], "viewer": ["combat", "inventory"],
        })
        leaves = list((single / "game/src/l2").glob("g*/m*.kgr"))
        self.assertEqual(len(leaves), sum(reference["archetypes"].values()))
        for path in leaves:
            rel = path.relative_to(single / "game")
            [copy] = split.glob(f"*/{rel.as_posix()}")
            self.assertEqual(copy.read_bytes().replace(b"use rules::", b"use crate::"), path.read_bytes())
        calls = [name for p in split.glob("*/src/trace.kgr")
                 for name in re.findall(r"::(m\d+)::eval\(", p.read_text())]
        self.assertCountEqual(calls, [path.stem for path in leaves])
        with self.assertRaises(FileExistsError):
            generate(split, 5000, "pairs")

    def test_ordered_sdk_patches_are_not_isolated_cli_patches(self):
        case = self.base / "case"
        generate(case, 5000, "single")
        sdk = json.loads((case / "game/reload_patches.json").read_bytes())["patches"]
        target = case / "game" / sdk[-1]["file"]
        original = target.read_text()
        self.assertIn("added_helper", sdk[-1]["content"])
        self.assertIn(sdk[2]["content"], sdk[-2]["content"])
        apply_edit(case, "invalid_rollback")
        self.assertEqual(target.read_text(), original.replace("leaf_salt() -> i64", "leaf_salt() -> bool"))
        with self.assertRaises(ValueError):
            apply_edit(case, "invalid_rollback")

    def test_downstream_and_supplier_changes_have_different_frontiers(self):
        case = self.base / "pairs"
        generate(case, 5000, "pairs")
        self.assertEqual(apply_edit(case, "specialization"), ["viewer/src/lib.kgr"])
        self.assertEqual(apply_edit(case, "signature"), [
            "combat/src/trace.kgr", "inventory/src/trace.kgr", "rules/src/probe.kgr",
        ])
