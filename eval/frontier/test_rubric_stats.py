"""Provider-free tests for the rubric reliability statistics (#1445 L4).

Pins Cohen's kappa, ICC(2,1) absolute agreement (including its distinction
from the ICC(3,1) consistency variant), the percentile bootstrap seed, the
Wilcoxon test, and the per-arm/per-generator analysis.
"""

import unittest

import rubric_stats as rst
from rubric_test_support import _rating, _ratings_for


class StatisticsTests(unittest.TestCase):
    def test_kappa_hand_computed_fixture(self):
        # po = 3/4; pe = (2/4)(1/4) + (2/4)(3/4) = 0.5;
        # kappa = (0.75 - 0.5) / (1 - 0.5) = 0.5.
        kappa = rst.cohen_kappa(
            [True, True, False, False],
            [True, False, False, False],
        )
        self.assertAlmostEqual(kappa, 0.5)

    def test_kappa_perfect_agreement_is_one(self):
        self.assertAlmostEqual(
            rst.cohen_kappa([True, False, True], [True, False, True]), 1.0
        )
        self.assertAlmostEqual(
            rst.cohen_kappa([True, True], [True, True]), 1.0
        )

    def test_kappa_constant_disagreement_is_zero(self):
        self.assertAlmostEqual(
            rst.cohen_kappa([True, True], [False, False]), 0.0
        )

    def test_icc_perfect_agreement_is_one(self):
        values = [10.0, 20.0, 30.0, 40.0]
        self.assertAlmostEqual(rst.icc_2_1(values, values), 1.0)

    def test_icc_disagreement_is_lower(self):
        agreement = rst.icc_2_1(
            [10.0, 20.0, 30.0, 40.0], [10.0, 20.0, 30.0, 40.0]
        )
        disagreement = rst.icc_2_1(
            [10.0, 20.0, 30.0, 40.0], [40.0, 30.0, 20.0, 10.0]
        )
        self.assertIsNotNone(disagreement)
        self.assertLess(disagreement, agreement)
        self.assertLess(disagreement, 0.0)

    def test_bootstrap_ci_is_deterministic(self):
        samples = [1.0, 2.0, 3.0, 4.0, 5.0]
        first = rst.percentile_bootstrap_ci(samples, lambda draw: sum(draw) / len(draw), seed=5)
        second = rst.percentile_bootstrap_ci(samples, lambda draw: sum(draw) / len(draw), seed=5)
        self.assertEqual(first, second)

    def test_wilcoxon_all_positive_differences(self):
        result = rst.wilcoxon_signed_rank([2, 3, 4, 5, 6, 7])
        self.assertEqual(result["n_differences"], 6)
        self.assertEqual(result["w_plus"], 21)
        self.assertLess(result["p_value"], 0.05)

    def test_wilcoxon_drops_zero_differences(self):
        result = rst.wilcoxon_signed_rank([0, 0, 0])
        self.assertEqual(result["n_differences"], 0)
        self.assertIsNone(result["p_value"])


class ReliabilityTests(unittest.TestCase):
    def test_perfect_agreement_meets_the_floor(self):
        ratings = _ratings_for(["i1", "i2", "i3"], {
            "unconstrained": 10,
            "syntax-only": 18,
            "full-contract": 22,
        })
        # Act
        reliability = rst.compute_reliability(ratings)
        # Assert
        self.assertEqual(reliability["n_workflows"], 27)
        self.assertAlmostEqual(reliability["kappa"], 1.0)
        self.assertAlmostEqual(reliability["icc_2_1"], 1.0)
        self.assertTrue(reliability["floor_met"])

    def test_systematic_disagreement_is_below_the_floor(self):
        ratings = []
        totals = {
            "unconstrained": [20, 20, 10, 10],
            "syntax-only": [10, 10, 20, 20],
            "full-contract": [20, 10, 20, 10],
        }
        for arm, values in totals.items():
            for index, total in enumerate(values):
                ratings.append(_rating(f"i{index}", arm, "DeepSeek", "GLM", total))
                ratings.append(
                    _rating(f"i{index}", arm, "DeepSeek", "Qwen", 25 - total)
                )
        # Act
        reliability = rst.compute_reliability(ratings)
        # Assert
        self.assertLess(reliability["kappa"], rst.KAPPA_FLOOR)
        self.assertFalse(reliability["floor_met"])

    def test_workflow_missing_a_rater_is_excluded(self):
        ratings = [
            _rating("i1", "unconstrained", "DeepSeek", "GLM", 20),
            _rating("i2", "unconstrained", "DeepSeek", "GLM", 20),
            _rating("i2", "unconstrained", "DeepSeek", "Qwen", 18),
        ]
        reliability = rst.compute_reliability(ratings)
        self.assertEqual(reliability["n_workflows"], 1)
        self.assertFalse(reliability["floor_met"])




class AnalysisTests(unittest.TestCase):
    def test_per_arm_and_paired_statistics_on_synthetic_scores(self):
        # Arrange: every workflow in arm A totals 10, B 15, C 20.
        ratings = _ratings_for(["i1", "i2", "i3", "i4"], {
            "unconstrained": 10,
            "syntax-only": 15,
            "full-contract": 20,
        })
        # Act
        analysis = rst.compute_analysis(ratings)
        # Assert
        self.assertEqual(analysis["label"], "exploratory")
        self.assertEqual(analysis["analysis_set"]["n_complete_workflows"], 36)
        self.assertEqual(analysis["per_arm"]["unconstrained"]["n"], 12)
        self.assertEqual(analysis["per_arm"]["unconstrained"]["mean"], 10.0)
        for name, expected in (
            ("A_vs_B", 5.0), ("B_vs_C", 5.0), ("A_vs_C", 10.0)
        ):
            stats = analysis["paired"][name]
            self.assertEqual(stats["n_pairs"], 4)
            self.assertEqual(stats["median_difference"], expected)
            self.assertEqual(stats["difference"], "right - left")


class IccAbsoluteAgreementTests(unittest.TestCase):
    # A constant rater offset: ICC(3,1) consistency would be 1.0, while the
    # absolute-agreement ICC(2,1) is 70/106 here. This pins the denominator
    # ms_rows + (k-1) * ms_error against a consistency-only implementation.
    LEFT = [float(i) for i in range(1, 21)]
    RIGHT = [value + 6 for value in LEFT]

    def test_icc_2_1_is_absolute_agreement_not_consistency(self):
        # Act
        value = rst.icc_2_1(self.LEFT, self.RIGHT)
        # Assert
        self.assertAlmostEqual(value, 70 / 106, places=6)
        self.assertNotAlmostEqual(value, 1.0, places=6)

    def test_reliability_floor_uses_icc_2_1(self):
        # Arrange: kappa 0.444 (< 0.6) and ICC(2,1) 0.660 (< 0.7); using the
        # consistency ICC(3,1) = 1.0 would incorrectly pass the floor.
        ratings = []
        for index, (left, right) in enumerate(zip(self.LEFT, self.RIGHT)):
            ratings.append(
                _rating(f"i{index}", "unconstrained", "DeepSeek", "GLM", left)
            )
            ratings.append(
                _rating(f"i{index}", "unconstrained", "DeepSeek", "Qwen", right)
            )
        # Act
        reliability = rst.compute_reliability(ratings)
        # Assert
        self.assertAlmostEqual(reliability["icc_2_1"], 70 / 106, places=6)
        self.assertLess(reliability["kappa"], 0.6)
        self.assertFalse(reliability["floor_met"])


class BootstrapSeedTests(unittest.TestCase):
    LEFT = [10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21]
    RIGHT = [11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22]

    def _ratings(self):
        ratings = []
        for index, (left, right) in enumerate(zip(self.LEFT, self.RIGHT)):
            ratings.append(
                _rating(f"i{index}", "unconstrained", "DeepSeek", "GLM", left)
            )
            ratings.append(
                _rating(f"i{index}", "unconstrained", "DeepSeek", "Qwen", right)
            )
        return ratings

    def test_bootstrap_seed_controls_the_resample_stream(self):
        # Act
        ratings = self._ratings()
        first = rst.compute_reliability(ratings, seed=20261202)
        same = rst.compute_reliability(ratings, seed=20261202)
        other = rst.compute_reliability(ratings, seed=7)
        # Assert: the recorded seed really drives the bootstrap stream.
        self.assertEqual(first["kappa_95ci"], same["kappa_95ci"])
        self.assertEqual(first["icc_2_1_95ci"], same["icc_2_1_95ci"])
        self.assertNotEqual(first["icc_2_1_95ci"], other["icc_2_1_95ci"])
        self.assertEqual(first["bootstrap"]["seed"], 20261202)
        self.assertEqual(first["bootstrap"]["resamples"], 2000)
