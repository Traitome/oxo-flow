#!/usr/bin/env python3
"""Internal-consistency gate for the committed import-equivalence summary.

`scripts/import-equivalence.sh --json` writes
`docs/superpowers/audits/data/import-declared-equivalence-2026-12-07-r2.json`.
The claims gate reads its counts to assert the docs, so the summary must be
self-consistent, carry real provenance (command with the true `--strict`
flag, commit, binary SHA-256, clean git state), and still describe the
corpus that exists on disk and the hand-derived expectations table. Adding
or removing a fixture without regenerating the summary fails closed here.
"""

import importlib.util
import json
import re
import subprocess
import tempfile
import unittest
from collections import Counter
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
SUMMARY = REPO / "docs/superpowers/audits/data/import-declared-equivalence-2026-12-07-r2.json"
FIXTURE_ROOT = REPO / "tests" / "fixtures" / "import"
EXPECTATIONS = REPO / "scripts" / "import_equivalence_expectations.py"
HARNESS = REPO / "scripts" / "import-equivalence.sh"
HEX40 = re.compile(r"^[0-9a-f]{40}$")
HEX64 = re.compile(r"^[0-9a-f]{64}$")


def load_expectations():
    spec = importlib.util.spec_from_file_location("import_expectations", EXPECTATIONS)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def corpus_cases():
    """Relative fixture paths in corpus order (nextflow then snakemake)."""
    cases = []
    for sub in ("nextflow", "snakemake"):
        root = FIXTURE_ROOT / sub
        for path in sorted(root.iterdir()):
            if path.is_file():
                cases.append(sub + "/" + path.name)
    return cases


def corpus_arms():
    """Map every on-disk fixture to its expected arm, plus inconsistencies."""
    expectation = load_expectations()
    supported = set(expectation.EXPECTED)
    rejected = set(expectation.REJECTED)
    problems = []
    overlap = supported & rejected
    if overlap:
        problems.append("fixtures in both EXPECTED and REJECTED: %s" % sorted(overlap))
    expected_arms = {}
    for rel in corpus_cases():
        if rel in supported:
            expected_arms[rel] = "supported"
        elif rel in rejected:
            expected_arms[rel] = "rejected"
        else:
            problems.append("fixture has no expectation: %s" % rel)
    for rel in sorted((supported | rejected) - set(expected_arms)):
        problems.append("expectation names a missing fixture: %s" % rel)
    return expected_arms, problems


def validate_summary(doc, expected_arms=None):
    findings = []
    expected_format = "oxo-flow.import-declared-equivalence/v1"
    if doc.get("format") != expected_format:
        findings.append("format is %r, expected %r" % (doc.get("format"), expected_format))
    if expected_arms is None:
        expected_arms, problems = corpus_arms()
        findings.extend(problems)
    cases = doc.get("cases")
    if not isinstance(cases, list):
        return findings + ["cases is not a list"]
    if doc.get("fixture_count") != len(expected_arms):
        findings.append(
            "fixture_count=%r but the corpus/expectations describe %d fixtures"
            % (doc.get("fixture_count"), len(expected_arms))
        )
    if len(cases) != len(expected_arms):
        findings.append(
            "summary has %d case rows but the corpus/expectations describe %d"
            % (len(cases), len(expected_arms))
        )
    for key in ("accepted", "matched", "drifted", "rejected", "not_attempted"):
        if not isinstance(doc.get(key), int):
            findings.append("%s is not an integer: %r" % (key, doc.get(key)))
    if not findings:
        accepted = sum(1 for arm in expected_arms.values() if arm == "supported")
        rejected = sum(1 for arm in expected_arms.values() if arm == "rejected")
        if doc["accepted"] != accepted:
            findings.append("accepted != supported expectations (%d)" % accepted)
        if doc["rejected"] != rejected:
            findings.append("rejected != rejected expectations (%d)" % rejected)
        if doc["accepted"] + doc["rejected"] != doc["fixture_count"]:
            findings.append("accepted + rejected != fixture_count")
        if doc["matched"] != doc["accepted"]:
            findings.append("matched != accepted")
        if any(doc[key] != 0 for key in ("drifted", "not_attempted", "unexpected")):
            findings.append("drifted / not_attempted / unexpected must all be 0")
        seen = {}
        for case in cases:
            rel = case.get("case")
            if rel in seen:
                findings.append("duplicate case row: %s" % rel)
            seen[rel] = case
        missing = sorted(set(expected_arms) - set(seen))
        extra = sorted(set(seen) - set(expected_arms))
        if missing:
            findings.append("case rows missing: %s" % missing)
        if extra:
            findings.append("case rows not in the corpus: %s" % extra)
        for rel, arm in expected_arms.items():
            case = seen.get(rel)
            if case is None:
                continue
            expected_verdict = "matched" if arm == "supported" else "importer-rejected"
            if case.get("arm") != arm:
                findings.append("%s arm=%r, expected %r" % (rel, case.get("arm"), arm))
            if case.get("verdict") != expected_verdict:
                findings.append(
                    "%s verdict=%r, expected %r"
                    % (rel, case.get("verdict"), expected_verdict)
                )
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
    if "--json" not in command:
        findings.append("command does not name the summary output")
    if doc.get("strict") is not True:
        findings.append("strict must record the --strict run that produced the summary")
    if "--strict" not in command:
        findings.append("command omits the strict flag recorded in the summary")
    if doc.get("git_dirty") is not False or doc.get("git_untracked") != 0:
        findings.append("summary was generated from a dirty worktree")
    if doc.get("git_clean") is not True:
        findings.append("git_clean must be true")
    return findings


class CommittedSummaryTest(unittest.TestCase):
    def test_committed_summary_matches_the_corpus_and_expectations(self):
        doc = json.loads(SUMMARY.read_text(encoding="utf-8"))
        findings = validate_summary(doc)
        self.assertEqual(findings, [], "\n".join(findings))

    def test_committed_summary_records_real_provenance(self):
        doc = json.loads(SUMMARY.read_text(encoding="utf-8"))
        self.assertIn("--strict", doc["command"])
        self.assertIs(doc["strict"], True)
        self.assertIs(doc["git_dirty"], False)
        self.assertEqual(doc["git_untracked"], 0)
        self.assertIs(doc["git_clean"], True)


class NegativeControlTest(unittest.TestCase):
    def setUp(self):
        self.doc = json.loads(SUMMARY.read_text(encoding="utf-8"))
        self.expected, problems = corpus_arms()
        self.assertEqual(problems, [])

    def test_a_count_edit_fails_closed(self):
        self.doc["matched"] = self.doc["matched"] + 1
        self.assertTrue(validate_summary(self.doc, self.expected))

    def test_a_truncated_case_list_fails_closed(self):
        self.doc["cases"] = self.doc["cases"][:-1]
        self.assertTrue(validate_summary(self.doc, self.expected))

    def test_a_fabricated_hash_fails_closed(self):
        self.doc["binary_sha256"] = "not-a-hash"
        self.assertTrue(validate_summary(self.doc, self.expected))

    def test_a_new_on_disk_fixture_without_a_summary_row_fails_closed(self):
        mutated = dict(self.expected)
        mutated["nextflow/not_yet_measured.ok.nf"] = "supported"
        self.assertTrue(validate_summary(self.doc, mutated))

    def test_a_removed_expectation_fails_closed(self):
        mutated = dict(self.expected)
        del mutated[next(iter(mutated))]
        self.assertTrue(validate_summary(self.doc, mutated))

    def test_a_case_verdict_edit_fails_closed(self):
        for case in self.doc["cases"]:
            if case["arm"] == "supported":
                case["verdict"] = "DRIFTED"
                break
        self.assertTrue(validate_summary(self.doc, self.expected))

    def test_a_false_strict_flag_fails_closed(self):
        self.doc["strict"] = False
        self.assertTrue(validate_summary(self.doc, self.expected))


class SummaryRequestFailClosedTest(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.fake_binary = Path(self._tmp.name) / "fake-oxo-flow"
        self.fake_binary.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
        self.fake_binary.chmod(0o755)

    def tearDown(self):
        self._tmp.cleanup()

    def test_requested_summary_fails_when_the_runner_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            summary = Path(tmp) / "summary.json"
            proc = subprocess.run(
                ["bash", str(HARNESS), "--bin", str(self.fake_binary),
                 "--json", str(summary)],
                cwd=str(REPO),
                capture_output=True,
                text=True,
                check=False,
            )
        self.assertNotEqual(proc.returncode, 0)
        self.assertFalse(summary.exists())
        self.assertIn("summary", (proc.stdout + proc.stderr).lower())

    def test_report_only_mode_keeps_its_exit_zero_contract(self):
        proc = subprocess.run(
            ["bash", str(HARNESS), "--bin", str(self.fake_binary)],
            cwd=str(REPO),
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(proc.returncode, 0, proc.stderr)


if __name__ == "__main__":
    unittest.main()
