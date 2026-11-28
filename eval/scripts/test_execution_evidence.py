"""Consistency gate for the committed 2026-11-29 execution-equivalence
evidence (#1445 L2b-2b).

The as-run raw records, host identity, instrument hashes and fixture hashes
are committed under docs/superpowers/audits/data/execution-equivalence-2026-11-29/.
This test re-derives every recomputable field with
scripts/execution_equivalence_evidence.py and fails on any drift: a changed
record file, a changed fixture, a changed input, or a hand-edited
evidence.json cannot silently leave a stale green claim.

No provider/network calls, no engines: it reads committed files only.
"""
import hashlib
import importlib.util
import json
import subprocess
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
EVIDENCE_DIR = (ROOT / "docs" / "superpowers" / "audits" / "data"
                / "execution-equivalence-2026-11-29")
TOOL = ROOT / "scripts" / "execution_equivalence_evidence.py"
# The 2026-11-21 report's case_manifest_sha256. The fixtures are frozen: a
# silent fixture edit would invalidate the historical and current campaigns.
HISTORICAL_FIXTURE_MANIFEST = (
    "83a1b7e6cea37cef064ae1803c01ecf02cdb689b927efed23e688304a8e02a15")


def _load_tool():
    spec = importlib.util.spec_from_file_location(
        "execution_evidence_tool", str(TOOL))
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


class ExecutionEvidenceConsistencyTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.tool = _load_tool()
        cls.evidence = json.loads(
            (EVIDENCE_DIR / "evidence.json").read_text())

    def test_evidence_re_derives_without_drift(self):
        # Raises SystemExit with the drifting field names on any mismatch.
        self.assertTrue(
            self.tool.check(str(ROOT), str(EVIDENCE_DIR)))

    def test_campaign_really_executed_and_matched(self):
        ev = self.evidence
        self.assertEqual(ev["executed_fixtures"],
                         ["expand_filter", "qc_stats", "rnaseq_chain"])
        for run, tally in ev["tally"].items():
            self.assertEqual(
                tally, {"MATCHED": 3, "DRIFTED": 0, "SKIPPED": 0}, run)
            self.assertEqual(ev["runs"][run]["exit"], 0, run)
            self.assertIn("--require-executed"
                          if run == "strict_require_executed" else "--bin",
                          ev["runs"][run]["command"])

    def test_declared_outputs_are_byte_identical_across_arms(self):
        records = json.loads(
            (EVIDENCE_DIR / "records-strict-require-executed.json").read_text())
        for fixture in ("rnaseq_chain", "qc_stats", "expand_filter"):
            arms = records["fixtures"][fixture]
            ref = arms["oxo-flow"]["outputs"]
            self.assertTrue(ref)
            for arm in ("nextflow", "snakemake"):
                self.assertEqual(arms[arm]["outputs"], ref,
                                 "%s/%s drifted" % (fixture, arm))
                self.assertTrue(arms[arm]["restart_same"])

    def test_identity_is_commit_bound_and_sanitized(self):
        ev = self.evidence
        self.assertFalse(ev["source_tree_dirty"])
        self.assertEqual(len(ev["source_commit"]), 40)
        self.assertEqual(len(ev["binary_sha256"]), 64)
        for name in ("wrapper", "runner", "truth_table"):
            self.assertEqual(len(ev["instrument"][name]["sha256"]), 64)
        # No account/home path may appear in any committed data file.
        for path in EVIDENCE_DIR.iterdir():
            if path.suffix in (".json", ".log", ".md", ".rc"):
                text = path.read_text(errors="replace")
                self.assertNotIn("/home/", text, path.name)
                self.assertNotIn("/Users/", text, path.name)

    def test_fixture_manifest_matches_the_historical_campaign(self):
        self.assertEqual(self.evidence["fixture_manifest_sha256"],
                         HISTORICAL_FIXTURE_MANIFEST)

    def test_recorded_instrument_matches_the_as_run_commit_when_available(self):
        # The evidence records the AS-RUN instrument hashes rather than
        # hashing today's files: the harness may legitimately evolve. When the
        # checkout carries the as-run commit, verify the recording against it.
        # A shallow CI checkout without that history skips explicitly.
        commit = self.evidence["source_commit"]
        try:
            present = subprocess.run(
                ["git", "-C", str(ROOT), "cat-file", "-e",
                 commit + "^{commit}"], capture_output=True)
        except OSError:
            self.skipTest("git is not available")
        if present.returncode != 0:
            self.skipTest("as-run commit %s not present in this checkout"
                          % commit)
        for name, entry in self.evidence["instrument"].items():
            shown = subprocess.run(
                ["git", "-C", str(ROOT), "show",
                 "%s:%s" % (commit, entry["path"])],
                capture_output=True)
            self.assertEqual(shown.returncode, 0, name)
            self.assertEqual(hashlib.sha256(shown.stdout).hexdigest(),
                             entry["sha256"],
                             "%s differs from the as-run commit" % name)

    def test_report_references_the_committed_evidence(self):
        report = (ROOT / "docs" / "superpowers" / "audits"
                  / "execution-equivalence-2026-11-21.md").read_text()
        self.assertIn("execution-equivalence-2026-11-29", report)
        self.assertIn("--require-executed", report)


if __name__ == "__main__":
    unittest.main()
