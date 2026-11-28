"""Evidence-integrity gate for the regenerated applied-repair campaign (L2b-2a).

The 2026-11-29 campaign re-ran the 13-case committed fault-injection corpus
against the current engine and the operator provider. This test binds the
machine-readable summary used by `docs/claims.json` to the committed per-case
raw logs: every count is recomputed, every applied/verified/rerun flag must
have narration or checkpoint evidence, and no operator path may leak.

No provider call is made; the harness is not executed.
"""

import json
import re
import unittest
from pathlib import Path

from fault_injection import FAULT_CASES

ROOT = Path(__file__).resolve().parents[2]
EVIDENCE_NAME = "applied-repair-campaign-2026-11-29"
SUMMARY = ROOT / "docs" / "superpowers" / "audits" / "data" / f"{EVIDENCE_NAME}.json"
EVIDENCE = ROOT / "docs" / "superpowers" / "audits" / "data" / EVIDENCE_NAME
REQUIRED_FILES = (
    "seeded_workflow.oxoflow",
    "lint.json",
    "dry_run.txt",
    "fault_run.txt",
    "exec_check_run.txt",
)
FORBIDDEN_HOST_MARKERS = ("/Users/", "/private/var/folders/")


def load_json(path: Path) -> dict:
    return json.loads(path.read_text())


class RepairCampaignEvidenceTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.summary = load_json(SUMMARY)
        cls.cases = cls.summary["cases"]

    def test_cases_cover_the_harness_corpus(self):
        expected = [case.fault_id for case in FAULT_CASES]
        self.assertEqual(len(expected), 13)
        self.assertEqual([case["id"] for case in self.cases], expected)
        self.assertEqual(self.summary["totals"]["total_cases"], 13)

    def test_totals_are_recomputed_from_the_per_case_rows(self):
        totals = self.summary["totals"]
        cases = self.cases

        def count(field: str) -> int:
            return sum(1 for case in cases if case[field])

        self.assertEqual(totals["static_detected"], count("detected"))
        self.assertEqual(totals["diagnostic_attributed"], count("attributed"))
        self.assertEqual(totals["repair_proposed"], count("proposed"))
        self.assertEqual(totals["executability_verified"], count("executability_verified"))
        self.assertEqual(totals["fault_manifested"], count("fault_manifested"))
        self.assertEqual(totals["repair_applied"], count("applied"))
        self.assertEqual(totals["repair_verified"], count("verified"))
        self.assertEqual(totals["workflow_success_on_rerun"], count("rerun"))

        repairable = [case for case in cases if case["fault_manifested"]]
        self.assertEqual(totals["repairable_manifested"], len(repairable))
        self.assertEqual(totals["repairable_applied"], sum(1 for c in repairable if c["applied"]))
        self.assertEqual(totals["repairable_verified"], sum(1 for c in repairable if c["verified"]))
        self.assertEqual(totals["repairable_rerun"], sum(1 for c in repairable if c["rerun"]))

        admission = [c for c in cases if c["runtime_class"] == "admission_abort"]
        infra = [c for c in cases if c["class"] == "infrastructure"]
        advisory = [c for c in cases if c["runtime_class"] == "advisory_warning"]
        self.assertEqual(totals["admission_abort_cases"], len(admission))
        self.assertEqual(totals["admission_abort_applied"], sum(1 for c in admission if c["applied"]))
        self.assertEqual(totals["infrastructure_cases"], len(infra))
        self.assertEqual(totals["infrastructure_applied"], sum(1 for c in infra if c["applied"]))
        self.assertEqual(totals["advisory_cases"], len(advisory))

        # Non-vacuity: the corpus must contain runtime faults to repair.
        self.assertGreaterEqual(totals["repairable_manifested"], 1)

    def test_every_case_has_committed_raw_evidence(self):
        for case in self.cases:
            case_dir = EVIDENCE / case["id"]
            self.assertTrue(case_dir.is_dir(), f"missing evidence dir {case_dir}")
            for name in REQUIRED_FILES:
                path = case_dir / name
                self.assertTrue(path.is_file(), f"missing {path}")
                self.assertGreater(path.stat().st_size, 0, f"empty {path}")
            for name in case["evidence_files"]:
                self.assertTrue((case_dir / name).is_file(), f"missing listed {name}")
            if case["applied"]:
                self.assertTrue(
                    (case_dir / "checkpoint.json").is_file(),
                    f"applied case {case['id']} lacks checkpoint.json",
                )

    def test_applied_and_verified_flags_are_grounded_in_the_logs(self):
        for case in self.cases:
            case_dir = EVIDENCE / case["id"]
            fault_run = (case_dir / "fault_run.txt").read_text()
            checkpoint = None
            if (case_dir / "checkpoint.json").is_file():
                checkpoint = load_json(case_dir / "checkpoint.json")
            record = checkpoint.get("repair_record") if isinstance(checkpoint, dict) else None

            if case["applied"]:
                grounded = "REPAIR_APPLIED" in fault_run or (
                    isinstance(record, dict) and record.get("applied") is True
                )
                self.assertTrue(grounded, f"{case['id']}: applied but no narration/checkpoint")
            if case["verified"]:
                grounded = "REPAIR_RERUN_SUCCEEDED" in fault_run or "REPAIR_VERIFIED" in fault_run or (
                    isinstance(record, dict) and record.get("rerun_succeeded") is True
                ) or (isinstance(record, dict) and record.get("verified") is True)
                self.assertTrue(grounded, f"{case['id']}: verified but no narration/checkpoint")
            if case["rerun"]:
                grounded = "REPAIR_RERUN_SUCCEEDED" in fault_run or (
                    isinstance(record, dict) and record.get("rerun_succeeded") is True
                )
                self.assertTrue(grounded, f"{case['id']}: rerun but no narration/checkpoint")

    def test_per_case_command_and_exit_status_are_recorded(self):
        for case in self.cases:
            self.assertIn("--ai-recover", case["command"])
            self.assertIn("--ai-max-retries 1", case["command"])
            self.assertIsInstance(case["fault_run_exit_code"], (int, type(None)))
            self.assertIsInstance(case["rerun_exit_code"], (int, type(None)))
            if case["rerun_attempted"] and case["rerun"] and case["fault_run_exit_code"] != 0:
                self.assertEqual(case["rerun_exit_code"], 0, case["id"])
        commands = self.summary["run"]["commands"]
        for key in ("repair_arm", "post_repair_rerun", "reference_repair_executability"):
            self.assertIn(key, commands)
        self.assertTrue(self.summary["run"]["exit_code_semantics"])

    def test_every_unrepaired_case_states_why(self):
        for case in self.cases:
            if not case["applied"]:
                self.assertTrue(case["why"], f"{case['id']}: missing why")
            if case["runtime_class"] == "advisory_warning":
                self.assertEqual(case["outcome"], "advisory_no_runtime_fault")
                self.assertIn("advisory", case["why"].lower())

    def test_committed_evidence_is_sanitized(self):
        for path in EVIDENCE.rglob("*"):
            if not path.is_file():
                continue
            text = path.read_text(errors="replace")
            for marker in FORBIDDEN_HOST_MARKERS:
                self.assertNotIn(marker, text, f"host path leaked in {path}")
            self.assertNotRegex(text, r"sk-[A-Za-z0-9_-]{8,}", f"key-like value in {path}")
            self.assertNotRegex(
                text, r"Bearer [A-Za-z0-9._-]{8,}", f"bearer value in {path}"
            )
        summary_text = SUMMARY.read_text()
        for marker in FORBIDDEN_HOST_MARKERS:
            self.assertNotIn(marker, summary_text, f"host path leaked in {SUMMARY}")

    def test_run_identity_is_recorded(self):
        run = self.summary["run"]
        self.assertEqual(self.summary["origin"], "regenerated")
        self.assertRegex(run["binary_sha256"], r"^[0-9a-f]{64}$")
        self.assertRegex(run["git_sha"], r"^[0-9a-f]{40}$")
        self.assertRegex(run["harness_sha256"], r"^[0-9a-f]{64}$")
        self.assertEqual(run["binary"], "target/debug/oxo-flow")
        self.assertEqual(run["binary_sha256"], "d9599d3232f5ad260aa80f3cd2e9b9522fd267416ca04436a23ec6045ef95955")
        self.assertEqual(run["binary_build_command"], "cargo build -p oxo-flow-cli")
        self.assertEqual(run["binary_rebuild_sha256"], run["binary_sha256"])
        self.assertIs(run["binary_rebuild_reproduced"], True)
        self.assertIn("binary file is not committed", run["binary_note"])
        self.assertEqual(run["retry_budget"], "--ai-max-retries 1")
        self.assertEqual(run["provider"]["kind"], "openai")
        self.assertEqual(run["provider"]["model_alias"], "DeepSeek")
        self.assertEqual(run["provider"]["endpoint_host"], "biotree.top:38123")
        provider_json = json.dumps(run["provider"])
        self.assertNotIn('"api_key"', provider_json)
        self.assertNotIn("sk-", provider_json)
        self.assertNotIn("sk-", run["command"])


if __name__ == "__main__":
    unittest.main()
