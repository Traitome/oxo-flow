"""Evidence-integrity gate for the recovered interpretation campaign (L2b-2a).

The 2026-09-13 `report --ai` / `dry-run --ai` campaign (12 seeds x 3 provider
aliases) was re-measured from its recovered, gitignored per-run artifacts into
`docs/superpowers/audits/data/interpretation-recovered-2026-09-13/`. This test
binds the committed summary to the committed per-seed prose with the same
deterministic scoring function the harness uses (`run_bench.score_seed`) and
checks that the evidence carries no operator paths.

No provider call is made: the artifacts are static text and the seeds are the
committed corpus.
"""

import json
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
INTERPRETATION_DIR = ROOT / "eval" / "interpretation"
sys.path.insert(0, str(INTERPRETATION_DIR))
from run_bench import score_seed  # noqa: E402

EVIDENCE_DIR = ROOT / "docs/superpowers/audits/data/interpretation-recovered-2026-09-13"
SUMMARY = EVIDENCE_DIR / "summary.json"
PROVIDER_STAMPS = ("glm-12seed", "deepseek-12seed", "qwen-12seed")
EXPECTED_SEEDS = 12
FORBIDDEN_HOST_MARKERS = ("/Users/", "/private/var/folders/")


def load_json(path: Path) -> dict:
    return json.loads(path.read_text())


class InterpretationEvidenceTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.summary = load_json(SUMMARY)

    def test_campaign_coverage_is_complete(self):
        providers = self.summary["providers"]
        self.assertEqual([p["stamp"] for p in providers], list(PROVIDER_STAMPS))
        self.assertEqual(self.summary["provider_aliases"], ["GLM", "DeepSeek", "Qwen"])
        for provider in providers:
            self.assertEqual(provider["seeds"], EXPECTED_SEEDS, provider["stamp"])
            self.assertEqual(provider["broken"], [], provider["stamp"])
            self.assertEqual(provider["hits"], EXPECTED_SEEDS, provider["stamp"])
            self.assertEqual(provider["hit_rate"], 1.0, provider["stamp"])
            self.assertEqual(len(provider["per_seed"]), EXPECTED_SEEDS)

    def test_summary_rows_match_the_committed_results_json(self):
        for provider in self.summary["providers"]:
            stamp = provider["stamp"]
            results = load_json(EVIDENCE_DIR / stamp / "results.json")
            rows = {row["id"]: row for row in results["results"]}
            self.assertEqual(len(rows), EXPECTED_SEEDS)
            for recorded in provider["per_seed"]:
                row = rows[recorded["id"]]
                for field in ("surface", "run_exit", "broken", "hit", "forbid_hit"):
                    self.assertEqual(
                        recorded[field], row[field],
                        f"{stamp}/{recorded['id']}: {field} drifted",
                    )

    def test_committed_prose_reproduces_every_hit_verdict(self):
        # The current seed manifests are the 2026-11-29 corpus. Re-scoring the
        # recovered prose reproduces every hit/forbid verdict. The s04
        # matched-regex subset differs because that seed was rebaselined by
        # #1168 after the recovered run (documented in summary.limitations);
        # the verdict itself is unchanged.
        for provider in self.summary["providers"]:
            stamp = provider["stamp"]
            for recorded in provider["per_seed"]:
                seed = recorded["id"]
                manifest = load_json(INTERPRETATION_DIR / "seeds" / seed / "manifest.json")
                prose = (EVIDENCE_DIR / stamp / seed / "ai.txt").read_text()
                hit, _matched, forbid_hit = score_seed(manifest, prose)
                self.assertEqual(hit, recorded["hit"], f"{stamp}/{seed}: hit verdict")
                self.assertEqual(
                    sorted(forbid_hit), sorted(recorded["forbid_hit"]),
                    f"{stamp}/{seed}: forbid verdict",
                )

    def test_inventory_matches_the_documented_shape(self):
        # The README documents ai.txt + as-run workflow for every seed, and
        # run.stderr.log + report.md only for report-surface seeds; the four
        # dry-run seeds must not claim run/report artifacts.
        for provider in self.summary["providers"]:
            stamp = provider["stamp"]
            for recorded in provider["per_seed"]:
                seed_dir = EVIDENCE_DIR / stamp / recorded["id"]
                self.assertTrue((seed_dir / "ai.txt").is_file(), recorded["id"])
                self.assertTrue((seed_dir / "workflow.oxoflow").is_file(), recorded["id"])
                if recorded["surface"] == "dry-run":
                    self.assertFalse(
                        (seed_dir / "run.stderr.log").exists(), recorded["id"]
                    )
                    self.assertFalse((seed_dir / "report.md").exists(), recorded["id"])
                else:
                    self.assertTrue(
                        (seed_dir / "run.stderr.log").is_file(), recorded["id"]
                    )
                    self.assertTrue((seed_dir / "report.md").is_file(), recorded["id"])

    def test_per_seed_evidence_exists_and_is_sanitized(self):
        for provider in self.summary["providers"]:
            stamp = provider["stamp"]
            for recorded in provider["per_seed"]:
                seed_dir = EVIDENCE_DIR / stamp / recorded["id"]
                for name in ("ai.txt", "workflow.oxoflow"):
                    path = seed_dir / name
                    self.assertTrue(path.is_file(), f"missing {path}")
                    self.assertGreater(path.stat().st_size, 0, f"empty {path}")
                for path in seed_dir.iterdir():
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

    def test_recovered_identity_is_honest_about_missing_binary_hash(self):
        binary = self.summary["binary"]
        self.assertEqual(binary["reported_version"], "0.18.1")
        self.assertEqual(
            binary["reported_git_sha"], "35682915de38b405fdb839d98c5a604e9a545cef"
        )
        self.assertIsNone(binary["sha256"])
        self.assertIn("not retained", binary["note"])
        self.assertIn("does not resolve to a commit", binary["note"])
        self.assertEqual(self.summary["origin"], "recovered")
        self.assertIn("2026-09-13", self.summary["run_date"])


if __name__ == "__main__":
    unittest.main()
