"""Storage worker protocol and serial pairing, without building Rust examples."""
from contextlib import redirect_stderr, redirect_stdout
import csv
import io
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))

import storage_pair as pair


KEY = ("vm", "vec3", "1025")
BATCH = "batch,false,vm,vec3,1025,64,640,\n"


class StoragePair(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.csv = self.root / "worker.csv"
        self.out = self.root / "run"

    def parse(self, text, keys=None):
        self.csv.write_text(text, encoding="utf-8")
        return pair.batch_medians(self.csv, "off", keys or {KEY}, {})

    def test_populations_and_non_batch_output(self):
        self.assertEqual({name: len(keys) for name, keys in pair.WORKLOADS.items()}, {
            "storage_baseline": 60, "collection_start": 76, "hash_layout": 26, "vec_sort": 90,
            "vec_compaction": 14, "tree_fanout": 12, "product_access": 30, "domain_values": 10,
            "sequence_reserve": 4})
        self.assertEqual(len(pair.SPATIAL), 30)
        other = ("kind,cancellation,input,route,width,operation,n,interpreted,jit\n"
                 "entries,false,source,vm,2,read,0,1,0\nentries,false,stripped,jit,2,read,1000,0,1\n"
                 "export_ns,1,2\nload_ns,true,3\nwork,other\nquota,false,vm,1,2,3\ntime,false,vm,insert,1024,7\n\n")
        for suite, key in [("product_access", "stripped,general,17,write,1000"),
                           ("tree_fanout", "vm,insert,1024"), ("vec_sort", "jit,sort_by,16,reverse")]:
            with self.subTest(suite=suite):
                parts = tuple(key.split(","))
                self.assertIn(parts, pair.WORKLOADS[suite])
                data = "".join(f"batch,false,{key},32,{wall},0\n" for wall in range(11, 0, -1))
                self.assertEqual(self.parse(other + data, {parts}), {parts: 6})
        self.assertEqual(self.parse(BATCH * 11), {KEY: 640})

    def test_missing_extra_inconsistent_and_malformed_batches(self):
        for text in ["", BATCH * 10, BATCH * 12, BATCH * 22, BATCH * 10 + BATCH.replace(",64,", ",32,"),
                     BATCH.replace("false", "true") * 11, BATCH.replace("vec3", "") * 11,
                     BATCH.replace("vec3", "vec4") * 11, "batch\n", BATCH * 11 + 'batch,"broken\n']:
            with self.subTest(text=text[-60:]), self.assertRaises((ValueError, csv.Error)):
                self.parse(text)
        for suffix in ["64,640", "64,640,,", "64,640,-1", "64,640,1.2", "64,,0", "0,640,", "64,0,",
                       "64,1_0,", "64,+1,", " 64,640,", "64,NaN,", "64,640, "]:
            with self.subTest(suffix=suffix), self.assertRaises(ValueError):
                self.parse(f"batch,false,vm,vec3,1025,{suffix}\n" * 11)
        with self.assertRaisesRegex(ValueError, "expected 11"):
            self.parse(BATCH * 11, {KEY, ("jit", "vec3", "1025")})

    def test_matching_rounds_and_batch_sizes(self):
        self.csv.write_text(BATCH * 11)
        records = [(i, "off", arm, self.csv) for i in range(1, 8) for arm in "AB"]
        for bad in [records[:-1], records[:-1] + records[:1], records + [(8, "off", "A", self.csv)]]:
            with self.assertRaisesRegex(ValueError, "process"):
                pair.paired_rows(bad, ["off"], {KEY})
        changed = self.root / "changed.csv"
        changed.write_text(BATCH.replace(",64,", ",63,") * 11)
        with self.assertRaisesRegex(ValueError, "inconsistent"):
            pair.paired_rows(records[:-1] + [(7, "off", "B", changed)], ["off"], {KEY})
        changed.write_text(changed.read_text().replace("false", "true"))
        with self.assertRaisesRegex(ValueError, "inconsistent"):
            pair.paired_rows(records + [(1, "on", "A", changed)], ["off", "on"], {KEY})

    def test_sequence_reserve_order_matches_within_each_pair(self):
        keys = pair.WORKLOADS["sequence_reserve"]
        blocks = [f"batch,false,{backend},copied,{size},8,640,\n" * 11
                  for backend in ("vm", "jit") for size in (1024, 4096)]
        reverse = self.root / "reverse.csv"
        self.csv.write_text("".join(blocks))
        reverse.write_text("".join(reversed(blocks)))
        records = [(i, "off", arm, reverse if i in (3, 4, 7) else self.csv)
                   for i in range(1, 8) for arm in ("AB" if i % 2 else "BA")]
        self.assertEqual(len(pair.paired_rows(records, ["off"], keys)), 4)
        for number in (3, 4):
            changed = [(i, p, arm, self.csv if i == number and arm == "A" else path)
                       for i, p, arm, path in records]
            with self.subTest(number=number), self.assertRaisesRegex(ValueError, f"workload order.*round {number}"):
                pair.paired_rows(changed, ["off"], keys)

    def test_serial_order_and_flags(self):
        workers = {p: {arm: p + arm for arm in "AB"} for p in ("off", "on")}
        plan = list(pair.schedule(workers, False))
        odd = ["offA", "offB", "onA", "onB"]
        self.assertEqual([cmd[0] for _, _, _, cmd in plan], (odd + odd[::-1]) * 3 + odd)
        self.assertEqual([i for i, _, _, cmd in plan if cmd[1:] == ["--reverse"]], [3] * 4 + [4] * 4 + [7] * 4)
        for i, _, _, cmd in pair.schedule(workers, True):
            self.assertEqual(cmd[1:], ["--spatial", "--reverse"] if i in (3, 4, 7) else ["--spatial"])

    def test_paired_gate_and_raw_evidence(self):
        for name in ("a", "b", "on"):
            (self.root / name).write_bytes(name.encode())
        a, b, on = (str(self.root / name) for name in ("a", "b", "on"))
        for control in (False, True):
            out = self.root / ("bb" if control else "ab")
            args = ["domain_values", "--out", str(out)]
            args += ["--bb", "--off", b, "--on", on] if control else ["--off", a, b]
            commands = []

            def worker(command, *, stdout, stderr, check):
                self.assertTrue(check)
                commands.append(command)
                number, policy, arm = Path(stdout.name).stem.split("-")
                expected = on if policy == "on" else b if control or arm == "B" else a
                self.assertEqual(command, [expected, "--reverse"] if int(number) in (3, 4, 7) else [expected])
                # Marginal medians give 190/1000; the median of the pairs is 1.05 or 1.06.
                x = [100, 100, 100, 1000, 1000, 1000, 1000][int(number) - 1]
                flag = "true" if policy == "on" else "false"
                stdout.write(b"setup,untimed\r\n")
                for backend in ("vm", "jit"):
                    for case in ("vec3", "vec4", "quat", "mat3", "mat4"):
                        percent = 106 if (policy, backend, case) == ("on", "jit", "quat") else 105
                        y = x * percent // 100 if int(number) <= 4 else 190
                        wall = x if arm == "A" else y
                        stdout.write(f"batch,{flag},{backend},{case},1025,64,{wall},\r\n".encode() * 11)
                stderr.write(b"diagnostic\n")

            with patch.object(pair, "machine", return_value={}), patch.object(pair.subprocess, "run", worker), \
                    redirect_stdout(io.StringIO()):
                self.assertEqual(pair.run(args), int(control))
                with self.assertRaises(FileExistsError):
                    pair.run(args)
            meta = json.loads((out / "metadata.json").read_text())
            processes = 28 if control else 14
            self.assertEqual(len(commands), processes)
            self.assertEqual([slot[3] for slot in meta["plan"]], commands)
            self.assertEqual(meta["comparison"], "B/B" if control else "A/B")
            self.assertEqual(set(meta["sha256"]), {b, on} if control else {a, b})
            self.assertEqual(len(list(out.glob("*.stderr"))), processes)
            self.assertEqual(sum(p.read_bytes().startswith(b"setup,untimed\r\n") for p in out.glob("*.csv")), processes)
            with (out / "summary.csv").open(newline="") as stream:
                rows = list(csv.DictReader(stream))
            self.assertEqual(len(rows), 20 if control else 10)
            failed = [(r["cancellation"], r["key"], r["ratio"]) for r in rows if r["passed"] != "True"]
            self.assertEqual(failed, [("on", "jit/quat/1025", "1.06")] if control else [])
            self.assertEqual({r["ratio"] for r in rows if r["passed"] == "True"}, {"1.05"})

    def test_invalid_cli_and_failed_process(self):
        exe = str(self.csv)
        self.csv.touch()
        args = ["tree_fanout", "--out", str(self.out)]
        for flags in [[], ["--off", exe], ["--bb", "--on", exe, exe], ["--bb", "--off", exe, "--off", exe],
                      ["--spatial", "--bb", "--on", exe]]:
            with redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
                pair.run(args + flags)
        with patch.object(pair, "machine", return_value={}), redirect_stdout(io.StringIO()), \
                patch.object(pair.subprocess, "run", side_effect=subprocess.CalledProcessError(3, exe)), \
                self.assertRaises(subprocess.CalledProcessError):
            pair.run(args + ["--bb", "--off", exe])
        self.assertTrue((self.out / "1-off-A.csv").exists())
        self.assertFalse((self.out / "summary.csv").exists())


if __name__ == "__main__":
    unittest.main()
