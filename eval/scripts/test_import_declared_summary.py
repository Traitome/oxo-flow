#!/usr/bin/env python3
"""Internal-consistency gate for the committed import-equivalence summary.

`scripts/import-equivalence.sh --json` writes
`docs/superpowers/audits/data/import-declared-equivalence-2026-11-29.json`.
The claims gate reads its counts to assert the docs, so the summary itself
must be self-consistent and carry real provenance (command, commit, binary
SHA-256). This test is stdlib-only and needs no binary or network; it fails
closed on a hand-edited or truncated summary.
"""

import json
import re
import unittest
from collections import Counter
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
SUMMARY = REPO / "docs/superpowers/audits/data/import-declared-equivalence-2026-11-29.json"
HEX40 = re.compile(r"^[0-9a-f]{40}$")
HEX64 = re.compile(r"^[0-9a-f]{64}$")


def validate_summary(doc):
    findings = []
    expected_format = "oxo-flow.import-declared-equivalence/v1"
    if doc.get("format") != expected_format:
        findings.append("format is %r, expected %r" % (doc.get("format"), expected_format))
    cases = doc.get("cases")
    if not isinstance(cases, list):
        return findings + ["cases is not a list"]
    if doc.get("fixture_count") != len(cases):
        findings.append(
            "fixture_count=%r but %d case rows" % (doc.get("fixture_count"), len(cases))
        )
    for key in ("accepted", "matched", "drifted", "rejected", "not_attempted"):
        if not isinstance(doc.get(key), int):
            findings.append("%s is not an integer: %r" % (key, doc.get(key)))
    if not findings:
        if doc["accepted"] + doc["rejected"] != doc["fixture_count"]:
            findings.append("accepted + rejected != fixture_count")
        if doc["matched"] != doc["accepted"]:
            findings.append("matched != accepted")
        if any(doc[key] != 0 for key in ("drifted", "not_attempted", "unexpected")):
            findings.append("drifted / not_attempted / unexpected must all be 0")
        verdicts = Counter(case.get("verdict") for case in cases)
        if verdicts.get("matched", 0) != doc["matched"]:
            findings.append("matched count disagrees with the case rows")
        if verdicts.get("importer-rejected", 0) != doc["rejected"]:
            findings.append("importer-rejected count disagrees with the case rows")
    if not HEX40.match(str(doc.get("commit", ""))):
        findings.append("commit is not a 40-hex SHA")
    if not HEX64.match(str(doc.get("binary_sha256", ""))):
        findings.append("binary_sha256 is not a 64-hex SHA")
    if doc.get("binary") != "target/debug/oxo-flow":
        findings.append("binary must be the repository-relative CLI path")
    command = str(doc.get("command", ""))
    if "scripts/import-equivalence.sh" not in command:
        findings.append("command does not name the harness")
    return findings


class CommittedSummaryTest(unittest.TestCase):
    def test_committed_summary_is_internally_consistent(self):
        doc = json.loads(SUMMARY.read_text(encoding="utf-8"))
        findings = validate_summary(doc)
        self.assertEqual(findings, [], "\n".join(findings))

    def test_committed_counts_match_the_measured_corpus(self):
        doc = json.loads(SUMMARY.read_text(encoding="utf-8"))
        self.assertEqual(doc["fixture_count"], 27)
        self.assertEqual((doc["accepted"], doc["matched"]), (8, 8))
        self.assertEqual((doc["drifted"], doc["rejected"], doc["not_attempted"]), (0, 19, 0))


class NegativeControlTest(unittest.TestCase):
    def test_a_count_edit_fails_closed(self):
        doc = json.loads(SUMMARY.read_text(encoding="utf-8"))
        doc["matched"] = doc["matched"] + 1
        self.assertTrue(validate_summary(doc))

    def test_a_truncated_case_list_fails_closed(self):
        doc = json.loads(SUMMARY.read_text(encoding="utf-8"))
        doc["cases"] = doc["cases"][:-1]
        self.assertTrue(validate_summary(doc))

    def test_a_fabricated_hash_fails_closed(self):
        doc = json.loads(SUMMARY.read_text(encoding="utf-8"))
        doc["binary_sha256"] = "not-a-hash"
        self.assertTrue(validate_summary(doc))


if __name__ == "__main__":
    unittest.main()
