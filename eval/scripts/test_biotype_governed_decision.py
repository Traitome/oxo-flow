#!/usr/bin/env python3
"""Reproducibility gate for the governed #1163 BioType decision (epic #1445).

This is NOT a new analysis. It re-runs the sealed decision script
(`scripts/biotype-truthset-governed-analysis.py`) on the committed per-case
results and fails closed when any measured field of the committed decision
JSON drifts from the recomputation:

  * decision category / report label / invalid sub-reason;
  * the primary endpoint (N expected-reject, FA count, true rejects);
  * the exact Clopper-Pearson interval bounds and the frozen tau_FA / N_min;
  * the confusion matrix, campaign identity, and `results_sha256` (which
    binds the decision to the committed results bytes).

Only post-hoc bookkeeping fields are excluded: `stamp_note`, `generated_at`,
and the echoed `results_file` path (the script prints the path it was given,
so an absolute temp path in a negative test must not look like drift).

Runs under `make eval-tests` (stdlib unittest discovery); no network, no
provider calls, no binary required.
"""

import copy
import hashlib
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
ANALYSIS = REPO / "scripts" / "biotype-truthset-governed-analysis.py"
RESULTS = REPO / "docs/superpowers/audits/data/biotype-truthset-governed-results.json"
DECISION = REPO / "docs/superpowers/audits/data/biotype-truthset-governed-decision.json"

# Sealed v2 (hardened) analysis script, as recorded in the erratum. Pinning it
# here prevents a coordinated script+decision edit from silently redefining
# the decision rule while the reproduction test keeps passing.
ANALYSIS_SHA256 = "0c431b21f7ca088f720c5fce176ac4bed7ccb9fddef9f88d894d09245ade2000"

MEASURED_FIELDS = (
    "format",
    "issue",
    "campaign",
    "results_sha256",
    "results_commit",
    "binary_sha256",
    "confusion_matrix",
    "primary",
    "decision",
    "worst_case_sensitivity",
    "statement",
)
POST_HOC_FIELDS = frozenset({"stamp_note", "generated_at", "results_file"})


def run_analysis(results_path):
    """Run the sealed analysis script and return its decision document."""
    proc = subprocess.run(
        [sys.executable, "-I", str(ANALYSIS), str(results_path)],
        cwd=str(REPO),
        capture_output=True,
        text=True,
        check=False,
    )
    if proc.returncode != 0:
        raise AssertionError(
            "analysis script failed (%d): %s%s"
            % (proc.returncode, proc.stdout, proc.stderr)
        )
    return json.loads(proc.stdout)


def compare_measured(committed, recomputed):
    """Return human-readable drift findings between two decision documents."""
    findings = []
    for key in MEASURED_FIELDS:
        if key not in recomputed:
            findings.append("recomputation is missing measured field %r" % key)
            continue
        if committed.get(key) != recomputed[key]:
            findings.append(
                "%s drifted: committed=%r recomputed=%r"
                % (key, committed.get(key), recomputed[key])
            )
    known = set(MEASURED_FIELDS) | POST_HOC_FIELDS
    for key in sorted(set(recomputed) - known):
        findings.append(
            "unclassified recomputed field %r - classify it as measured or "
            "post-hoc in test_biotype_governed_decision.py" % key
        )
    for key in sorted(set(committed) - known):
        findings.append(
            "unclassified committed field %r - classify it as measured or "
            "post-hoc in test_biotype_governed_decision.py" % key
        )
    return findings


def load_json(path):
    with open(path, encoding="utf-8") as handle:
        return json.load(handle)


class CommittedEvidenceTest(unittest.TestCase):
    def test_sealed_analysis_script_is_hash_pinned(self):
        digest = hashlib.sha256(ANALYSIS.read_bytes()).hexdigest()
        self.assertEqual(digest, ANALYSIS_SHA256)

    def test_committed_decision_is_recomputed_from_committed_results(self):
        committed = load_json(DECISION)
        recomputed = run_analysis(RESULTS)
        findings = compare_measured(committed, recomputed)
        self.assertEqual(findings, [], "\n".join(findings))

    def test_committed_decision_is_the_frozen_positive(self):
        decision = load_json(DECISION)["decision"]
        self.assertEqual(decision["category"], "POSITIVE")
        self.assertEqual(decision["primary_denominator"], 83)
        self.assertEqual(decision["false_accepts"], 0)
        self.assertEqual(decision["tau_fa"], 0.05)
        self.assertAlmostEqual(decision["ci_upper"], 0.043471152166148386, places=15)

    def test_only_post_hoc_fields_are_excluded(self):
        committed = load_json(DECISION)
        recomputed = run_analysis(RESULTS)
        self.assertEqual(
            set(recomputed) - set(MEASURED_FIELDS) - POST_HOC_FIELDS, set()
        )
        self.assertEqual(set(committed) - set(MEASURED_FIELDS) - POST_HOC_FIELDS, set())
        self.assertIn("stamp_note", committed)


class FailClosedTest(unittest.TestCase):
    def test_tampered_results_fail_closed(self):
        with tempfile.TemporaryDirectory() as tmp:
            tampered = load_json(RESULTS)
            tampered["primary"]["false_accepts"] = 1
            path = Path(tmp) / "results.json"
            path.write_text(json.dumps(tampered), encoding="utf-8")
            recomputed = run_analysis(path)
        findings = compare_measured(load_json(DECISION), recomputed)
        self.assertTrue(findings, "a changed false-accept count must be drift")
        self.assertTrue(
            any("primary" in finding or "decision" in finding for finding in findings),
            findings,
        )

    def test_tampered_decision_fails_closed(self):
        tampered = copy.deepcopy(load_json(DECISION))
        tampered["decision"]["ci_upper"] = 0.99
        findings = compare_measured(tampered, run_analysis(RESULTS))
        self.assertTrue(findings, "a changed CI bound must be drift")
        self.assertTrue(any("decision" in finding for finding in findings), findings)

    def test_results_hash_binding_fails_closed_on_any_byte_change(self):
        with tempfile.TemporaryDirectory() as tmp:
            tampered = load_json(RESULTS)
            tampered["stamp_note"] = (tampered.get("stamp_note") or "") + " (edited)"
            path = Path(tmp) / "results.json"
            path.write_text(json.dumps(tampered), encoding="utf-8")
            recomputed = run_analysis(path)
        findings = compare_measured(load_json(DECISION), recomputed)
        self.assertTrue(findings)
        self.assertTrue(
            all("results_sha256" in finding for finding in findings),
            findings,
        )

    def test_post_hoc_fields_do_not_count_as_drift(self):
        tampered = copy.deepcopy(load_json(DECISION))
        tampered["stamp_note"] = "different bookkeeping"
        tampered["generated_at"] = "2099-01-01T00:00:00Z"
        findings = compare_measured(tampered, run_analysis(RESULTS))
        self.assertEqual(findings, [], "\n".join(findings))


if __name__ == "__main__":
    unittest.main()
