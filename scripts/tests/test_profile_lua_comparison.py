"""Guard physical range and inline attribution in the Windows RIP sampler."""
import json
from pathlib import Path
import platform
import sys
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

WINDOWS_X64 = (sys.platform == "win32" and sys.maxsize > 2**32
               and platform.machine().lower() in {"amd64", "x86_64"})
if WINDOWS_X64:
    import profile_lua_comparison as sampler


@unittest.skipUnless(WINDOWS_X64, "Requires x64 Windows DbgHelp")
class WindowsProfileTests(unittest.TestCase):
    def test_nearest_public_symbol_is_not_a_source_or_inline_witness(self):
        with (patch.object(sampler, "D") as dbg,
              patch.object(sampler, "lookup_symbol", return_value=("previous", 0x1100, 0, 0x108))):
            dbg.SymGetModuleBase64.return_value = 0x1000
            dbg.SymFunctionTableAccess64.return_value.contents = sampler.RuntimeFunction(0x200, 0x250, 0)
            row = sampler.symbol(None, 0x1208)
            self.assertEqual(row["candidate_symbol"], "previous")
            self.assertEqual(row["symbol"], "unresolved")
            self.assertIsNone(row["source"])
            dbg.SymAddrIncludeInlineTrace.assert_not_called()
            dbg.SymGetLineFromAddrW64.assert_not_called()

    def test_rebased_inlines_require_a_matching_outer_frame_and_count_once(self):
        outer = {"symbol": "drive", "module_base": "0x1000", "range_verified": True,
                 "source": {"file": "dispatch.rs", "line": 10}, "inline_frames": []}
        rows = [dict(outer, pc="0x1208", count=7), dict(outer, pc="0x1210", count=3),
                dict(outer, pc="0x2208", module_base="0x2000", count=2),
                dict(outer, pc="0x1300", symbol="unresolved", range_verified=False, source=None, count=1)]
        leaf = {"FunctionName": "rem", "FileName": "numeric.rs", "Line": 42}
        caller = {"FunctionName": "helper", "FileName": "other.rs", "Line": 12}
        physical = {"FunctionName": "drive", "FileName": "dispatch.rs", "Line": 10}
        with patch.object(sampler.subprocess, "run") as run:
            run.return_value.stdout = "\n".join([
                json.dumps({"Address": "0x210", "Symbol": [leaf, caller]}),
                json.dumps({"Address": "0x208", "Symbol": [leaf, caller, physical]}),
            ])
            self.assertEqual(sampler.complete_inlines("benchmark.exe", 0x1000, rows, "llvm-symbolizer"), 7)
            self.assertEqual(run.call_args.kwargs["input"], "0x208\n0x210\n")
        self.assertEqual([f["symbol"] for f in rows[0]["inline_frames"]], ["rem", "helper"])
        report = sampler.hotspots(rows)
        self.assertEqual(report["symbols"], [("drive", 12), ("unresolved", 1)])
        self.assertEqual(report["source_lines"], [{"file": "dispatch.rs", "line": 10, "count": 12}])
        self.assertEqual(report["missing_source_fraction"], 1 / 13)
        self.assertEqual(report["inline_leaves"], [
            {"symbol": "rem", "file": "numeric.rs", "line": 42, "count": 7},
        ])
