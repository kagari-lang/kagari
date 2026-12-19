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
        registry = {"app": "i32", "formatter": "format", "unit": "grammar", "bytes": "lines"}
        output = """KAGARI-COVERED i32 app
KAGARI-ROUTE vm app
KAGARI-ROUTE native app
KAGARI-COVERED format formatter
KAGARI-ROUTE vm formatter
KAGARI-ROUTE interpreted formatter
KAGARI-COVERED grammar unit
KAGARI-COVERED lines bytes
KAGARI-ROUTE vm bytes#lf
KAGARI-ROUTE native bytes#lf
KAGARI-ROUTE vm bytes#crlf
KAGARI-ROUTE native bytes#crlf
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
        ):
            with self.subTest(invalid=invalid), self.assertRaises(SystemExit):
                verify(registry, invalid)
