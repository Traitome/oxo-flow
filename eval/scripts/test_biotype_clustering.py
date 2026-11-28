#!/usr/bin/env python3
"""Unit tests for the post-hoc #1163 clustering sensitivity.

Runs under `make eval-tests`. The clustering module is loaded by path
because its filename is a script. The committed results and clustering
JSONs are both inputs: a regression here means the report's numbers no
longer match the committed evidence.
"""

import importlib.util
import json
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
CLUSTERING_PATH = REPO / "scripts/biotype-truthset-clustering.py"
RESULTS_PATH = "docs/superpowers/audits/data/biotype-truthset-governed-results.json"
COMMITTED_PATH = REPO / "docs/superpowers/audits/data/biotype-truthset-governed-clustering.json"

_spec = importlib.util.spec_from_file_location("biotype_clustering", CLUSTERING_PATH)
clustering = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(clustering)

ANALYZE = clustering.load_analysis_module()


def load_results():
    with open(REPO / RESULTS_PATH, encoding="utf-8") as handle:
        return json.load(handle)


class CommittedEvidenceTest(unittest.TestCase):
    def test_committed_clustering_regenerates_byte_identically(self):
        computed = clustering.compute(
            load_results(), ANALYZE, REPO, source_path=RESULTS_PATH
        )
        committed = json.loads(COMMITTED_PATH.read_text(encoding="utf-8"))
        self.assertEqual(computed, committed)

    def test_case_unit_is_the_frozen_positive(self):
        computed = clustering.compute(load_results(), ANALYZE, REPO)
        row = computed["units"]["case_pre_registered"]
        self.assertEqual((row["n"], row["false_accepts"]), (83, 0))
        self.assertAlmostEqual(row["ci_upper"], 0.043471152166148386, places=12)
        self.assertEqual(row["interval_category"], "POSITIVE")
        self.assertFalse(row["below_frozen_n_min"])

    def test_cluster_units_do_not_clear_tau(self):
        computed = clustering.compute(load_results(), ANALYZE, REPO)
        format_sets = computed["units"]["format_set_post_hoc"]
        codes = computed["units"]["blocking_code_post_hoc"]
        self.assertEqual((format_sets["n"], format_sets["false_accepts"]), (55, 0))
        self.assertEqual((codes["n"], codes["false_accepts"]), (7, 0))
        self.assertAlmostEqual(
            format_sets["ci_upper"], 0.06487076082567, places=12
        )
        self.assertAlmostEqual(codes["ci_upper"], 0.4096163972249087, places=12)
        self.assertEqual(format_sets["interval_category"], "INCONCLUSIVE")
        self.assertEqual(codes["interval_category"], "INCONCLUSIVE")
        self.assertTrue(format_sets["below_frozen_n_min"])
        self.assertTrue(codes["below_frozen_n_min"])

    def test_largest_cluster_is_type_001(self):
        computed = clustering.compute(load_results(), ANALYZE, REPO)
        largest = computed["clusters"]["largest"]
        self.assertEqual((largest["code"], largest["cases"]), ("TYPE-001", 39))
        self.assertAlmostEqual(largest["share_of_reject_cases"], 39 / 83, places=12)

    def test_include_tokens_are_resolved(self):
        tokens = clustering.read_case_formats(
            REPO
            / "tests/truthset/biotype/governed/g082_include_bam_to_vcf_consumer.oxoflow",
            frozenset(),
        )
        self.assertIn("BAM", tokens)
        self.assertIn("VCF", tokens)

    def test_one_false_accept_marks_its_clusters(self):
        results = load_results()
        for case in results["cases"]:
            if case["expected"] == "reject":
                case["actual"] = "accept"
                break
        results["primary"]["false_accepts"] = 1
        computed = clustering.compute(results, ANALYZE, REPO)
        self.assertEqual(computed["units"]["case_pre_registered"]["false_accepts"], 1)
        self.assertEqual(
            computed["units"]["blocking_code_post_hoc"]["false_accepts"], 1
        )
        self.assertEqual(
            computed["units"]["format_set_post_hoc"]["false_accepts"], 1
        )

        # Restore nothing: load_results() returns a fresh object per call, but
        # assert the committed evidence was not mutated on disk.
        on_disk = load_results()
        self.assertEqual(on_disk["primary"]["false_accepts"], 0)

    def test_tampered_primary_fails_closed(self):
        results = load_results()
        results["primary"]["false_accepts"] = 1
        with self.assertRaises(SystemExit):
            clustering.compute(results, ANALYZE, REPO)

    def test_missing_case_file_fails_closed(self):
        results = load_results()
        results["cases"][0]["case"] = "tests/truthset/biotype/does-not-exist.oxoflow"
        with self.assertRaises(SystemExit):
            clustering.compute(results, ANALYZE, REPO)


if __name__ == "__main__":
    unittest.main()
