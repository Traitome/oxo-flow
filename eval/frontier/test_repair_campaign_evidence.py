"""Evidence-integrity gate for the regenerated applied-repair campaign (L2b-2a).

The 2026-11-29 campaign re-ran the 13-case committed fault-injection corpus
against the current engine and the operator provider. This test binds the
machine-readable summary used by `docs/claims.json` to the committed per-case
raw logs and the sanitized raw harness out-json:

- detection / attribution / proposal are recomputed from the committed
  lint/dry-run/fault-run logs with the harness's own `assess_case`;
- applied / verified / rerun / fault-manifested are recomputed from the
  committed narration, checkpoint `repair_record`, and reconstructed
  pre/post workflow hashes with the harness's own `assess_repair_stages`;
- executability is grounded in the stored exit code and the committed
  check-run output;
- every count and class total is recomputed, not transcribed.

No provider call is made; the harness is not executed.
"""

import hashlib
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

import curate_repair_evidence as curate
from fault_injection import (
    FAULT_CASES,
    assess_case,
    assess_repair_stages,
    workflow_with_ai,
)

ROOT = Path(__file__).resolve().parents[2]
EVIDENCE_NAME = "applied-repair-campaign-2026-11-29"
SUMMARY = ROOT / "docs" / "superpowers" / "audits" / "data" / f"{EVIDENCE_NAME}.json"
RAW_SUMMARY = ROOT / "docs" / "superpowers" / "audits" / "data" / f"{EVIDENCE_NAME}.live_summary.json"
EVIDENCE = ROOT / "docs" / "superpowers" / "audits" / "data" / EVIDENCE_NAME
TRANSFORMER = ROOT / "eval" / "frontier" / "curate_repair_evidence.py"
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


def sha256_text(text: str) -> str:
    return hashlib.sha256(text.encode("utf-8")).hexdigest()


def lint_payload(lint_text: str) -> dict:
    """Parse the leading JSON object, tolerating the harness's stderr tail."""
    payload, _end = json.JSONDecoder().raw_decode(lint_text)
    if not isinstance(payload, dict):
        raise AssertionError("lint.json does not start with a JSON object")
    return payload


def outcome(row: dict) -> str:
    if row.get("repair_applied") and row.get("workflow_success_on_rerun"):
        return "repaired_and_rerun"
    if row.get("repair_applied"):
        return "applied_not_verified"
    if row.get("fault_manifested"):
        return "not_repaired"
    if row.get("runtime_class") == "advisory_warning":
        return "advisory_no_runtime_fault"
    if row.get("static_detected"):
        return "detected_no_runtime_fault"
    return "missed"


class RepairCampaignEvidenceTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.summary = load_json(SUMMARY)
        cls.raw = load_json(RAW_SUMMARY)
        cls.cases = cls.summary["cases"]
        cls.fault_cases = {case.fault_id: case for case in FAULT_CASES}
        cls.raw_by_id = {row["fault_id"]: row for row in cls.raw["results"]}
        cls.case_by_id = {case["id"]: case for case in cls.cases}

    def test_cases_cover_the_harness_corpus(self):
        expected = [case.fault_id for case in FAULT_CASES]
        self.assertEqual(len(expected), 13)
        self.assertEqual([case["id"] for case in self.cases], expected)
        self.assertEqual([row["fault_id"] for row in self.raw["results"]], expected)
        self.assertEqual(self.summary["totals"]["total_cases"], 13)

    def test_curated_rows_are_a_faithful_transform_of_the_raw_summary(self):
        for case in self.cases:
            raw = self.raw_by_id[case["id"]]
            pairs = {
                "detected": raw["static_detected"],
                "attributed": raw["diagnostic_attributed"],
                "proposed": raw["repair_proposed"],
                "executability_verified": raw["executability_verified"],
                "executability_exit_code": raw["executability_exit_code"],
                "fault_run_exit_code": raw["fault_run_exit_code"],
                "fault_manifested": raw["fault_manifested"],
                "applied": raw["repair_applied"],
                "verified": raw["repair_verified"],
                "rerun": raw["workflow_success_on_rerun"],
                "rerun_attempted": raw["rerun_attempted"],
                "rerun_exit_code": raw["rerun_exit_code"],
                "measurement_mode": raw["measurement_mode"],
            }
            for field, expected in pairs.items():
                self.assertEqual(case[field], expected, f"{case['id']}: {field}")
            self.assertEqual(case["why"], raw["repair_stage_why"], case["id"])
            self.assertEqual(case["outcome"], outcome(raw), case["id"])

    def test_detection_is_recomputed_from_the_committed_logs(self):
        recomputed = {"detected": 0, "attributed": 0, "proposed": 0}
        for case in self.cases:
            raw = self.raw_by_id[case["id"]]
            case_dir = EVIDENCE / case["id"]
            payload = lint_payload((case_dir / "lint.json").read_text())
            self.assertIsInstance(payload.get("diagnostics"), list, case["id"])
            seeded = (case_dir / "seeded_workflow.oxoflow").read_text()
            assessed = assess_case(
                case=self.fault_cases[case["id"]],
                lint_stdout=json.dumps(payload),
                dry_output=(case_dir / "dry_run.txt").read_text(),
                run_output=(case_dir / "fault_run.txt").read_text(),
                run_exit_code=raw["fault_run_exit_code"],
                workflow_before_sha256=sha256_text(seeded),
                workflow_after_sha256=sha256_text(seeded),
            )
            for field, key in (
                ("detected", "static_detected"),
                ("attributed", "diagnostic_attributed"),
                ("proposed", "repair_proposed"),
            ):
                self.assertEqual(case[field], assessed[key], f"{case['id']}: {field}")
                if assessed[key]:
                    recomputed[field] += 1
        self.assertEqual(recomputed, {"detected": 7, "attributed": 10, "proposed": 10})

    def test_repair_flags_are_recomputed_from_the_committed_logs(self):
        recomputed = {"fault_manifested": 0, "applied": 0, "verified": 0, "rerun": 0}
        for case in self.cases:
            raw = self.raw_by_id[case["id"]]
            case_dir = EVIDENCE / case["id"]
            checkpoint = None
            if (case_dir / "checkpoint.json").is_file():
                checkpoint = load_json(case_dir / "checkpoint.json")
            rerun_text = ""
            if (case_dir / "rerun.txt").is_file():
                rerun_text = (case_dir / "rerun.txt").read_text()
            pre_text = workflow_with_ai(self.fault_cases[case["id"]])
            post_text = (case_dir / "workflow_ai.oxoflow.post_run").read_text()
            stages = assess_repair_stages(
                case=self.fault_cases[case["id"]],
                run_output=(case_dir / "fault_run.txt").read_text(),
                run_exit_code=raw["fault_run_exit_code"],
                checkpoint=checkpoint,
                rerun_exit_code=raw["rerun_exit_code"],
                rerun_output=rerun_text,
                provider_configured=True,
                workflow_sha_before=sha256_text(pre_text),
                workflow_sha_after=sha256_text(post_text),
                workflow_after_text=post_text,
            )
            pairs = {
                "fault_manifested": stages["fault_manifested"],
                "applied": stages["repair_applied"],
                "verified": stages["repair_verified"],
                "rerun": stages["rerun_succeeded"],
                "rerun_attempted": stages["rerun_attempted"],
                "engine_patched_workflow": stages["engine_patched_workflow"],
            }
            for field, expected in pairs.items():
                self.assertEqual(case[field], expected, f"{case['id']}: {field}")
            self.assertEqual(
                sorted(case["applied_evidence"]), sorted(stages["applied_evidence"])
            )
            self.assertEqual(
                sorted(case["verified_evidence"]), sorted(stages["verified_evidence"])
            )
            for field in recomputed:
                if case[field]:
                    recomputed[field] += 1
        self.assertEqual(
            recomputed,
            {"fault_manifested": 10, "applied": 6, "verified": 6, "rerun": 6},
        )

    def test_executability_is_grounded_in_the_check_log_and_exit(self):
        for case in self.cases:
            raw = self.raw_by_id[case["id"]]
            self.assertEqual(raw["executability_exit_code"], 0, case["id"])
            self.assertTrue(case["executability_verified"], case["id"])
            check = (EVIDENCE / case["id"] / "exec_check_run.txt").read_text()
            self.assertIn("Done:", check, case["id"])
            self.assertIn("0 failed", check, case["id"])
            self.assertIn("✓", check, case["id"])
        self.assertEqual(self.summary["totals"]["executability_verified"], 13)

    def test_lint_logs_start_with_a_valid_json_object(self):
        for case in self.cases:
            text = (EVIDENCE / case["id"] / "lint.json").read_text()
            payload, end = json.JSONDecoder().raw_decode(text)
            self.assertIsInstance(payload, dict, case["id"])
            self.assertIsInstance(payload.get("diagnostics"), list, case["id"])
            # The harness appends the human-readable stderr summary after the
            # JSON object; that tail is documented in summary.lint_log_format.
            self.assertIn("lint_log_format", self.summary)
            if text[end:].strip():
                self.assertNotIn("/Users/", text[end:], case["id"])

    def test_rerun_semantics_kinds_are_covered_and_exit_is_grounded(self):
        kinds = {"engine_self_rerun": 0, "harness_post_repair_rerun": 0, "none": 0}
        for case in self.cases:
            self.assertIn(case["rerun_kind"], kinds, case["id"])
            kinds[case["rerun_kind"]] += 1
            if case["rerun_kind"] == "engine_self_rerun":
                self.assertTrue(case["rerun_attempted"], case["id"])
                self.assertIsNone(case["rerun_exit_code"], case["id"])
                self.assertTrue(case["rerun"], case["id"])
            elif case["rerun_kind"] == "harness_post_repair_rerun":
                self.assertTrue(case["rerun_attempted"], case["id"])
                self.assertIsInstance(case["rerun_exit_code"], int, case["id"])
                self.assertNotEqual(case["rerun_exit_code"], 0, case["id"])
                self.assertFalse(case["rerun"], case["id"])
            else:
                self.assertFalse(case["rerun_attempted"], case["id"])
                self.assertIsNone(case["rerun_exit_code"], case["id"])
                self.assertFalse(case["rerun"], case["id"])
        self.assertEqual(
            kinds,
            {"engine_self_rerun": 6, "harness_post_repair_rerun": 4, "none": 3},
        )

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
            # The seed is the pre-repair state; the two workflow_ai captures
            # are post-run (the harness writes them after the repair-arm run).
            seed = (case_dir / "seeded_workflow.oxoflow").read_text()
            self.assertEqual(seed, self.fault_cases[case["id"]].toml_template)
            mid = (case_dir / "workflow_ai.oxoflow").read_text()
            post = (case_dir / "workflow_ai.oxoflow.post_run").read_text()
            self.assertEqual(mid, post, case["id"])
            if case["applied"]:
                self.assertNotEqual(post, workflow_with_ai(self.fault_cases[case["id"]]))
            else:
                self.assertEqual(post, workflow_with_ai(self.fault_cases[case["id"]]))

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
        self.assertGreaterEqual(totals["repairable_manifested"], 1)

    def test_every_unrepaired_case_states_why(self):
        for case in self.cases:
            if not case["applied"]:
                self.assertTrue(case["why"], f"{case['id']}: missing why")
            if case["runtime_class"] == "advisory_warning":
                self.assertEqual(case["outcome"], "advisory_no_runtime_fault")
                self.assertIn("advisory", case["why"].lower())

    def test_committed_evidence_is_sanitized(self):
        for root in (EVIDENCE, SUMMARY, RAW_SUMMARY):
            paths = root.rglob("*") if root.is_dir() else (root,)
            for path in paths:
                if not path.is_file():
                    continue
                text = path.read_text(errors="replace")
                for marker in FORBIDDEN_HOST_MARKERS:
                    self.assertNotIn(marker, text, f"host path leaked in {path}")
                self.assertNotRegex(
                    text, r"sk-[A-Za-z0-9_-]{8,}", f"key-like value in {path}"
                )
                self.assertNotRegex(
                    text, r"Bearer [A-Za-z0-9._-]{8,}", f"bearer value in {path}"
                )

    def test_summary_is_mechanically_regenerable(self):
        run = self.summary["run"]
        self.assertTrue((ROOT / run["raw_summary"]).is_file())
        self.assertTrue((ROOT / run["transform_script"]).is_file())
        self.assertEqual(run["transform_script"], "eval/frontier/curate_repair_evidence.py")
        self.assertTrue(TRANSFORMER.is_file())
        self.assertEqual(run["command_kind"], "sanitized_reconstructed")
        self.assertIn("OXO_FLOW_AI_API_KEY", run["command"])
        self.assertIn("intentionally excludes", run["command_note"])
        self.assertEqual(
            run["provider"]["credential_env_vars_present"],
            [
                "OXO_FLOW_AI_PROVIDER",
                "OXO_FLOW_AI_API_URL",
                "OXO_FLOW_AI_MODEL",
                "OXO_FLOW_AI_TIMEOUT_SECS",
                "OXO_FLOW_AI_MAX_TOKENS",
            ],
        )
        self.assertNotIn("OXO_FLOW_AI_API_KEY", run["provider"]["credential_env_vars_present"])

    def test_transformer_reproduces_the_committed_bytes(self):
        with tempfile.TemporaryDirectory(prefix="oxo_curate_") as tmp:
            tmp_path = Path(tmp)
            out_json = tmp_path / "summary.json"
            out_dir = tmp_path / "evidence"
            raw_out = tmp_path / "live_summary.json"
            subprocess.run(
                [
                    sys.executable,
                    "-I",
                    str(TRANSFORMER),
                    "--summary",
                    str(RAW_SUMMARY),
                    "--logs-dir",
                    str(EVIDENCE),
                    "--out-json",
                    str(out_json),
                    "--out-dir",
                    str(out_dir),
                    "--raw-out",
                    str(raw_out),
                    "--raw-summary-label",
                    str(RAW_SUMMARY.relative_to(ROOT)),
                ],
                cwd=ROOT,
                check=True,
                capture_output=True,
                text=True,
            )
            self.assertEqual(out_json.read_bytes(), SUMMARY.read_bytes())
            self.assertEqual(raw_out.read_bytes(), RAW_SUMMARY.read_bytes())
            for path in sorted(EVIDENCE.rglob("*")):
                if not path.is_file():
                    continue
                rel = path.relative_to(EVIDENCE)
                copied = out_dir / rel
                self.assertTrue(copied.is_file(), f"missing regenerated {rel}")
                self.assertEqual(
                    copied.read_bytes(), path.read_bytes(), f"drifted {rel}"
                )

    def test_transformer_derives_home_prefix_at_runtime(self):
        source = TRANSFORMER.read_text()
        home = str(Path.home())
        self.assertNotIn(home, source)
        self.assertIn("Path.home()", source)

        replacements = curate.campaign_replacements(EVIDENCE)
        self.assertIn((home, "<home>"), replacements)
        sample = f"{home}/secret /Users/alice/x /home/bob/y"
        cleaned = curate.sanitize(sample, replacements)
        self.assertNotIn(home, cleaned)
        self.assertNotIn("/Users/", cleaned)
        self.assertNotIn("/home/", cleaned)
        self.assertIn("<home>", cleaned)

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
