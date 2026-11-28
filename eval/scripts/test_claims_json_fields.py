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


class UnitFormatTest(unittest.TestCase):
    def test_seconds_and_milliseconds_are_derived(self):
        self.assertEqual(claims.format_json_value(4.26395599722, "s2", "x", "k"), "4.26 s")
        self.assertEqual(claims.format_json_value(1.7581709962, "s3", "x", "k"), "1.758 s")
        self.assertEqual(claims.format_json_value(0.21712540872, "ms0", "x", "k"), "217 ms")
        self.assertEqual(claims.format_json_value(0.1751516471, "ms0", "x", "k"), "175 ms")
        self.assertEqual(claims.format_json_value(0.01585369122, "ms1", "x", "k"), "15.9 ms")


class SelectTest(unittest.TestCase):
    HYPERFINE = {
        "results": [
            {"command": "oxo-flow run (real execution)", "median": 0.21712540872},
            {"command": "nextflow run (real execution)", "median": 4.26395599722},
        ]
    }

    def test_select_picks_the_named_arm(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = write_evidence(tmp, self.HYPERFINE)
            values = claims.source_json_fields(
                {
                    "fields": [
                        {
                            "name": "oxoflow",
                            "path": path,
                            "key": "results",
                            "select": {
                                "field": "command",
                                "equals": "oxo-flow run (real execution)",
                            },
                            "value": "median",
                            "format": "ms0",
                        }
                    ]
                }
            )
        self.assertEqual(values, {"oxoflow": "217 ms"})

    def test_select_fails_closed_on_no_match(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = write_evidence(tmp, self.HYPERFINE)
            with self.assertRaises(claims.ClaimError):
                claims.source_json_fields(
                    {
                        "fields": [
                            {
                                "name": "x",
                                "path": path,
                                "key": "results",
                                "select": {"field": "command", "equals": "absent"},
                                "value": "median",
                            }
                        ]
                    }
                )

    def test_select_fails_closed_on_duplicate_match(self):
        payload = {
            "results": [
                {"command": "same", "median": 1.0},
                {"command": "same", "median": 2.0},
            ]
        }
        with tempfile.TemporaryDirectory() as tmp:
            path = write_evidence(tmp, payload)
            with self.assertRaises(claims.ClaimError):
                claims.source_json_fields(
                    {
                        "fields": [
                            {
                                "name": "x",
                                "path": path,
                                "key": "results",
                                "select": {"field": "command", "equals": "same"},
                                "value": "median",
                            }
                        ]
                    }
                )

    def test_select_fails_closed_on_a_non_array(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = write_evidence(tmp, {"results": {"command": "x"}})
            with self.assertRaises(claims.ClaimError):
                claims.source_json_fields(
                    {
                        "fields": [
                            {
                                "name": "x",
                                "path": path,
                                "key": "results",
                                "select": {"field": "command", "equals": "x"},
                                "value": "median",
                            }
                        ]
                    }
                )

    def test_select_fails_closed_when_not_an_object(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = write_evidence(tmp, self.HYPERFINE)
            with self.assertRaises(claims.ClaimError):
                claims.source_json_fields(
                    {
                        "fields": [
                            {
                                "name": "x",
                                "path": path,
                                "key": "results",
                                "select": "command",
                                "value": "median",
                            }
                        ]
                    }
                )

    def test_missing_value_field_fails_closed(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = write_evidence(tmp, self.HYPERFINE)
            with self.assertRaises(claims.ClaimError):
                claims.source_json_fields(
                    {
                        "fields": [
                            {
                                "name": "x",
                                "path": path,
                                "key": "results",
                                "select": {
                                    "field": "command",
                                    "equals": "oxo-flow run (real execution)",
                                },
                                "value": "absent",
                            }
                        ]
                    }
                )


if __name__ == "__main__":
    unittest.main()
