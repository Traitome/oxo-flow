#!/usr/bin/env python3
"""Unit tests for the `json_fields` claims source (epic #1445 L2b-1).

The claims gate must DERIVE its values from committed evidence, never carry
a hand-copied number. These tests mutate a temporary evidence JSON and show
that the rendered doc string changes with it, plus the fail-closed paths for
a missing key, duplicate name, and unknown format.
"""

import importlib.util
import json
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
SCRIPT = REPO / "scripts" / "check-doc-claims.py"

_spec = importlib.util.spec_from_file_location("check_doc_claims", SCRIPT)
claims = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(claims)


def write_evidence(root, payload):
    path = Path(root) / "evidence.json"
    path.write_text(json.dumps(payload), encoding="utf-8")
    return str(path)


class FormattingTest(unittest.TestCase):
    def test_percentage_formats_are_derived(self):
        self.assertEqual(
            claims.format_json_value(0.043471152166148386, "percent4", "x", "k"),
            "4.3471%",
        )
        self.assertEqual(
            claims.format_json_value(0.043471152166148386, "percent2", "x", "k"),
            "4.35%",
        )
        self.assertEqual(
            claims.format_json_value(0.8575264022774753, "fixed6", "x", "k"),
            "0.857526",
        )

    def test_scientific_formats_are_derived(self):
        self.assertEqual(
            claims.format_json_value(1.6044054973463062e-11, "e4", "x", "k"),
            "1.6044e-11",
        )
        self.assertEqual(
            claims.format_json_value(1.6044054973463062e-11, "e1", "x", "k"),
            "1.6e-11",
        )
        self.assertEqual(
            claims.format_json_value(0.00390625, "fixed4", "x", "k"), "0.0039"
        )

    def test_zero_decimal_percentage_is_derived(self):
        self.assertEqual(claims.format_json_value(1.0, "percent0", "x", "k"), "100%")
        self.assertEqual(claims.format_json_value(0.0, "percent0", "x", "k"), "0%")

    def test_holm_sentinel_is_rendered_as_a_bound_not_zero(self):
        self.assertEqual(claims.format_json_value(0.0, "holm", "x", "k"), "< 1e-6")
        self.assertEqual(
            claims.format_json_value(0.0034, "holm", "x", "k"), "3.4000e-03"
        )


class DerivationTest(unittest.TestCase):
    def test_changed_evidence_changes_the_rendered_value(self):
        fields = [
            {
                "name": "upper",
                "path": "",
                "key": "decision.ci_upper",
                "format": "percent4",
            }
        ]
        with tempfile.TemporaryDirectory() as tmp:
            fields[0]["path"] = write_evidence(tmp, {"decision": {"ci_upper": 0.043471152166148386}})
            first = claims.source_json_fields({"fields": fields})["upper"]
            fields[0]["path"] = write_evidence(tmp, {"decision": {"ci_upper": 0.05}})
            second = claims.source_json_fields({"fields": fields})["upper"]
        self.assertEqual(first, "4.3471%")
        self.assertEqual(second, "5.0000%")
        self.assertNotEqual(first, second)


class FailClosedTest(unittest.TestCase):
    def test_missing_key_fails_closed(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = write_evidence(tmp, {"decision": {}})
            with self.assertRaises(claims.ClaimError):
                claims.source_json_fields(
                    {"fields": [{"name": "x", "path": path, "key": "decision.missing"}]}
                )

    def test_duplicate_name_fails_closed(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = write_evidence(tmp, {"decision": {"n": 1}})
            with self.assertRaises(claims.ClaimError):
                claims.source_json_fields(
                    {
                        "fields": [
                            {"name": "x", "path": path, "key": "decision.n"},
                            {"name": "x", "path": path, "key": "decision.n"},
                        ]
                    }
                )

    def test_unknown_format_fails_closed(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = write_evidence(tmp, {"decision": {"n": 1}})
            with self.assertRaises(claims.ClaimError):
                claims.source_json_fields(
                    {
                        "fields": [
                            {
                                "name": "x",
                                "path": path,
                                "key": "decision.n",
                                "format": "not-a-format",
                            }
                        ]
                    }
                )


if __name__ == "__main__":
    unittest.main()
