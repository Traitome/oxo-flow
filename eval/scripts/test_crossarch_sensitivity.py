#!/usr/bin/env python3
"""Unit tests for the post-hoc #1397 / #1166 effective-unit sensitivity.

Runs under `make eval-tests`. The sensitivity module is loaded by path
because its filename is a script. The committed results and sensitivity
JSONs are both inputs: a regression here means the report's numbers no
longer match the committed evidence.
"""

import importlib.util
import json
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
SENSITIVITY_PATH = REPO / "scripts/cross-arch-provenance-governed-sensitivity.py"
RESULTS_PATH = "docs/superpowers/audits/data/crossarch-1397/crossarch-results.json"
COMMITTED_PATH = REPO / "docs/superpowers/audits/data/crossarch-1397/crossarch-sensitivity.json"

_spec = importlib.util.spec_from_file_location("crossarch_sensitivity", SENSITIVITY_PATH)
sensitivity = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(sensitivity)

ANALYZE = sensitivity.load_analysis_module()


def load_results():
    with open(REPO / RESULTS_PATH, encoding="utf-8") as handle:
        return json.load(handle)


def synthetic_results(artifact_states, class_states):
    artifacts = []
    for name, identical in artifact_states.items():
        artifacts.append(
            {"artifact": name, "class": name.split("/", 1)[0], "identical": identical}
        )
    classes = {}
    for name, (total, identical) in class_states.items():
        classes[name] = {"total": total, "identical": identical}
    distinct = sum(1 for value in artifact_states.values() if value)
    return {
        "interval": {"tau_ARCH": 0.8},
        "artifacts": artifacts,
        "primary_endpoint": {"total": len(artifacts), "identical": distinct},
        "classes": classes,
        "decision": {"category": "POSITIVE", "rule_step": "synthetic"},
    }


class CommittedEvidenceTest(unittest.TestCase):
    def test_committed_sensitivity_regenerates_byte_identically(self):
        results = load_results()
        computed = sensitivity.compute(
            results, ANALYZE, source_path=RESULTS_PATH
        )
        committed = json.loads(COMMITTED_PATH.read_text(encoding="utf-8"))
        self.assertEqual(computed, committed)

    def test_artifact_unit_is_the_frozen_positive(self):
        computed = sensitivity.compute(load_results(), ANALYZE)
        row = computed["units"]["artifact_pre_registered"]
        self.assertEqual((row["n"], row["identical"]), (24, 24))
        self.assertAlmostEqual(row["ci_lower"], 0.8575264022774753, places=12)
        self.assertEqual(row["interval_category"], "POSITIVE")

    def test_workflow_and_class_units_are_below_tau(self):
        computed = sensitivity.compute(load_results(), ANALYZE)
        workflow = computed["units"]["workflow_post_hoc"]
        klass = computed["units"]["class_post_hoc"]
        self.assertEqual((workflow["n"], workflow["identical"]), (2, 2))
        self.assertEqual((klass["n"], klass["identical"]), (8, 8))
        self.assertAlmostEqual(workflow["ci_lower"], 0.025 ** (1 / 2), places=12)
        self.assertAlmostEqual(
            klass["ci_lower"], 0.025 ** (1 / 8), places=12
        )
        self.assertLess(workflow["ci_lower"], 0.80)
        self.assertLess(klass["ci_lower"], 0.80)
        self.assertEqual(workflow["interval_category"], "INCONCLUSIVE")
        self.assertEqual(klass["interval_category"], "INCONCLUSIVE")

    def test_committed_sensitivity_asserts_the_frozen_decision(self):
        committed = json.loads(COMMITTED_PATH.read_text(encoding="utf-8"))
        self.assertTrue(committed["post_hoc"])
        self.assertTrue(committed["frozen_decision_unchanged"])
        self.assertEqual(committed["recorded_decision"]["category"], "POSITIVE")
        self.assertIn("not population-precision estimates", committed["interpretation"])


class SyntheticTest(unittest.TestCase):
    def test_one_differing_artifact_breaks_a_workflow_unit(self):
        artifacts = {}
        for index in range(24):
            artifacts["wf-%d/a%02d.txt" % (index // 12, index)] = index != 0
        classes = {"class-%d" % index: (3, 3) for index in range(8)}
        classes["class-0"] = (3, 2)
        results = synthetic_results(artifacts, classes)
        computed = sensitivity.compute(results, ANALYZE)
        self.assertEqual(computed["units"]["artifact_pre_registered"]["identical"], 23)
        self.assertEqual(computed["units"]["workflow_post_hoc"]["identical"], 1)
        self.assertEqual(computed["units"]["workflow_post_hoc"]["n"], 2)
        self.assertEqual(computed["units"]["class_post_hoc"]["identical"], 7)
        self.assertEqual(
            computed["units"]["artifact_pre_registered"]["interval_category"],
            "INCONCLUSIVE",
        )

    def test_recorded_primary_disagreement_fails_closed(self):
        results = synthetic_results({"wf/a.txt": True}, {"wf": (1, 1)})
        results["primary_endpoint"]["identical"] = 0
        with self.assertRaises(SystemExit):
            sensitivity.compute(results, ANALYZE)

    def test_empty_artifacts_fail_closed(self):
        results = synthetic_results({}, {})
        with self.assertRaises(SystemExit):
            sensitivity.compute(results, ANALYZE)


if __name__ == "__main__":
    unittest.main()
