"""Negative controls for successful-test and native route evidence."""

from contextlib import redirect_stdout
import io
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from check_language_coverage import verify


class EvidenceTests(unittest.TestCase):
    def test_receipts_are_exact_and_scoped_to_the_registered_contract(self):
        registry = {"app": "i32", "formatter": "i32", "unit": "grammar", "bytes": "lines", "angles": "math"}
        output = """KAGARI-COVERED i32 app
KAGARI-ROUTE vm app
KAGARI-ROUTE native app
KAGARI-COVERED i32 formatter
KAGARI-ROUTE vm formatter
KAGARI-ROUTE native formatter
KAGARI-COVERED grammar unit
KAGARI-COVERED lines bytes
KAGARI-ROUTE vm bytes#lf
KAGARI-ROUTE native bytes#lf
KAGARI-ROUTE vm bytes#crlf
KAGARI-ROUTE native bytes#crlf
KAGARI-COVERED math angles
KAGARI-ROUTE vm angles
KAGARI-ROUTE native angles
"""
        with redirect_stdout(io.StringIO()):
            verify(registry, output)
        for invalid in (
            output.replace("KAGARI-COVERED grammar unit", ""),
            output + "KAGARI-COVERED grammar unit",
            output.replace("grammar unit", "bool unit"),
            output.replace("KAGARI-ROUTE native app", ""),
            output.replace("native app", "interpreted app"),
            output + "KAGARI-ROUTE vm app",
            output.replace("native app", "native formatter"),
            output.replace("#crlf", "#lf"),
            output.replace("KAGARI-ROUTE native angles", ""),
            output + "KAGARI-ROUTE vm angles",
        ):
            with self.subTest(invalid=invalid), self.assertRaises(SystemExit):
                verify(registry, invalid)
