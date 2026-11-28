import json
import math
import tempfile
import unittest
from pathlib import Path

import statistical_report
from statistical_report import (
    AnalysisError,
    analyze_arms,
    chi2_p_value_df1,
    erfc_approx,
    generate_synthetic_benchmark_dataset,
    holm_adjust_p_values,
    intent_level_sensitivity,
    load_benchmark_results,
    mcnemar_exact,
    mcnemar_test,
    pass_at_k,
    render_markdown_report,
    validate_paired_dataset,
)


class StatisticalReportTests(unittest.TestCase):
    def test_synthetic_report_is_explicitly_noninferential(self):
        report = analyze_arms(generate_synthetic_benchmark_dataset(4))
        markdown = render_markdown_report(report)
        self.assertFalse(report["inferential"])
        self.assertIn("NOT EXPERIMENTAL EVIDENCE", markdown)
        self.assertNotIn("demonstrates statistically superior", markdown)

    def test_loader_preserves_pairing_identity(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            runs = []
            for variant in ("unconstrained", "syntax-only", "full-contract"):
                runs.append(
                    {
                        "variant": variant,
                        "intent_id": "rna-seq",
                        "seed": 3,
                        "model": "test-model",
                        "success": variant != "unconstrained",
                        "input_tokens": 10,
                        "output_tokens": 5,
                        "est_cost_usd": 0.1,
                    }
                )
            (root / "results.json").write_text(json.dumps({"runs": runs}))
            dataset = load_benchmark_results(root)
            self.assertEqual(validate_paired_dataset(dataset), [("test-model", "rna-seq", 3)])
            self.assertEqual(dataset["arm_b"][0]["intent_id"], "rna-seq")

    def test_loader_rejects_missing_pairing_identity(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "results.json").write_text(
                json.dumps(
                    {
                        "runs": [
                            {
                                "variant": "unconstrained",
                                "success": True,
                                "model": "m",
                            }
                        ]
                    }
                )
            )
            dataset = load_benchmark_results(root)
            with self.assertRaises(AnalysisError):
                validate_paired_dataset(dataset)

    def test_unpaired_arms_fail_closed(self):
        dataset = generate_synthetic_benchmark_dataset(3)
        dataset["arm_b"] = dataset["arm_b"][:-1]
        with self.assertRaisesRegex(AnalysisError, "not paired"):
            analyze_arms(dataset)

    def test_duplicate_cell_fails_closed(self):
        dataset = generate_synthetic_benchmark_dataset(2)
        dataset["arm_c"].append(dict(dataset["arm_c"][0]))
        with self.assertRaisesRegex(AnalysisError, "duplicate paired cell"):
            validate_paired_dataset(dataset)

    def test_pass_at_k_empty_set_fails_closed(self):
        # Regression: the `n - c < k` shortcut used to run before the domain
        # guard, so an empty set estimated pass@1 as 1.0 instead of 0.0.
        self.assertEqual(pass_at_k(0, 0, 1), 0.0)

    def test_pass_at_k_k_exceeding_n_fails_closed(self):
        self.assertEqual(pass_at_k(2, 2, 3), 0.0)


class FormulaOracleTests(unittest.TestCase):
    """Known-value oracles for the analysis math itself (textbook definitions).

    The pairing/plumbing tests above cannot catch a silently wrong formula;
    these assert parsed known values with justified tolerances.
    """

    def test_erfc_approx_tracks_math_erfc_within_abramowitz_bound(self):
        # Abramowitz & Stegun 7.1.26 guarantees |error| <= 1.5e-7 for x >= 0;
        # the module's negative branch is the exact identity erfc(-x) = 2 - erfc(x).
        for x in (0.0, 0.5, 1.0, 1.5, 2.0, 3.0, -1.0):
            self.assertLessEqual(abs(erfc_approx(x) - math.erfc(x)), 1.5e-7, f"x={x}")
        # Relative error on the p-value range that survives a 0.05 gate.
        for x in (0.5, 1.0, 1.5, 2.0, 3.0):
            self.assertLess(abs(erfc_approx(x) - math.erfc(x)) / math.erfc(x), 1e-3, f"x={x}")

    def test_mcnemar_textbook_small_sample_with_continuity_correction(self):
        # b=1, c=9 discordant pairs (plus 5/3 concordant). The module applies
        # the Edwards continuity correction documented in its docstring:
        # chi2 = ((|b-c|-1)^2)/(b+c) = (8-1)^2/10 = 4.9. (The UNcorrected
        # statistic would be 6.4 with p~0.011; that mapping is asserted on
        # chi2_p_value_df1 directly below.)
        arm1 = [True] * 9 + [False] * 1 + [True] * 5 + [False] * 3
        arm2 = [False] * 9 + [True] * 1 + [True] * 5 + [False] * 3
        res = mcnemar_test(arm1, arm2)
        self.assertEqual((res["a"], res["b"], res["c"], res["d"]), (5, 1, 9, 3))
        self.assertEqual(res["chi2"], 4.9)
        # p = erfc(sqrt(chi2/2)); the approximation may deviate from
        # math.erfc by at most the A&S 7.1.26 bound.
        self.assertAlmostEqual(res["p_value"], math.erfc(math.sqrt(4.9 / 2)), delta=1.5e-7)
        self.assertLess(res["p_value"], 0.05)
        self.assertTrue(res["significant"])
        self.assertEqual(res["odds_ratio"], round(1 / 9, 3))

    def test_chi2_to_p_matches_df1_survival_function(self):
        # chi2_p_value_df1(x) must be erfc(sqrt(x/2)); 6.4 -> ~0.0114 is the
        # classic uncorrected McNemar value for b=1/c=9.
        self.assertAlmostEqual(chi2_p_value_df1(6.4), math.erfc(math.sqrt(6.4 / 2)), delta=1.5e-7)
        self.assertAlmostEqual(chi2_p_value_df1(6.4), 0.0114, places=3)
        self.assertEqual(chi2_p_value_df1(0.0), 1.0)

    def test_pass_at_k_matches_hand_computed_unbiased_estimator(self):
        # Chen et al. (HumanEval) unbiased estimator, cross-checked against the
        # exact combinatorial form 1 - C(n-c, k)/C(n, k).
        self.assertEqual(pass_at_k(5, 2, 2), 0.7)  # 1 - (3/5)(2/4)
        self.assertAlmostEqual(
            pass_at_k(10, 3, 3), 1 - math.comb(7, 3) / math.comb(10, 3), places=12
        )
        self.assertAlmostEqual(pass_at_k(10, 3, 3), 17 / 24, places=12)
        # Degenerate shapes: all-correct is a certain pass, none-correct a
        # certain fail at any k.
        self.assertEqual(pass_at_k(10, 10, 4), 1.0)
        self.assertEqual(pass_at_k(7, 0, 3), 0.0)

    def test_holm_step_down_known_ordering_monotonicity_and_cap(self):
        comparisons = {
            "strong": {"p_value": 0.01},
            "moderate": {"p_value": 0.04},
            "null": {"p_value": 0.90},
        }
        holm_adjust_p_values(comparisons)
        # m - rank multipliers: 3*0.01, 2*0.04, 1*0.90.
        self.assertEqual(comparisons["strong"]["p_value_holm"], 0.03)
        self.assertEqual(comparisons["moderate"]["p_value_holm"], 0.08)
        self.assertEqual(comparisons["null"]["p_value_holm"], 0.9)
        self.assertTrue(comparisons["strong"]["significant"])
        self.assertFalse(comparisons["moderate"]["significant"])
        self.assertFalse(comparisons["null"]["significant"])
        # Raw p-values are kept alongside the adjusted ones.
        self.assertEqual(comparisons["strong"]["p_value"], 0.01)

        # 2*0.012 = 0.024 would undercut the first adjusted value (0.03);
        # the step-down running maximum must enforce monotonicity, and the
        # 1.0 cap must hold for multipliers that overflow.
        comparisons = {
            "a": {"p_value": 0.01},
            "b": {"p_value": 0.012},
            "c": {"p_value": 0.50},
        }
        holm_adjust_p_values(comparisons)
        self.assertEqual(comparisons["a"]["p_value_holm"], 0.03)
        self.assertEqual(comparisons["b"]["p_value_holm"], 0.03)
        self.assertEqual(comparisons["c"]["p_value_holm"], 0.5)


class ArmsAblationHarnessTests(unittest.TestCase):
    """Issue #1315: the harness must emit exactly the three pre-registered arms
    and the analysis must pair them (plan:109-111). Today's regressions were a
    two-variant taxonomy and a ``--profile full`` knob that silently recorded
    the cli variant, so arm_c was never populated.
    """

    def test_harness_emits_exactly_three_arm_variants(self):
        import run_eval

        self.assertEqual(
            list(run_eval.ARMS),
            ["unconstrained", "syntax-only", "full-contract"],
        )
        # The variants the loader recognises must equal the harness's arms:
        # derived, not hand-copied (reuse-never-retype).
        from statistical_report import load_benchmark_results as _load

        source = Path(statistical_report.__file__).read_text()
        for variant in run_eval.ARMS:
            self.assertIn(f'"{variant}"', source)
        # The retired two-variant names must be gone from the mapping.
        for retired in ("naive-prompt", "cli", "full"):
            self.assertNotIn(f'"{retired}":', source)

    def test_analyze_arms_pairs_abc_on_synthetic_matched_set(self):
        report = analyze_arms(generate_synthetic_benchmark_dataset(6))
        for arm in ("arm_a", "arm_b", "arm_c"):
            self.assertIn(arm, report["metrics"])
            self.assertEqual(report["metrics"][arm]["total_samples"], 6)

    def test_loader_fails_loudly_on_unknown_arm_variant(self):
        # Guard: ``--profile full`` used to leave the recorded variant as the
        # cli name, silently starving arm_c. A variant outside the three arms
        # must now abort, never skip.
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "results.json").write_text(
                json.dumps(
                    {
                        "runs": [
                            {
                                "variant": "full",
                                "intent_id": "rna-seq",
                                "seed": 1,
                                "model": "m",
                                "success": True,
                            }
                        ]
                    }
                )
            )
            with self.assertRaisesRegex(AnalysisError, "unknown variant"):
                load_benchmark_results(root)

    def test_loader_fails_loudly_when_an_arm_is_empty(self):
        # A matched file that carries only Arm A must not silently yield an
        # empty arm_b/arm_c and a fail-closed report from the wrong layer.
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "results.json").write_text(
                json.dumps(
                    {
                        "runs": [
                            {
                                "variant": "unconstrained",
                                "intent_id": "rna-seq",
                                "seed": 1,
                                "model": "m",
                                "success": True,
                            }
                        ]
                    }
                )
            )
            dataset = load_benchmark_results(root)
            with self.assertRaisesRegex(AnalysisError, "arm_b has no benchmark runs"):
                validate_paired_dataset(dataset)


class ArmFeedbackToggleTests(unittest.TestCase):
    """Golden check: the Arm B / Arm C split must be an ACTUAL feedback toggle.

    Arm B (``syntax-only``) omits ``--ai-contract-feedback``; Arm C
    (``full-contract``) enables it. The engine flag is the only difference,
    so the harness source must wire it by variant, not by label.
    """

    def test_full_contract_enables_contract_feedback_flag(self):
        import run_eval

        source = Path(run_eval.__file__).read_text()
        self.assertIn('"--ai-contract-feedback"', source)
        # The flag is added only for the full-contract (Arm C) variant.
        self.assertIn('variant == "full-contract"', source)

    def test_contract_feedback_flag_is_opt_in_default_off(self):
        # The engine default (no flag) is Arm B; the flag must be added only
        # for Arm C, else Arm B and Arm C collapse into one measurement.
        import run_eval

        source = Path(run_eval.__file__).read_text()
        # The base command (shared by both CLI arms) does NOT carry the flag.
        shared = next(
            line for line in source.splitlines()
            if line.strip().startswith('cmd = [binary, "template"')
        )
        self.assertNotIn("--ai-contract-feedback", shared)
        # The flag appears exactly once, inside the full-contract branch.
        self.assertEqual(source.count('"--ai-contract-feedback"'), 1)


class ExactMcNemarTests(unittest.TestCase):
    """Known-value oracles for the exact (binomial) McNemar test (#1395)."""

    def _paired(self, first_only, second_only):
        # b = first_only/second pass? Build (arm1, arm2) pairs:
        # first_only pairs are (True, False) -> c; second_only are (False, True) -> b.
        arm1 = [True] * first_only + [False] * second_only
        arm2 = [False] * first_only + [True] * second_only
        return arm1, arm2

    def test_known_two_sided_exact_values(self):
        # Prior non-governed run: B vs C had 12 vs 2 discordant pairs.
        res = mcnemar_exact(*self._paired(first_only=12, second_only=2))
        self.assertEqual((res["b"], res["c"], res["discordant"]), (2, 12, 14))
        self.assertAlmostEqual(res["p_value_exact"], 0.012939, places=6)

        # 1 vs 9: 2*(C(10,0)+C(10,1))/2^10 = 22/1024.
        res = mcnemar_exact(*self._paired(first_only=1, second_only=9))
        self.assertAlmostEqual(res["p_value_exact"], 22 / 1024, places=12)

        # 0 vs 28: 2/2^28.
        res = mcnemar_exact(*self._paired(first_only=0, second_only=28))
        self.assertAlmostEqual(res["p_value_exact"], 2 / (2 ** 28), places=15)

    def test_symmetric_and_degenerate_cases(self):
        # Equal discordant counts cannot reject.
        res = mcnemar_exact(*self._paired(first_only=3, second_only=3))
        self.assertEqual(res["p_value_exact"], 1.0)
        # No discordant pairs -> p = 1.
        res = mcnemar_exact([True, False], [True, False])
        self.assertEqual(res["p_value_exact"], 1.0)

    def test_analyze_arms_reports_exact_and_holm_family(self):
        report = analyze_arms(generate_synthetic_benchmark_dataset(6))
        for comparison in report["comparisons"].values():
            self.assertIn("p_value_exact", comparison)
            self.assertIn("p_value_holm_exact", comparison)
            self.assertIsInstance(comparison["significant_exact"], bool)
            self.assertGreaterEqual(comparison["p_value_holm_exact"],
                                    comparison["p_value_exact"])
        self.assertEqual(set(report["intent_level_sensitivity"]),
                         {"all", "any", "majority"})

    def test_intent_level_sensitivity_collapses_seeds(self):
        dataset = {"evidence_mode": "measured_results", "inferential": True,
                   "source_files": [], "arm_a": [], "arm_b": [], "arm_c": []}
        # Two intents x two seeds: B always passes, C always fails, A always fails.
        for intent in ("i1", "i2"):
            for seed in (1, 2):
                for arm, passed in (("arm_a", False), ("arm_b", True), ("arm_c", False)):
                    dataset[arm].append({
                        "model": "m", "intent_id": intent, "seed": seed, "pass": passed,
                    })
        sensitivity = intent_level_sensitivity(dataset)
        for rule in ("all", "any", "majority"):
            comparison = sensitivity[rule]["arm_c_vs_arm_b"]
            # b = B-fail/C-pass, c = B-pass/C-fail: B always passes, C never does.
            self.assertEqual((comparison["b"], comparison["c"]), (0, 2))
            # N reduces to the number of intents (2): p = 2*(1/4) = 0.5.
            self.assertAlmostEqual(comparison["p_value_exact"], 0.5, places=12)


class VaguePopulationTests(unittest.TestCase):
    """The README reporting contract: vague cells never enter the primary.

    Regression: `analyze_arms` used to include the three deliberately vague
    intents in the McNemar comparisons and in every per-arm metric, while
    the README said they were reported separately. The primary is now the
    specified-intent population; the all-cells view is a labeled
    sensitivity and the vague cells get a descriptive-only table.
    """

    @staticmethod
    def _measured_dataset():
        dataset = {
            "evidence_mode": "measured_results",
            "inferential": True,
            "source_files": [],
            "arm_a": [],
            "arm_b": [],
            "arm_c": [],
        }
        # One specified cell where B and C both pass; one vague cell where
        # only C passes. The vague cell is the only discordant pair, so the
        # primary and sensitivity must disagree if the filter works.
        for intent_id, vague, b_pass in (
            ("specified", False, True),
            ("vague", True, False),
        ):
            for arm, passed in (
                ("arm_a", False),
                ("arm_b", b_pass),
                ("arm_c", True),
            ):
                dataset[arm].append({
                    "model": "m", "intent_id": intent_id, "seed": 1,
                    "pass": passed, "vague": vague, "tokens": 10, "cost": 0.01,
                })
        return dataset

    def test_vague_cells_are_excluded_from_primary_metrics_and_tests(self):
        report = analyze_arms(self._measured_dataset())
        self.assertEqual(report["paired_cells"], 1)
        for arm in ("arm_a", "arm_b", "arm_c"):
            self.assertEqual(report["metrics"][arm]["total_samples"], 1)
        comparison = report["comparisons"]["arm_c_vs_arm_b"]
        self.assertEqual((comparison["b"], comparison["c"]), (0, 0))
        self.assertEqual(comparison["p_value_exact"], 1.0)

    def test_vague_cells_are_reported_descriptively(self):
        report = analyze_arms(self._measured_dataset())
        vague = report["vague_only"]
        self.assertIsNotNone(vague)
        self.assertEqual(vague["arms"]["arm_a"]["pass_count"], 0)
        self.assertEqual(vague["arms"]["arm_b"]["pass_count"], 0)
        self.assertEqual(vague["arms"]["arm_c"]["pass_count"], 1)
        self.assertIn("never compared", vague["description"])

    def test_with_vague_sensitivity_includes_them_and_is_labeled(self):
        report = analyze_arms(self._measured_dataset())
        sensitivity = report["with_vague_sensitivity"]
        self.assertIsNotNone(sensitivity)
        self.assertIn("SENSITIVITY ONLY", sensitivity["description"])
        self.assertEqual(sensitivity["paired_cells"], 2)
        comparison = sensitivity["comparisons"]["arm_c_vs_arm_b"]
        self.assertEqual((comparison["b"], comparison["c"]), (1, 0))

    def test_markdown_labels_every_population(self):
        markdown = render_markdown_report(analyze_arms(self._measured_dataset()))
        self.assertIn("EXCLUDED from the primary", markdown)
        self.assertIn("Vague intents (descriptive only)", markdown)
        self.assertIn("Sensitivity: all cells including vague", markdown)

    def test_vague_only_dataset_has_no_primary_but_has_sensitivity(self):
        dataset = {
            "evidence_mode": "measured_results",
            "inferential": True,
            "source_files": [],
            "arm_a": [],
            "arm_b": [],
            "arm_c": [],
        }
        for arm in ("arm_a", "arm_b", "arm_c"):
            dataset[arm].append({
                "model": "m", "intent_id": "vague", "seed": 1,
                "pass": True, "vague": True, "tokens": 1, "cost": 0.0,
            })
        report = analyze_arms(dataset)
        self.assertEqual(report["metrics"], {})
        self.assertEqual(report["comparisons"], {})
        self.assertIn("vague-only", report["primary_unavailable"])
        self.assertEqual(
            report["with_vague_sensitivity"]["metrics"]["arm_a"]["total_samples"], 1
        )
        self.assertIn(
            "Primary analysis unavailable",
            render_markdown_report(report),
        )

    def test_exclude_vague_false_preserves_the_historical_all_cells_view(self):
        # posthoc_analysis.py selects its own populations (including the
        # vague-only subset), so it must still be able to analyze all cells.
        report = analyze_arms(self._measured_dataset(), exclude_vague=False)
        self.assertFalse(report["exclude_vague"])
        self.assertEqual(report["paired_cells"], 2)
        self.assertEqual(report["metrics"]["arm_a"]["total_samples"], 2)
        self.assertIsNone(report["vague_only"])
        self.assertIsNone(report["with_vague_sensitivity"])
        self.assertEqual(
            report["comparisons"]["arm_c_vs_arm_b"]["b"], 1
        )

    def test_loader_preserves_the_vague_flag(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            runs = [
                {
                    "variant": variant,
                    "intent_id": "vague",
                    "seed": 1,
                    "model": "test-model",
                    "success": True,
                    "vague": True,
                    "input_tokens": 1,
                    "output_tokens": 1,
                    "est_cost_usd": 0.0,
                }
                for variant in ("unconstrained", "syntax-only", "full-contract")
            ]
            (root / "results.json").write_text(json.dumps({"runs": runs}))
            dataset = load_benchmark_results(root)
        self.assertTrue(dataset["arm_a"][0]["vague"])


class SuccessDecompositionTests(unittest.TestCase):
    """Cumulative judge layers: (a) gates, (b) +fidelity, (c) +method guard."""

    @staticmethod
    def _dataset():
        dataset = {
            "evidence_mode": "measured_results",
            "inferential": True,
            "source_files": [],
            "arm_a": [],
            "arm_b": [],
            "arm_c": [],
        }
        # Three cells per arm:
        #  wgbs   gates ✓ fidelity ✓ guard ✗  (guard-only block)
        #  rnaseq gates ✓ fidelity ✗ guard ✓  (fidelity block)
        #  qc     gates ✓ fidelity ✓ guard ✓  (pass)
        cells = {
            "wgbs": (True, True, False, ["bwa"]),
            "rnaseq": (True, False, True, []),
            "qc": (True, True, True, []),
        }
        for arm in ("arm_a", "arm_b", "arm_c"):
            for intent_id, (gates, fidelity, guard, forbidden) in cells.items():
                dataset[arm].append({
                    "model": "m",
                    "intent_id": intent_id,
                    "seed": 1,
                    "gates_pass": gates,
                    "fidelity_pass": fidelity,
                    "method_guard_pass": guard,
                    "method_guard_reported": True,
                    "method_forbidden": forbidden,
                    "pass": gates and fidelity and guard,
                    "tokens": 10,
                    "cost": 0.01,
                })
        return dataset

    def test_layers_are_cumulative_and_guard_blocks_are_isolated(self):
        report = analyze_arms(self._dataset(), exclude_vague=False)
        for arm in ("arm_a", "arm_b", "arm_c"):
            decomposition = report["metrics"][arm]["success_decomposition"]
            layers = decomposition["layers"]
            self.assertEqual(layers["gates_only"]["pass_count"], 3)
            self.assertEqual(layers["gates_fidelity"]["pass_count"], 2)
            self.assertEqual(
                layers["gates_fidelity_method_guard"]["pass_count"], 1
            )
            self.assertEqual(decomposition["method_guard_blocked"], 1)
            self.assertEqual(decomposition["method_guard_reported"], 3)
            self.assertEqual(decomposition["forbidden_tools"], ["bwa"])
        self.assertEqual(report["judge"]["method_guard_reported_cells"], 9)
        self.assertEqual(report["judge"]["method_guard_unreported_cells"], 0)
        self.assertEqual(
            report["judge"]["primary_layer"], "gates_fidelity_method_guard"
        )

    def test_legacy_rows_without_a_guard_verdict_keep_layer_c_equal_to_b(self):
        dataset = self._dataset()
        for arm in ("arm_a", "arm_b", "arm_c"):
            for row in dataset[arm]:
                row.pop("method_guard_pass")
                row.pop("method_guard_reported")
                row.pop("method_forbidden")
                # Legacy judge: success == gates AND fidelity.
                row["pass"] = row["gates_pass"] and row["fidelity_pass"]
        report = analyze_arms(dataset, exclude_vague=False)
        decomposition = report["metrics"]["arm_b"]["success_decomposition"]
        layers = decomposition["layers"]
        self.assertEqual(layers["gates_fidelity"]["pass_count"], 2)
        self.assertEqual(
            layers["gates_fidelity_method_guard"]["pass_count"], 2
        )
        self.assertEqual(decomposition["method_guard_blocked"], 0)
        self.assertEqual(decomposition["method_guard_reported"], 0)
        self.assertEqual(report["judge"]["method_guard_reported_cells"], 0)
        self.assertEqual(report["judge"]["method_guard_unreported_cells"], 9)

    def test_markdown_renders_the_decomposition_and_its_limits(self):
        markdown = render_markdown_report(
            analyze_arms(self._dataset(), exclude_vague=False)
        )
        self.assertIn("Success decomposition (cumulative judge layers)", markdown)
        self.assertIn("(a) gates only", markdown)
        self.assertIn("(b) gates + fidelity", markdown)
        self.assertIn("(c) gates + fidelity + method guard", markdown)
        self.assertIn("Guard-only blocks", markdown)
        self.assertIn("does not certify scientific", markdown)

    def test_markdown_labels_legacy_rows_that_have_no_guard_verdict(self):
        dataset = self._dataset()
        for arm in ("arm_a", "arm_b", "arm_c"):
            for row in dataset[arm]:
                row.pop("method_guard_pass")
                row.pop("method_guard_reported")
                row.pop("method_forbidden")
                row["pass"] = row["gates_pass"] and row["fidelity_pass"]
        markdown = render_markdown_report(
            analyze_arms(dataset, exclude_vague=False)
        )
        self.assertIn("legacy judge v1 data", markdown)
        self.assertIn("layer (c) equals layer (b)", markdown)


class HistoricalV1RegressionTests(unittest.TestCase):
    """The committed 2026-11-28 analysis must not change under v2 judging.

    Re-derives the all-cells statistics from the committed sanitized
    manifest and requires exact equality with the committed stats artifact
    (pass counts, raw/Edwards/exact/Holm p-values, discordant pairs). The
    v2 method guard must be a no-op on these legacy rows (no row carries a
    guard verdict; layer c equals layer b).
    """

    @staticmethod
    def _committed():
        repo = Path(__file__).resolve().parents[2]
        data = repo / "docs" / "superpowers" / "audits" / "data"
        results = data / "ai-synthesis-ablation-governed-2026-11-28-results.json"
        stats = data / "ai-synthesis-ablation-governed-2026-11-28-stats.json"
        with tempfile.TemporaryDirectory() as tmp:
            (Path(tmp) / "results.json").write_bytes(results.read_bytes())
            dataset = load_benchmark_results(Path(tmp))
        return dataset, json.loads(stats.read_text())

    def test_recomputation_matches_the_committed_all_cells_statistics(self):
        dataset, committed = self._committed()
        report = analyze_arms(dataset, exclude_vague=False)
        for arm in ("arm_a", "arm_b", "arm_c"):
            self.assertEqual(
                report["metrics"][arm]["pass_count"],
                committed["metrics"][arm]["pass_count"],
                arm,
            )
            self.assertEqual(
                report["metrics"][arm]["total_samples"],
                committed["metrics"][arm]["total_samples"],
                arm,
            )
        for pair, expected in committed["comparisons"].items():
            actual = report["comparisons"][pair]
            for key in ("b", "c", "p_value", "p_value_exact",
                        "p_value_holm", "p_value_holm_exact"):
                self.assertEqual(actual[key], expected[key], f"{pair}.{key}")

    def test_legacy_rows_are_not_retroactively_guarded(self):
        dataset, _ = self._committed()
        report = analyze_arms(dataset, exclude_vague=False)
        for arm in ("arm_a", "arm_b", "arm_c"):
            decomposition = report["metrics"][arm]["success_decomposition"]
            self.assertEqual(decomposition["method_guard_blocked"], 0, arm)
            self.assertEqual(decomposition["method_guard_reported"], 0, arm)
            self.assertEqual(
                decomposition["layers"]["gates_fidelity"]["pass_count"],
                decomposition["layers"]
                ["gates_fidelity_method_guard"]["pass_count"],
                arm,
            )
        self.assertEqual(report["judge"]["method_guard_reported_cells"], 0)


if __name__ == "__main__":
    unittest.main()
