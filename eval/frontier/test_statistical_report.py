import contextlib
import hashlib
import io
import json
import math
import re
import sys
import tempfile
import unittest
from fractions import Fraction
from pathlib import Path
from unittest.mock import patch

import statistical_report
from statistical_report import (
    ALPHA,
    AnalysisError,
    PRIMARY_CONTRAST,
    PRIMARY_TEST,
    analyze_arms,
    bootstrap_ci,
    chi2_p_value_df1,
    erfc_approx,
    generate_synthetic_benchmark_dataset,
    holm_adjust_p_values,
    intent_cluster_bootstrap_ci,
    intent_level_sensitivity,
    is_infrastructure_failure,
    load_benchmark_results,
    mcnemar_exact,
    mcnemar_test,
    pass_at_k,
    per_protocol_sensitivity,
    per_tier_rates,
    print_console_report,
    render_markdown_report,
    success_decomposition,
    validate_paired_dataset,
)

FIXTURE_PATH = Path(statistical_report.__file__).resolve().with_name("intents-v2.json")


def _fixture() -> dict:
    return json.loads(FIXTURE_PATH.read_text())


def _fixture_sha256() -> str:
    return hashlib.sha256(FIXTURE_PATH.read_bytes()).hexdigest()


def run_record(variant, intent_id, seed, passed, *, model="test-model",
               tier="easy", vague=False, gates=None, fidelity=None,
               guard=None, success=None, generated=True,
               input_tokens=100, output_tokens=50, error=None,
               session_error=None, est_cost_usd=0.01, profile="compact"):
    """A run rows in the shape run_eval.py writes (all judge fields present)."""
    passed = bool(passed)
    if gates is None:
        gates = True
    if fidelity is None:
        fidelity = passed
    if guard is None:
        guard = True
    gates, fidelity, guard = bool(gates), bool(fidelity), bool(guard)
    if success is None:
        success = gates and fidelity and guard
    return {
        "variant": variant,
        "intent_id": intent_id,
        "seed": seed,
        "model": model,
        "tier": tier,
        "vague": vague,
        "profile": profile,
        "all_gates_pass": gates,
        "fidelity_pass": fidelity,
        "method_guard_pass": guard,
        "method_forbidden": [],
        "success": success,
        "generated": generated,
        "input_tokens": input_tokens,
        "output_tokens": output_tokens,
        "error": error,
        "session_error": session_error,
        "est_cost_usd": est_cost_usd,
    }


def write_results(root, runs, campaign=None):
    payload = {"runs": runs}
    if campaign:
        payload.update(campaign)
    Path(root, "results.json").write_text(json.dumps(payload))


def frozen_campaign_metadata(model="test-model"):
    """Campaign metadata in run_eval's REAL recorded format.

    The four provenance hashes are produced by the harness's own helpers
    (``sha256_file`` / ``cell_plan_digest``), which return ``sha256:<hex>``;
    hand-written bare digests would hide the prefix-normalization contract.
    ``model`` is the operator alias the cell plan is computed for.
    """
    import run_eval

    cells = run_eval.planned_cells(
        [model], list(run_eval.ARMS), _fixture()["intents"], 3,
        "interleaved",
    )
    return {
        "stamp": "test-stamp",
        "generated_at": "2026-11-29T00:00:00+00:00",
        "provider": "test-provider",
        "default_model": model,
        "arm_a_protocol": "openai",
        "profile": "compact",
        "attempts": 1,
        "max_retries": None,
        "budget_env": {
            "OXO_FLOW_AI_TIMEOUT_SECS": "600",
            "OXO_FLOW_AI_MAX_TOKENS": "16384",
        },
        "creds_source": "config",
        "judge": {
            "version": "v2",
            "layers": ["gates_only", "gates_fidelity",
                       "gates_fidelity_method_guard"],
            "primary_layer": "gates_fidelity_method_guard",
            "method_guard": {"wgbs-bismark": ["bwa"]},
        },
        "seeds": 3,
        "run_order": "interleaved",
        "intents_version": "v2",
        # run_eval's helpers return the recorded `sha256:`-prefixed form.
        "intents_sha256": run_eval.sha256_file(FIXTURE_PATH),
        # The synthetic campaign models the FROZEN v2 execution, so it
        # records the harness identity that run produced — not the current
        # worktree file, which gains judge layers for later intent sets
        # (the instrument's pin stays the v2 campaign's evidence).
        "harness_sha256": "sha256:" + statistical_report.FROZEN_HARNESS_SHA256,
        "binary_sha256": run_eval.sha256_file(
            Path(statistical_report.__file__)
        ),
        "cell_plan_sha256": run_eval.cell_plan_digest(cells),
        "campaign_note": "provider-free unit-test campaign",
    }


def frozen_campaign_runs(patterns, model="test-model"):
    """Build the full 36-intent × 3-seed × 3-arm run rows.

    ``patterns`` carries one ``(a, b, c)`` pass tuple per specified
    (intent, seed) cell; vague cells pass everywhere.
    """
    intents = _fixture()["intents"]
    iterator = iter(patterns)
    runs = []
    for intent in intents:
        for seed in (1, 2, 3):
            if intent.get("vague", False):
                a = b = c = True
            else:
                a, b, c = next(iterator)
            for variant, passed in (
                ("unconstrained", a),
                ("syntax-only", b),
                ("full-contract", c),
            ):
                runs.append(run_record(
                    variant, intent["id"], seed, passed, model=model,
                    tier=intent["tier"], vague=bool(intent.get("vague", False)),
                ))
    return runs


def write_frozen_campaign(root, patterns, model="test-model"):
    write_results(root, frozen_campaign_runs(patterns, model=model),
                  frozen_campaign_metadata(model=model))
    return load_benchmark_results(Path(root))


# 99 specified cells; the B-vs-C discordant counts are b=31, c=14. On this
# dataset the exact Holm p is 0.048283 (significant) while the Edwards Holm
# p is 0.051218 (not significant) — the audit's C1 disagreement example.
DISAGREEMENT_COUNTS = {
    (0, 0, 0): 12,
    (0, 0, 1): 16,
    (0, 1, 0): 9,
    (0, 1, 1): 10,
    (1, 0, 0): 17,
    (1, 0, 1): 15,
    (1, 1, 0): 5,
    (1, 1, 1): 15,
}
DISAGREEMENT_PATTERNS = [
    pattern
    for pattern, count in DISAGREEMENT_COUNTS.items()
    for _ in range(count)
]


def measured_dataset(rows_by_arm, campaign=None):
    dataset = {
        "evidence_mode": "measured_results",
        "inferential": True,
        "source_files": [],
        "arm_a": rows_by_arm.get("arm_a", []),
        "arm_b": rows_by_arm.get("arm_b", []),
        "arm_c": rows_by_arm.get("arm_c", []),
    }
    if campaign is not None:
        dataset["campaign"] = campaign
    return dataset


class StatisticalReportTests(unittest.TestCase):
    def test_synthetic_report_is_explicitly_noninferential(self):
        report = analyze_arms(generate_synthetic_benchmark_dataset(4),
                             bootstrap_rounds=0)
        markdown = render_markdown_report(report)
        self.assertFalse(report["inferential"])
        self.assertIn("NOT EXPERIMENTAL EVIDENCE", markdown)
        self.assertNotIn("demonstrates statistically superior", markdown)

    def test_loader_preserves_pairing_identity(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            runs = [
                run_record(variant, "rna-seq", 3, variant != "unconstrained")
                for variant in ("unconstrained", "syntax-only", "full-contract")
            ]
            write_results(root, runs)
            dataset = load_benchmark_results(root)
            self.assertEqual(validate_paired_dataset(dataset),
                             [("test-model", "rna-seq", 3)])
            self.assertEqual(dataset["arm_b"][0]["intent_id"], "rna-seq")

    def test_loader_rejects_missing_pairing_identity(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            row = run_record("unconstrained", "rna-seq", 1, True)
            row.pop("intent_id")
            write_results(root, [row])
            dataset = load_benchmark_results(root)
            with self.assertRaises(AnalysisError):
                validate_paired_dataset(dataset)

    def test_unpaired_arms_fail_closed(self):
        dataset = generate_synthetic_benchmark_dataset(3)
        dataset["arm_b"] = dataset["arm_b"][:-1]
        with self.assertRaisesRegex(AnalysisError, "not paired"):
            analyze_arms(dataset, bootstrap_rounds=0)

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
        self.assertTrue(res["significant_chi2_raw"])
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
            "strong": {"p_value_exact": 0.01},
            "moderate": {"p_value_exact": 0.04},
            "null": {"p_value_exact": 0.90},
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
        self.assertEqual(comparisons["strong"]["p_value_exact"], 0.01)

        # 2*0.012 = 0.024 would undercut the first adjusted value (0.03);
        # the step-down running maximum must enforce monotonicity, and the
        # 1.0 cap must hold for multipliers that overflow.
        comparisons = {
            "a": {"p_value_exact": 0.01},
            "b": {"p_value_exact": 0.012},
            "c": {"p_value_exact": 0.50},
        }
        holm_adjust_p_values(comparisons)
        self.assertEqual(comparisons["a"]["p_value_holm"], 0.03)
        self.assertEqual(comparisons["b"]["p_value_holm"], 0.03)
        self.assertEqual(comparisons["c"]["p_value_holm"], 0.5)

    def test_holm_boundary_uses_unrounded_value_and_keeps_tiny_p(self):
        # An adjusted value that displays as 0.0500 but is actually below
        # alpha must be significant (L12 boundary); a p below 5e-7 must not
        # be recorded as an exact 0.0.
        boundary = {"only": {"p_value_exact": 0.0499999 / 1.0}}
        holm_adjust_p_values(boundary)
        self.assertLess(boundary["only"]["p_value_holm"], ALPHA)
        self.assertTrue(boundary["only"]["significant"])

        tiny = {"only": {"p_value_exact": 1e-9}}
        holm_adjust_p_values(tiny)
        self.assertEqual(tiny["only"]["p_value_holm"], 1e-9)
        self.assertGreater(tiny["only"]["p_value_holm"], 0.0)


class BootstrapTests(unittest.TestCase):
    """The bootstrap unit, its known percentiles, and the zero-round path."""

    def test_cell_bootstrap_known_percentiles(self):
        # Hardcoded from the documented percentile policy (2000 resamples,
        # RNG seed 42, resampling n = len(data) cells with replacement). A
        # mutant that resamples n/3 cannot reproduce these values.
        mean, low, high = bootstrap_ci([0.0, 0.0, 0.0, 0.0, 1.0], rounds=2000)
        self.assertEqual(mean, 0.2)
        self.assertAlmostEqual(low, 0.0, places=12)
        self.assertAlmostEqual(high, 0.6, places=12)

        mean, low, high = bootstrap_ci([1.0] * 6 + [0.0] * 3, rounds=2000)
        self.assertAlmostEqual(mean, 2 / 3, places=12)
        self.assertAlmostEqual(low, 0.3333333333333333, places=12)
        self.assertAlmostEqual(high, 0.8888888888888888, places=12)

    def test_zero_rounds_skips_without_crashing(self):
        mean, low, high = bootstrap_ci([0.0, 1.0], rounds=0)
        self.assertEqual(mean, 0.5)
        self.assertIsNone(low)
        self.assertIsNone(high)
        with self.assertRaises(AnalysisError):
            bootstrap_ci([0.0, 1.0], rounds=-1)

    def test_intent_cluster_bootstrap_preserves_all_seeds(self):
        # Six intents × three seeds; intents 0-3 pass on every seed, 4-5 fail.
        # Resampling (model, intent) clusters yields a wider interval than the
        # cell bootstrap; the hardcoded values pin the cluster unit.
        rows = [
            {"model": "m", "intent_id": f"i{index}", "seed": seed,
             "pass": index < 4}
            for index in range(6)
            for seed in (1, 2, 3)
        ]
        mean, low, high = intent_cluster_bootstrap_ci(rows, rounds=2000)
        self.assertAlmostEqual(mean, 2 / 3, places=12)
        self.assertAlmostEqual(low, 0.3333333333333333, places=12)
        self.assertAlmostEqual(high, 1.0, places=12)

        cell_low, cell_high = bootstrap_ci(
            [1.0] * 12 + [0.0] * 6, rounds=2000
        )[1:]
        self.assertLess(cell_high - cell_low, high - low)

    def test_analyze_arms_records_bootstrap_unit_and_refuses_foreign_rounds(self):
        with tempfile.TemporaryDirectory() as tmp:
            dataset = write_frozen_campaign(tmp, DISAGREEMENT_PATTERNS)
            report = analyze_arms(dataset, bootstrap_rounds=0)
        self.assertEqual(report["bootstrap"]["unit"], "cell")
        self.assertEqual(report["bootstrap"]["rounds"], 0)
        self.assertIn("skipped", report["bootstrap"]["note"])
        with tempfile.TemporaryDirectory() as tmp:
            dataset = write_frozen_campaign(tmp, DISAGREEMENT_PATTERNS)
            with self.assertRaisesRegex(AnalysisError, "pre-registered"):
                analyze_arms(dataset, bootstrap_rounds=500)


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
        source = Path(statistical_report.__file__).read_text()
        for variant in run_eval.ARMS:
            self.assertIn(f'"{variant}"', source)
        for retired in ("naive-prompt", "cli", "full"):
            self.assertNotIn(f'"{retired}":', source)

    def test_analyze_arms_pairs_abc_on_synthetic_matched_set(self):
        report = analyze_arms(generate_synthetic_benchmark_dataset(6),
                             bootstrap_rounds=0)
        for arm in ("arm_a", "arm_b", "arm_c"):
            self.assertIn(arm, report["metrics"])
            self.assertEqual(report["metrics"][arm]["total_samples"], 6)

    def test_loader_fails_loudly_on_unknown_arm_variant(self):
        # Guard: ``--profile full`` used to leave the recorded variant as the
        # cli name, silently starving arm_c. A variant outside the three arms
        # must now abort, never skip.
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            row = run_record("unconstrained", "rna-seq", 1, True)
            row["variant"] = "full"
            write_results(root, [row])
            with self.assertRaisesRegex(AnalysisError, "unknown variant"):
                load_benchmark_results(root)

    def test_loader_fails_loudly_when_an_arm_is_empty(self):
        # A matched file that carries only Arm A must not silently yield an
        # empty arm_b/arm_c and a fail-closed report from the wrong layer.
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_results(root, [run_record("unconstrained", "rna-seq", 1, True)])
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
        self.assertIn('variant == "full-contract"', source)

    def test_contract_feedback_flag_is_opt_in_default_off(self):
        import run_eval

        source = Path(run_eval.__file__).read_text()
        shared = next(
            line for line in source.splitlines()
            if line.strip().startswith('cmd = [binary, "template"')
        )
        self.assertNotIn("--ai-contract-feedback", shared)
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

    def test_analyze_arms_reports_exact_primary_and_edwards_sensitivity(self):
        report = analyze_arms(generate_synthetic_benchmark_dataset(6),
                             bootstrap_rounds=0)
        for comparison in report["comparisons"].values():
            self.assertIn("p_value_exact", comparison)
            self.assertIn("p_value_holm", comparison)
            self.assertIsInstance(comparison["significant"], bool)
            self.assertIn("p_value_chi2", comparison)
            self.assertIn("p_value_holm_chi2", comparison)
            self.assertIsInstance(comparison["significant_chi2_sensitivity"], bool)
            # No generic p_value key can be read as the Edwards result.
            self.assertNotIn("p_value", comparison)
            self.assertEqual(comparison["p_value_holm"],
                             comparison["p_value_holm_exact"])
            self.assertEqual(comparison["significant"],
                             comparison["significant_exact"])
            self.assertGreaterEqual(comparison["p_value_holm"],
                                    comparison["p_value_exact"])
        self.assertEqual(set(report["intent_level_sensitivity"]),
                         {"all", "any", "majority"})
        self.assertEqual(report["primary_test"], PRIMARY_TEST)
        self.assertEqual(report["primary_contrast"], PRIMARY_CONTRAST)
        self.assertTrue(
            report["comparisons"][PRIMARY_CONTRAST]["is_primary_contrast"]
        )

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
            self.assertEqual((comparison["b"], comparison["c"]), (0, 2))
            self.assertAlmostEqual(comparison["p_value_exact"], 0.5, places=12)

    def test_intent_rules_are_distinct(self):
        # Four intents where all/any/majority disagree:
        #   all: (b,c)=(1,0); any: (1,2); majority: (1,1).
        # A mutant that wires every rule to `any` yields (1,2) three times.
        seeds = {
            # intent: (B outcomes, C outcomes)
            "i1": ([True, False, False], [True, True, True]),
            "i2": ([True, True, False], [False, False, False]),
            "i3": ([False, False, False], [True, False, False]),
            "i4": ([True, False, False], [False, False, False]),
        }
        dataset = {"evidence_mode": "measured_results", "inferential": True,
                   "source_files": [], "arm_a": [], "arm_b": [], "arm_c": []}
        for index, (intent, (b_outcomes, c_outcomes)) in enumerate(seeds.items()):
            for seed_index, seed in enumerate((1, 2, 3)):
                dataset["arm_a"].append({"model": "m", "intent_id": intent,
                                         "seed": seed, "pass": False})
                dataset["arm_b"].append({"model": "m", "intent_id": intent,
                                         "seed": seed,
                                         "pass": b_outcomes[seed_index]})
                dataset["arm_c"].append({"model": "m", "intent_id": intent,
                                         "seed": seed,
                                         "pass": c_outcomes[seed_index]})
        sensitivity = intent_level_sensitivity(dataset)
        observed = {
            rule: (comparisons["arm_c_vs_arm_b"]["b"],
                   comparisons["arm_c_vs_arm_b"]["c"])
            for rule, comparisons in sensitivity.items()
        }
        self.assertEqual(observed, {"all": (1, 0), "any": (1, 2),
                                    "majority": (1, 1)})


class PrimaryVerdictSurfaceTests(unittest.TestCase):
    """C1: every surface reports the exact-Holm verdict as primary.

    The fixture reproduces the audit's disagreement: exact Holm p = 0.048283
    (significant) vs Edwards Holm p = 0.051218 (not significant).
    """

    @classmethod
    def setUpClass(cls):
        cls._tmp = tempfile.TemporaryDirectory()
        cls.dataset = write_frozen_campaign(cls._tmp.name,
                                            DISAGREEMENT_PATTERNS)
        cls.report = analyze_arms(cls.dataset, bootstrap_rounds=0)
        cls.comparison = cls.report["comparisons"][PRIMARY_CONTRAST]

    @classmethod
    def tearDownClass(cls):
        cls._tmp.cleanup()

    def test_fixture_reproduces_the_exact_vs_edwards_disagreement(self):
        self.assertEqual((self.comparison["b"], self.comparison["c"]), (31, 14))
        self.assertAlmostEqual(self.comparison["p_value_exact"],
                               0.016094360031274846, places=12)
        self.assertAlmostEqual(self.comparison["p_value_chi2"],
                               0.017072641081255675, places=12)
        self.assertLess(self.comparison["p_value_holm"], 0.05)
        self.assertGreaterEqual(self.comparison["p_value_holm_chi2"], 0.05)

    def test_json_primary_is_exact_and_edwards_is_plainly_named(self):
        self.assertIs(self.comparison["significant"], True)
        self.assertIs(self.comparison["significant_chi2_sensitivity"], False)
        self.assertNotIn("p_value", self.comparison)
        self.assertEqual(self.report["primary_test"], PRIMARY_TEST)
        self.assertEqual(self.report["primary_contrast"], PRIMARY_CONTRAST)
        self.assertEqual(self.report["sensitivity_test"],
                         statistical_report.SENSITIVITY_TEST)
        # Every comparison is JSON-serializable and unambiguous.
        payload = json.loads(json.dumps(self.report))
        for comparison in payload["comparisons"].values():
            self.assertNotIn("p_value", comparison)

    def test_markdown_exact_table_says_yes_and_edwards_table_says_no(self):
        markdown = render_markdown_report(self.report)
        self.assertIn("PRE-REGISTERED PRIMARY", markdown)
        exact_row = next(
            line for line in markdown.splitlines()
            if "ARM C VS ARM B" in line and "PRE-REGISTERED PRIMARY" in line
        )
        self.assertIn("31 / 14", exact_row)
        self.assertIn("**YES** (Holm exact p < 0.05)", exact_row)

        sensitivity = markdown.split(
            "Sensitivity — asymptotic Edwards", 1
        )[1].split("##", 1)[0]
        edwards_row = next(
            line for line in sensitivity.splitlines()
            if "ARM C VS ARM B" in line
        )
        self.assertIn("| no |", edwards_row)
        self.assertIn("NOT the primary test", markdown)

    def test_console_primary_block_uses_exact_and_labels_edwards(self):
        buffer = io.StringIO()
        with contextlib.redirect_stdout(buffer):
            print_console_report(self.report)
        output = buffer.getvalue()

        primary_block = output.split(
            "Sensitivity — Edwards", 1
        )[0]
        primary_row = next(
            line for line in primary_block.splitlines()
            if "arm_c_vs_arm_b [PRIMARY]" in line
        )
        # Pin the VERDICT, not just the substring: "NOT SIGNIFICANT" would
        # satisfy a bare assertIn("SIGNIFICANT").
        self.assertIn("b=31 c=14", primary_row)
        self.assertIn("exact p=1.6094e-02", primary_row)
        self.assertIn("holm exact p=4.8283e-02 (SIGNIFICANT)", primary_row)
        self.assertNotIn("NOT SIGNIFICANT", primary_row)

        sensitivity_block = output.split("Sensitivity — Edwards", 1)[1]
        edwards_row = next(
            line for line in sensitivity_block.splitlines()
            if "arm_c_vs_arm_b [primary contrast]" in line
        )
        self.assertIn("(NOT SIGNIFICANT, sensitivity only)", edwards_row)

    def test_plan_is_validated_and_reported(self):
        plan = self.report["plan"]
        self.assertEqual(plan["status"], "validated")
        self.assertEqual(self.report["primary_label"], "pre-registered")
        self.assertEqual(plan["specified_intents"], 33)
        self.assertEqual(plan["vague_intents"], 3)
        self.assertEqual(plan["planned_cells_per_arm"]["primary_specified"], 99)
        self.assertEqual(plan["planned_cells_per_arm"]["all"], 108)
        self.assertEqual(plan["cell_plan_verification"], "verified")
        self.assertEqual(self.report["paired_cells"], 99)
        self.assertEqual(self.report["all_cells_per_arm"], 108)
        # D5: the per-protocol sensitivity is computed over the vague-excluded
        # primary population (99), never the 108 all-cells set.
        per_protocol = self.report["per_protocol"]
        self.assertEqual(per_protocol["status"], "computed")
        self.assertEqual(
            per_protocol["comparisons"][PRIMARY_CONTRAST]["paired_cells"], 99
        )
        self.assertEqual(
            per_protocol["comparisons"][PRIMARY_CONTRAST]["dropped_pairs"], 0
        )
        campaign = self.report["campaign"]
        self.assertEqual(campaign["seeds"]["values"], [1, 2, 3])
        self.assertEqual(campaign["provider"], "test-provider")
        self.assertEqual(campaign["model"], "test-model")
        self.assertEqual(campaign["run_order"], "interleaved")
        markdown = render_markdown_report(self.report)
        self.assertIn("Analysis provenance and plan validation", markdown)
        for needle in ("Planned N", "harness_sha256", "binary_sha256",
                       "cell_plan_sha256", "Limitations", "Execution profile",
                       "Credentials source", "Arm A protocol",
                       "Cell plan verification"):
            self.assertIn(needle, markdown)

    def test_run_eval_prefixed_hashes_are_accepted_and_normalized(self):
        # D1: the real harness records `sha256:<hex>`. The fixture used by
        # every strict-plan test is built through run_eval's own helpers; this
        # test pins that format and the normalized report values.
        metadata = frozen_campaign_metadata()
        self.assertTrue(metadata["intents_sha256"].startswith("sha256:"))
        self.assertTrue(metadata["harness_sha256"].startswith("sha256:"))
        self.assertTrue(metadata["binary_sha256"].startswith("sha256:"))
        self.assertTrue(metadata["cell_plan_sha256"].startswith("sha256:"))
        campaign = self.report["campaign"]
        self.assertEqual(campaign["intents_sha256"], _fixture_sha256())
        for key in ("harness_sha256", "binary_sha256", "cell_plan_sha256"):
            self.assertRegex(campaign[key], r"^[0-9a-f]{64}$")

    def test_execution_parameters_are_reported(self):
        campaign = self.report["campaign"]
        self.assertEqual(campaign["profile"], "compact")
        self.assertEqual(campaign["attempts"], 1)
        self.assertIsNone(campaign["max_retries"])
        self.assertEqual(campaign["budget_env"], {
            "OXO_FLOW_AI_TIMEOUT_SECS": "600",
            "OXO_FLOW_AI_MAX_TOKENS": "16384",
        })
        self.assertEqual(campaign["creds_source"], "config")
        self.assertEqual(campaign["judge_version"], "v2")
        self.assertEqual(campaign["judge_primary_layer"],
                         "gates_fidelity_method_guard")
        self.assertEqual(campaign["arm_a_protocol"], "openai")
        output = io.StringIO()
        with contextlib.redirect_stdout(output):
            print_console_report(self.report)
        self.assertIn("profile=compact", output.getvalue())
        self.assertIn("attempts=1", output.getvalue())
        self.assertIn("creds_source=config", output.getvalue())
        self.assertIn("arm_a_protocol=openai", output.getvalue())


class PlanGuardTests(unittest.TestCase):
    """H2/M4: a dataset that is not the frozen v2 plan fails closed."""

    def test_missing_cells_in_all_arms_fail_closed(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            runs = frozen_campaign_runs(DISAGREEMENT_PATTERNS)
            dropped_intent = "qc-fastp-multiqc"
            runs = [run for run in runs if run["intent_id"] != dropped_intent]
            write_results(root, runs, frozen_campaign_metadata())
            dataset = load_benchmark_results(root)
            with self.assertRaisesRegex(AnalysisError, "frozen v2 cell plan"):
                analyze_arms(dataset, bootstrap_rounds=0)

    def test_wrong_seed_plan_fails_closed(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            campaign = frozen_campaign_metadata()
            campaign["seeds"] = 2
            write_results(root, frozen_campaign_runs(DISAGREEMENT_PATTERNS),
                          campaign)
            dataset = load_benchmark_results(root)
            with self.assertRaisesRegex(AnalysisError, "seed plan"):
                analyze_arms(dataset, bootstrap_rounds=0)

    def test_foreign_intent_hash_fails_closed(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            campaign = frozen_campaign_metadata()
            campaign["intents_sha256"] = "0" * 64
            write_results(root, frozen_campaign_runs(DISAGREEMENT_PATTERNS),
                          campaign)
            dataset = load_benchmark_results(root)
            with self.assertRaisesRegex(AnalysisError, "intents_sha256"):
                analyze_arms(dataset, bootstrap_rounds=0)

    def test_multi_model_without_a_label_fails_closed(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            runs = frozen_campaign_runs(DISAGREEMENT_PATTERNS)
            for run in runs:
                if run["intent_id"] == "qc-fastp-multiqc":
                    run["model"] = "second-model"
            write_results(root, runs, frozen_campaign_metadata())
            dataset = load_benchmark_results(root)
            with self.assertRaisesRegex(AnalysisError, "multi_model_label"):
                analyze_arms(dataset, bootstrap_rounds=0)

    def test_strict_mode_refuses_a_dataset_without_campaign_metadata(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            runs = [
                run_record(variant, "rna-seq", 1, variant != "unconstrained")
                for variant in ("unconstrained", "syntax-only", "full-contract")
            ]
            write_results(root, runs)
            dataset = load_benchmark_results(root)
            with self.assertRaisesRegex(AnalysisError, "campaign metadata"):
                analyze_arms(dataset, bootstrap_rounds=0, require_plan=True)

    def test_missing_vague_intent_fails_closed(self):
        # D7: both vague and specified cells are part of the frozen plan;
        # accepting a dataset with the vague cells dropped would silently
        # change the all-cells sensitivity.
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            runs = [run for run in frozen_campaign_runs(DISAGREEMENT_PATTERNS)
                    if run["intent_id"] != "qc-vague"]
            write_results(root, runs, frozen_campaign_metadata())
            dataset = load_benchmark_results(root)
            with self.assertRaisesRegex(AnalysisError, "frozen v2 cell plan"):
                analyze_arms(dataset, bootstrap_rounds=0)

    def test_extra_cells_fail_closed(self):
        # D7: a cell outside the frozen fixture (here an extra intent) must
        # be rejected as an extra cell, not silently analyzed.
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            runs = frozen_campaign_runs(DISAGREEMENT_PATTERNS)
            extra_intent = "extra-not-in-fixture"
            for seed in (1, 2, 3):
                for variant in ("unconstrained", "syntax-only",
                                "full-contract"):
                    runs.append(run_record(variant, extra_intent, seed, True))
            write_results(root, runs, frozen_campaign_metadata())
            dataset = load_benchmark_results(root)
            with self.assertRaisesRegex(AnalysisError, "extra="):
                analyze_arms(dataset, bootstrap_rounds=0)

    def test_v2_row_without_a_guard_verdict_fails_closed(self):
        # D8: the frozen v2 judge always records method_guard_pass; a row
        # without it cannot be silently treated as judge-v1 data.
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            runs = frozen_campaign_runs(DISAGREEMENT_PATTERNS)
            runs[0].pop("method_guard_pass")
            write_results(root, runs, frozen_campaign_metadata())
            dataset = load_benchmark_results(root)
            with self.assertRaisesRegex(AnalysisError, "method-guard verdict"):
                analyze_arms(dataset, bootstrap_rounds=0)

    def test_v2_campaign_with_injected_step_verdicts_fails_closed(self):
        # Fail-closed regression: a v2-validated campaign carrying v3-only
        # method-step keys must not be silently re-scored at layer (d) / as
        # a v3 provider analysis.
        for require_plan in (False, True):
            with self.subTest(require_plan=require_plan):
                with tempfile.TemporaryDirectory() as tmp:
                    root = Path(tmp)
                    runs = frozen_campaign_runs(DISAGREEMENT_PATTERNS)
                    runs[0]["method_steps_pass"] = True
                    runs[0]["method_steps_missing"] = []
                    write_results(root, runs, frozen_campaign_metadata())
                    dataset = load_benchmark_results(root)
                    self.assertTrue(dataset["arm_a"][0]["method_steps_reported"])
                    with self.assertRaisesRegex(
                            AnalysisError, "method-step verdict"):
                        analyze_arms(dataset, bootstrap_rounds=0,
                                     require_plan=require_plan)

    def test_non_frozen_execution_parameters_fail_closed(self):
        # D3: profile/attempts/retries/budget/credentials/judge/protocol are
        # part of the frozen execution contract, not labels.
        def reject(mutate):
            with tempfile.TemporaryDirectory() as tmp:
                campaign = frozen_campaign_metadata()
                runs = frozen_campaign_runs(DISAGREEMENT_PATTERNS)
                mutate(campaign, runs)
                write_results(Path(tmp), runs, campaign)
                dataset = load_benchmark_results(Path(tmp))
                with self.assertRaises(AnalysisError):
                    analyze_arms(dataset, bootstrap_rounds=0)

        def with_budget(value):
            def mutate(campaign, _runs):
                campaign["budget_env"] = value
            return mutate

        mutations = {
            "profile": lambda c, r: c.__setitem__("profile", "full"),
            "attempts": lambda c, r: c.__setitem__("attempts", 2),
            "max_retries": lambda c, r: c.__setitem__("max_retries", 5),
            "max_retries missing": lambda c, r: c.pop("max_retries"),
            "budget missing timeout": with_budget(
                {"OXO_FLOW_AI_MAX_TOKENS": "4096"}),
            "budget extra context": with_budget({
                "OXO_FLOW_AI_TIMEOUT_SECS": "600",
                "OXO_FLOW_AI_MAX_TOKENS": "16384",
                "OXO_FLOW_AI_CONTEXT_TOKENS": "131072",
            }),
            "creds_source": lambda c, r: c.__setitem__("creds_source", "env"),
            "judge version": lambda c, r: c["judge"].__setitem__(
                "version", "v1"),
            "judge primary layer": lambda c, r: c["judge"].__setitem__(
                "primary_layer", "gates_fidelity"),
            "arm_a_protocol": lambda c, r: c.__setitem__(
                "arm_a_protocol", "anthropic"),
            "row profile": lambda c, r: r[0].__setitem__("profile", "full"),
        }
        for name, mutate in mutations.items():
            with self.subTest(parameter=name):
                reject(mutate)

    def test_cli_refuses_non_frozen_execution_parameters(self):
        # D3 end-to-end: the frozen §8 command must exit nonzero on a payload
        # that ran a different profile/attempts/retry/budget.
        with tempfile.TemporaryDirectory() as tmp:
            campaign = frozen_campaign_metadata()
            campaign["profile"] = "full"
            campaign["attempts"] = 2
            campaign["max_retries"] = 5
            campaign["budget_env"] = {"OXO_FLOW_AI_MAX_TOKENS": "4096"}
            write_results(Path(tmp), frozen_campaign_runs(DISAGREEMENT_PATTERNS),
                          campaign)
            argv = [sys.argv[0], "--results-dir", tmp]
            stderr = io.StringIO()
            with patch.object(sys, "argv", argv), \
                    contextlib.redirect_stdout(io.StringIO()), \
                    contextlib.redirect_stderr(stderr):
                with self.assertRaises(SystemExit) as raised:
                    statistical_report.main()
            self.assertEqual(raised.exception.code, 2)
            self.assertIn("profile", stderr.getvalue())

    def test_malformed_provenance_hashes_fail_closed(self):
        # R2/R6: the prefix normalization must not turn into a lax check.
        cases = {
            "short after prefix": "sha256:abc",
            "trailing junk": "a" * 64 + "JUNK",
            "63 hex": "a" * 63,
            "uppercase": "A" * 64,
            "non-string": 12345,
            "leading space": " " + "a" * 64,
            "double prefix": "sha256:sha256:" + "a" * 64,
            "non-sha prefix": "foo:" + "a" * 64,
            "empty": "",
        }
        for field in ("intents_sha256", "harness_sha256", "binary_sha256",
                      "cell_plan_sha256"):
            for name, value in cases.items():
                with self.subTest(field=field, malformed=name):
                    with tempfile.TemporaryDirectory() as tmp:
                        campaign = frozen_campaign_metadata()
                        campaign[field] = value
                        write_results(
                            Path(tmp),
                            frozen_campaign_runs(DISAGREEMENT_PATTERNS),
                            campaign,
                        )
                        dataset = load_benchmark_results(Path(tmp))
                        with self.assertRaises(AnalysisError):
                            analyze_arms(dataset, bootstrap_rounds=0)

    def test_cli_refuses_a_malformed_provenance_hash(self):
        with tempfile.TemporaryDirectory() as tmp:
            campaign = frozen_campaign_metadata()
            campaign["harness_sha256"] = "sha256:abc"
            write_results(Path(tmp), frozen_campaign_runs(DISAGREEMENT_PATTERNS),
                          campaign)
            argv = [sys.argv[0], "--results-dir", tmp]
            stderr = io.StringIO()
            with patch.object(sys, "argv", argv), \
                    contextlib.redirect_stdout(io.StringIO()), \
                    contextlib.redirect_stderr(stderr):
                with self.assertRaises(SystemExit) as raised:
                    statistical_report.main()
            self.assertEqual(raised.exception.code, 2)
            self.assertIn("harness_sha256", stderr.getvalue())

    def test_fixture_drift_is_detected(self):
        # R3: the literal pin, not merely the local file's self-consistency,
        # must reject a modified fixture.
        payload = _fixture()
        payload["description"] = str(payload.get("description", "")) + " "
        with tempfile.TemporaryDirectory() as tmp:
            drifted = Path(tmp) / "intents-v2.json"
            drifted.write_text(json.dumps(payload))
            with patch.object(statistical_report, "FROZEN_INTENTS_PATH",
                              drifted):
                with self.assertRaisesRegex(AnalysisError, "drifted"):
                    statistical_report.load_frozen_plan()

    def test_claude_provider_uses_the_anthropic_auto_resolution(self):
        # R4: the auto resolution is provider-dependent; always-openai is a bug.
        def run(protocol):
            with tempfile.TemporaryDirectory() as tmp:
                campaign = frozen_campaign_metadata()
                campaign["provider"] = "claude"
                campaign["arm_a_protocol"] = protocol
                write_results(Path(tmp),
                              frozen_campaign_runs(DISAGREEMENT_PATTERNS),
                              campaign)
                dataset = load_benchmark_results(Path(tmp))
                return analyze_arms(dataset, bootstrap_rounds=0)

        report = run("anthropic")
        self.assertEqual(report["plan"]["status"], "validated")
        self.assertEqual(report["campaign"]["arm_a_protocol"], "anthropic")
        with self.assertRaisesRegex(AnalysisError, "arm_a_protocol"):
            run("openai")

    def test_foreign_harness_is_rejected(self):
        # R5: shape-valid but non-frozen harness identity must fail closed.
        import run_eval

        with tempfile.TemporaryDirectory() as tmp:
            campaign = frozen_campaign_metadata()
            campaign["harness_sha256"] = run_eval.sha256_file(
                Path(statistical_report.__file__)
            )
            write_results(Path(tmp), frozen_campaign_runs(DISAGREEMENT_PATTERNS),
                          campaign)
            dataset = load_benchmark_results(Path(tmp))
            with self.assertRaisesRegex(AnalysisError, "frozen harness"):
                analyze_arms(dataset, bootstrap_rounds=0)

    def test_mutated_cell_plan_is_rejected(self):
        # R5: the recorded cell plan is recomputed through the harness's own
        # planner; a different (but same-sized) plan is rejected.
        import run_eval

        cells = run_eval.planned_cells(
            ["test-model"], list(run_eval.ARMS), _fixture()["intents"], 3,
            "interleaved",
        )
        with tempfile.TemporaryDirectory() as tmp:
            campaign = frozen_campaign_metadata()
            campaign["cell_plan_sha256"] = run_eval.cell_plan_digest(cells[:-1])
            write_results(Path(tmp), frozen_campaign_runs(DISAGREEMENT_PATTERNS),
                          campaign)
            dataset = load_benchmark_results(Path(tmp))
            with self.assertRaisesRegex(AnalysisError, "cell plan"):
                analyze_arms(dataset, bootstrap_rounds=0)

    def test_cell_plan_verification_uses_the_recorded_model_alias(self):
        # F1: the genuine campaign's model is the operator alias, not
        # `test-model`. Hardcoding a model in the recompute would reject it.
        for model in ("DeepSeek", "DeepSeek-X"):
            with self.subTest(model=model):
                with tempfile.TemporaryDirectory() as tmp:
                    dataset = write_frozen_campaign(
                        tmp, DISAGREEMENT_PATTERNS, model=model
                    )
                    report = analyze_arms(dataset, bootstrap_rounds=0)
                self.assertEqual(report["plan"]["status"], "validated")
                self.assertEqual(report["plan"]["cell_plan_verification"],
                                 "verified")
                self.assertEqual(report["campaign"]["model"], model)

    def test_model_mismatch_between_rows_and_cell_plan_is_rejected(self):
        # F1: the recomputation must use the rows' model; a plan recorded for
        # a different alias is not this dataset's plan.
        with tempfile.TemporaryDirectory() as tmp:
            write_results(
                Path(tmp),
                frozen_campaign_runs(DISAGREEMENT_PATTERNS,
                                     model="DeepSeek-X"),
                frozen_campaign_metadata(model="DeepSeek"),
            )
            dataset = load_benchmark_results(Path(tmp))
            with self.assertRaisesRegex(AnalysisError, "cell plan"):
                analyze_arms(dataset, bootstrap_rounds=0)

    def test_explicit_opt_out_labels_a_non_frozen_dataset_exploratory(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            runs = [
                run_record(variant, "rna-seq", 1, variant != "unconstrained")
                for variant in ("unconstrained", "syntax-only", "full-contract")
            ]
            write_results(root, runs)
            dataset = load_benchmark_results(root)
            report = analyze_arms(dataset, bootstrap_rounds=0,
                                  require_plan=False)
            self.assertEqual(report["primary_label"], "exploratory")
            self.assertEqual(report["plan"]["status"], "not_applicable")


class LoaderConsistencyTests(unittest.TestCase):
    """M6/L10: layer (c) is primary; types are validated at the boundary."""

    def test_success_field_disagreement_is_flagged_and_layer_c_wins(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            runs = [
                run_record(
                    variant, "rna-seq", 1, passed=True,
                    gates=True, fidelity=True, guard=False, success=True,
                )
                for variant in ("unconstrained", "syntax-only", "full-contract")
            ]
            write_results(root, runs)
            dataset = load_benchmark_results(root)
        # The recorded success says pass; layer (c) fails on the guard.
        self.assertTrue(dataset["arm_b"][0]["recorded_success"])
        self.assertFalse(dataset["arm_b"][0]["pass"])
        report = analyze_arms(dataset, bootstrap_rounds=0, require_plan=False)
        for arm in ("arm_a", "arm_b", "arm_c"):
            self.assertEqual(report["metrics"][arm]["pass_count"], 0)
        consistency = report["judge_consistency"]
        self.assertEqual(consistency["primary_pass_source"], "layer_c")
        self.assertEqual(consistency["disagreement_count"], 3)
        self.assertFalse(consistency["recorded_success_agrees"])
        markdown = render_markdown_report(report)
        self.assertIn("Judge consistency warning", markdown)
        self.assertIn("disagree", markdown)

    def test_zero_token_non_generated_cell_stays_in_n_as_a_failure(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            runs = [
                run_record("unconstrained", "rna-seq", 1, False),
                run_record("syntax-only", "rna-seq", 1, True),
                run_record("full-contract", "rna-seq", 1, False,
                           generated=False, input_tokens=0, output_tokens=0,
                           error="generation timed out"),
            ]
            write_results(root, runs)
            dataset = load_benchmark_results(root)
        # The loader must keep the zero-token cell (ITT), not drop it.
        self.assertEqual(len(dataset["arm_c"]), 1)
        report = analyze_arms(dataset, bootstrap_rounds=0, require_plan=False)
        self.assertEqual(report["metrics"]["arm_c"]["total_samples"], 1)
        self.assertEqual(report["metrics"]["arm_c"]["pass_count"], 0)
        comparison = report["comparisons"]["arm_c_vs_arm_b"]
        # B passes, C's zero-token transport cell fails: c (B-only pass) = 1.
        self.assertEqual((comparison["b"], comparison["c"]), (0, 1))

    def test_boolean_and_seed_types_are_validated(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            row = run_record("unconstrained", "rna-seq", 1, True)
            row["success"] = "false"  # truthy string must never become a pass
            write_results(root, [row])
            with self.assertRaisesRegex(AnalysisError, "JSON boolean"):
                load_benchmark_results(root)

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            row = run_record("unconstrained", "rna-seq", 1, True)
            row["seed"] = True  # bool is an int subclass; reject explicitly
            write_results(root, [row])
            with self.assertRaisesRegex(AnalysisError, "seed must be"):
                load_benchmark_results(root)

    def test_multiple_results_files_are_never_combined(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for name in ("a", "b"):
                sub = root / name
                sub.mkdir()
                write_results(sub, [run_record("unconstrained", "i", 1, True)])
            with self.assertRaisesRegex(AnalysisError, "never combined"):
                load_benchmark_results(root)

    def test_session_archive_error_is_read_for_the_predicate(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            runs = [
                run_record("unconstrained", "rna-seq", 1, False),
                run_record("syntax-only", "rna-seq", 1, True),
                run_record("full-contract", "rna-seq", 1, False,
                           generated=False, input_tokens=0, output_tokens=0,
                           error=None, session_error=None),
            ]
            write_results(root, runs)
            run_dir = root / "test-model__full-contract__rna-seq__s1"
            run_dir.mkdir()
            (run_dir / "session.json").write_text(json.dumps(
                {"error": "error sending request for url (https://api.example/v1)"}
            ))
            dataset = load_benchmark_results(root)
        row = dataset["arm_c"][0]
        self.assertIn("error sending request", row["session_error"])
        # The URL must never reach a report surface.
        self.assertNotIn("https://", row["session_error"])
        self.assertTrue(is_infrastructure_failure(row))


class PerProtocolTests(unittest.TestCase):
    """H3: the pre-registered §6 infrastructure predicate and its paired run."""

    def _row(self, **overrides):
        row = {
            "model": "m",
            "intent_id": "i",
            "seed": 1,
            "generated": False,
            "input_tokens": 0,
            "output_tokens": 0,
            "error": "generation timed out",
            "session_error": None,
        }
        row.update(overrides)
        return row

    def test_predicate_clause_matrix(self):
        self.assertTrue(is_infrastructure_failure(self._row()))
        # Each clause alone is enough to retain the cell.
        self.assertFalse(is_infrastructure_failure(self._row(generated=True)))
        self.assertFalse(is_infrastructure_failure(self._row(input_tokens=1)))
        self.assertFalse(is_infrastructure_failure(self._row(output_tokens=1)))
        self.assertFalse(is_infrastructure_failure(
            self._row(error="no .oxoflow file produced")))
        self.assertFalse(is_infrastructure_failure(
            self._row(error="template exited 1")))
        self.assertFalse(is_infrastructure_failure(
            self._row(error="Agent exceeded max rounds (10)")))
        self.assertFalse(is_infrastructure_failure(self._row(error=None)))

    def test_transport_timeout_and_http_status_strings(self):
        for error in (
            "generation timed out",
            "request timed out",
            "HTTP 502 Bad Gateway",
            "HTTP 429 Too Many Requests",
            "connection reset by peer",
            "error sending request for url",
        ):
            self.assertTrue(is_infrastructure_failure(self._row(error=error)),
                            error)
        # The session archive is part of the recorded evidence.
        self.assertTrue(is_infrastructure_failure(
            self._row(error=None, session_error="remote end closed connection")))

    def test_paired_analysis_drops_infrastructure_pairs_only(self):
        def arm_rows(passes):
            rows = []
            for index, passed in enumerate(passes):
                rows.append({
                    "model": "m", "intent_id": f"i{index}", "seed": 1,
                    "pass": passed, "generated": True,
                    "input_tokens": 10, "output_tokens": 5,
                    "error": None, "session_error": None,
                })
            return rows

        dataset = measured_dataset({
            "arm_a": arm_rows([False, False, False, False]),
            "arm_b": [
                # i0: B pass/C pass; i1: B fail/C pass; i2: B infrastructure;
                # i3: B pass/C content failure (retained).
                {"model": "m", "intent_id": "i0", "seed": 1, "pass": True,
                 "generated": True, "input_tokens": 10, "output_tokens": 5,
                 "error": None, "session_error": None},
                {"model": "m", "intent_id": "i1", "seed": 1, "pass": False,
                 "generated": True, "input_tokens": 10, "output_tokens": 5,
                 "error": None, "session_error": None},
                {"model": "m", "intent_id": "i2", "seed": 1, "pass": False,
                 "generated": False, "input_tokens": 0, "output_tokens": 0,
                 "error": "HTTP 502 Bad Gateway", "session_error": None},
                {"model": "m", "intent_id": "i3", "seed": 1, "pass": True,
                 "generated": True, "input_tokens": 10, "output_tokens": 5,
                 "error": None, "session_error": None},
            ],
            "arm_c": [
                {"model": "m", "intent_id": "i0", "seed": 1, "pass": True,
                 "generated": True, "input_tokens": 10, "output_tokens": 5,
                 "error": None, "session_error": None},
                {"model": "m", "intent_id": "i1", "seed": 1, "pass": True,
                 "generated": True, "input_tokens": 10, "output_tokens": 5,
                 "error": None, "session_error": None},
                {"model": "m", "intent_id": "i2", "seed": 1, "pass": True,
                 "generated": True, "input_tokens": 10, "output_tokens": 5,
                 "error": None, "session_error": None},
                {"model": "m", "intent_id": "i3", "seed": 1, "pass": False,
                 "generated": True, "input_tokens": 10, "output_tokens": 5,
                 "error": "no .oxoflow file produced", "session_error": None},
            ],
        })
        result = per_protocol_sensitivity(dataset)
        self.assertEqual(result["status"], "computed")
        self.assertEqual(result["infrastructure_cells"]["arm_b"]["count"], 1)
        self.assertEqual(result["infrastructure_cells"]["arm_c"]["count"], 0)
        comparison = result["comparisons"]["arm_c_vs_arm_b"]
        # i2 (infrastructure) is the only dropped pair; the content failure
        # at i3 stays in and is counted as c.
        self.assertEqual(comparison["paired_cells"], 3)
        self.assertEqual(comparison["dropped_pairs"], 1)
        self.assertEqual((comparison["b"], comparison["c"]), (1, 1))

    def test_paired_analysis_drops_infrastructure_in_either_arm(self):
        # D4: a pair must be dropped when EITHER arm's cell is infrastructure.
        # i1 fails in the first arm (B), i2 in the second arm (C); i3 is a
        # content failure and stays in.
        def cell(intent, passed, *, generated=True, tokens=(10, 5),
                 error=None):
            return {
                "model": "m", "intent_id": intent, "seed": 1,
                "pass": passed, "generated": generated,
                "input_tokens": tokens[0], "output_tokens": tokens[1],
                "error": error, "session_error": None,
            }

        dataset = measured_dataset({
            "arm_a": [cell("i0", False), cell("i1", False),
                      cell("i2", False), cell("i3", False)],
            "arm_b": [
                cell("i0", True),
                cell("i1", False, generated=False, tokens=(0, 0),
                     error="HTTP 503 Service Unavailable"),
                cell("i2", True),
                cell("i3", True),
            ],
            "arm_c": [
                cell("i0", True),
                cell("i1", True),
                cell("i2", True, generated=False, tokens=(0, 0),
                     error="connection reset by peer"),
                cell("i3", False, error="no .oxoflow file produced"),
            ],
        })
        result = per_protocol_sensitivity(dataset)
        comparison = result["comparisons"]["arm_c_vs_arm_b"]
        self.assertEqual(comparison["paired_cells"], 2)
        self.assertEqual(comparison["dropped_pairs"], 2)
        # i0 (both pass) and i3 (B pass / C content failure -> c).
        self.assertEqual((comparison["b"], comparison["c"]), (0, 1))
        self.assertEqual(result["infrastructure_cells"]["arm_b"]["count"], 1)
        self.assertEqual(result["infrastructure_cells"]["arm_c"]["count"], 1)

    def test_per_protocol_is_unavailable_without_generation_metadata(self):
        result = per_protocol_sensitivity(measured_dataset({
            "arm_a": [{"model": "m", "intent_id": "i", "seed": 1, "pass": True}],
            "arm_b": [{"model": "m", "intent_id": "i", "seed": 1, "pass": True}],
            "arm_c": [{"model": "m", "intent_id": "i", "seed": 1, "pass": True}],
        }))
        self.assertEqual(result["status"], "unavailable")

    def test_per_protocol_keys_include_the_model(self):
        # Two models sharing one intent/seed must stay distinct (M7).
        rows = []
        for model, passed in (("model-a", True), ("model-b", False)):
            rows.append({
                "model": model, "intent_id": "i", "seed": 1,
                "pass": passed, "generated": True,
                "input_tokens": 1, "output_tokens": 1,
                "error": None, "session_error": None,
            })
        dataset = measured_dataset({
            "arm_a": [dict(row) for row in rows],
            "arm_b": [dict(row) for row in rows],
            "arm_c": [dict(row) for row in rows],
        })
        result = per_protocol_sensitivity(dataset)
        self.assertEqual(
            result["comparisons"]["arm_c_vs_arm_b"]["paired_cells"], 2
        )


class ModelAwareGroupingTests(unittest.TestCase):
    def test_intent_level_groups_by_model_and_intent(self):
        dataset = {"evidence_mode": "measured_results", "inferential": True,
                   "source_files": [], "arm_a": [], "arm_b": [], "arm_c": []}
        for model in ("model-a", "model-b"):
            for arm, passed in (("arm_a", False), ("arm_b", True),
                                ("arm_c", bool(model == "model-a"))):
                dataset[arm].append({
                    "model": model, "intent_id": "same-intent", "seed": 1,
                    "pass": passed,
                })
        sensitivity = intent_level_sensitivity(dataset)
        comparison = sensitivity["all"]["arm_c_vs_arm_b"]
        # Two (model, intent) clusters, not one overwritten cell: both B
        # clusters pass, only model-a passes in C -> one discordant c.
        self.assertEqual((comparison["b"], comparison["c"]), (0, 1))
        # D6: `any` distinguishes per-model clusters from a merged intent
        # cluster (merged: C has [True, False] -> any=True, so 0/0).
        self.assertEqual(
            (sensitivity["any"]["arm_c_vs_arm_b"]["b"],
             sensitivity["any"]["arm_c_vs_arm_b"]["c"]),
            (0, 1),
        )


class TierRateTests(unittest.TestCase):
    def test_per_tier_rates_count_layer_c_over_specified_rows(self):
        rows = {
            "arm_a": [
                {"tier": "easy", "pass": True},
                {"tier": "easy", "pass": False},
                {"tier": "hard", "pass": False},
            ],
            "arm_b": [
                {"tier": "easy", "pass": True},
                {"tier": "easy", "pass": True},
                {"tier": "hard", "pass": False},
            ],
            "arm_c": [
                {"tier": "easy", "pass": True},
                {"tier": "easy", "pass": True},
                {"tier": "hard", "pass": True},
            ],
        }
        table = per_tier_rates(rows)
        self.assertEqual(table["status"], "computed")
        self.assertEqual(table["tiers"], ["easy", "hard"])
        self.assertEqual(table["arms"]["arm_a"]["easy"]["pass_count"], 1)
        self.assertEqual(table["arms"]["arm_b"]["easy"]["pass_count"], 2)
        self.assertEqual(table["arms"]["arm_c"]["hard"]["pass_count"], 1)

    def test_synthetic_report_renders_the_tier_table(self):
        report = analyze_arms(generate_synthetic_benchmark_dataset(6),
                             bootstrap_rounds=0)
        self.assertEqual(report["per_tier_rates"]["status"], "computed")
        markdown = render_markdown_report(report)
        self.assertIn("Per-tier pass rates", markdown)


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
        report = analyze_arms(self._measured_dataset(), bootstrap_rounds=0,
                              require_plan=False)
        self.assertEqual(report["paired_cells"], 1)
        for arm in ("arm_a", "arm_b", "arm_c"):
            self.assertEqual(report["metrics"][arm]["total_samples"], 1)
        comparison = report["comparisons"]["arm_c_vs_arm_b"]
        self.assertEqual((comparison["b"], comparison["c"]), (0, 0))
        self.assertEqual(comparison["p_value_exact"], 1.0)

    def test_vague_cells_are_reported_descriptively(self):
        report = analyze_arms(self._measured_dataset(), bootstrap_rounds=0,
                              require_plan=False)
        vague = report["vague_only"]
        self.assertIsNotNone(vague)
        self.assertEqual(vague["arms"]["arm_a"]["pass_count"], 0)
        self.assertEqual(vague["arms"]["arm_b"]["pass_count"], 0)
        self.assertEqual(vague["arms"]["arm_c"]["pass_count"], 1)
        self.assertIn("never compared", vague["description"])

    def test_with_vague_sensitivity_includes_them_and_is_labeled(self):
        report = analyze_arms(self._measured_dataset(), bootstrap_rounds=0,
                              require_plan=False)
        sensitivity = report["with_vague_sensitivity"]
        self.assertIsNotNone(sensitivity)
        self.assertIn("SENSITIVITY ONLY", sensitivity["description"])
        self.assertEqual(sensitivity["paired_cells"], 2)
        comparison = sensitivity["comparisons"]["arm_c_vs_arm_b"]
        self.assertEqual((comparison["b"], comparison["c"]), (1, 0))

    def test_markdown_labels_every_population(self):
        markdown = render_markdown_report(
            analyze_arms(self._measured_dataset(), bootstrap_rounds=0,
                         require_plan=False)
        )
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
        report = analyze_arms(dataset, bootstrap_rounds=0, require_plan=False)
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
        report = analyze_arms(self._measured_dataset(), bootstrap_rounds=0,
                              exclude_vague=False, require_plan=False)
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
                run_record(variant, "vague", 1, True, vague=True)
                for variant in ("unconstrained", "syntax-only", "full-contract")
            ]
            write_results(root, runs)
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
        report = analyze_arms(self._dataset(), bootstrap_rounds=0,
                              exclude_vague=False, require_plan=False)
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
                row["pass"] = row["gates_pass"] and row["fidelity_pass"]
        report = analyze_arms(dataset, bootstrap_rounds=0,
                              exclude_vague=False, require_plan=False)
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
            analyze_arms(self._dataset(), bootstrap_rounds=0,
                         exclude_vague=False, require_plan=False)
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
            analyze_arms(dataset, bootstrap_rounds=0,
                         exclude_vague=False, require_plan=False)
        )
        self.assertIn("legacy judge v1 data", markdown)
        self.assertIn("layer (c) equals layer (b)", markdown)


class HistoricalV1RegressionTests(unittest.TestCase):
    """The committed 2026-11-28 analysis must not change under v2 judging.

    Re-derives the all-cells statistics from the committed sanitized
    manifest and requires equality with the committed stats artifact
    (pass counts, raw/Edwards/exact/Holm p-values, discordant pairs). The
    renamed keys carry the same numbers: ``p_value_chi2``/``p_value_holm_chi2``
    are the historical Edwards family; ``p_value_exact``/``p_value_holm`` are
    the exact family that is now the generic primary.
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
        report = analyze_arms(dataset, bootstrap_rounds=0,
                              exclude_vague=False)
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
            self.assertEqual(actual["b"], expected["b"], pair)
            self.assertEqual(actual["c"], expected["c"], pair)
            self.assertEqual(actual["p_value_exact"],
                             expected["p_value_exact"], pair)
            self.assertEqual(actual["p_value_chi2"], expected["p_value"], pair)
            self.assertEqual(round(actual["p_value_holm_chi2"], 6),
                             expected["p_value_holm"], pair)
            self.assertEqual(round(actual["p_value_holm"], 6),
                             expected["p_value_holm_exact"], pair)

    def test_legacy_rows_are_not_retroactively_guarded(self):
        dataset, _ = self._committed()
        report = analyze_arms(dataset, bootstrap_rounds=0,
                              exclude_vague=False)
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


class CliWiringTests(unittest.TestCase):
    """The CLI must wire the same primary semantics and fail closed on input."""

    def test_synthetic_cli_writes_both_artifacts(self):
        with tempfile.TemporaryDirectory() as tmp:
            out_json = Path(tmp) / "stats.json"
            out_md = Path(tmp) / "stats.md"
            argv = [sys.argv[0], "--synthetic-fixture",
                    "--bootstrap-rounds", "0",
                    "--out-json", str(out_json), "--out-md", str(out_md)]
            buffer = io.StringIO()
            with patch.object(sys, "argv", argv), contextlib.redirect_stdout(buffer):
                statistical_report.main()
            payload = json.loads(out_json.read_text())
            self.assertEqual(payload["primary_test"], PRIMARY_TEST)
            self.assertIn("PRIMARY", buffer.getvalue())
            self.assertIn("Synthetic Statistical Analysis Fixture",
                          out_md.read_text())

    def test_cli_analyzes_a_run_eval_shaped_campaign(self):
        # D1 end-to-end: the frozen §8 command must accept the harness's real
        # `sha256:`-prefixed payload and produce the pre-registered analysis.
        with tempfile.TemporaryDirectory() as tmp:
            dataset = write_frozen_campaign(tmp, DISAGREEMENT_PATTERNS)
            self.assertEqual(dataset["campaign"]["intents_sha256"],
                             _fixture_sha256())
            out_json = Path(tmp) / "stats.json"
            out_md = Path(tmp) / "stats.md"
            argv = [sys.argv[0], "--results-dir", tmp,
                    "--bootstrap-rounds", "0",
                    "--out-json", str(out_json), "--out-md", str(out_md)]
            with patch.object(sys, "argv", argv), \
                    contextlib.redirect_stdout(io.StringIO()):
                statistical_report.main()
            payload = json.loads(out_json.read_text())
            self.assertEqual(payload["plan"]["status"], "validated")
            self.assertEqual(payload["primary_label"], "pre-registered")
            self.assertEqual(payload["paired_cells"], 99)
            self.assertEqual(payload["campaign"]["intents_sha256"],
                             _fixture_sha256())
            self.assertIn("PRE-REGISTERED PRIMARY", out_md.read_text())

    def test_cli_refuses_a_non_frozen_results_directory(self):
        with tempfile.TemporaryDirectory() as tmp:
            runs = [
                run_record(variant, "rna-seq", 1, variant != "unconstrained")
                for variant in ("unconstrained", "syntax-only", "full-contract")
            ]
            write_results(Path(tmp), runs)
            argv = [sys.argv[0], "--results-dir", tmp]
            stderr = io.StringIO()
            with patch.object(sys, "argv", argv), \
                    contextlib.redirect_stdout(io.StringIO()), \
                    contextlib.redirect_stderr(stderr):
                with self.assertRaises(SystemExit) as raised:
                    statistical_report.main()
            self.assertEqual(raised.exception.code, 2)
            self.assertIn("campaign metadata", stderr.getvalue())


def _canonicalize_floats(value):
    """Round every float to 12 significant digits, recursively.

    JSON floats can differ in the last bit across platforms: the Edwards
    sensitivity p-value goes through ``math.exp`` (the ``erfc``
    approximation), whose libm implementation is not bit-identical on macOS
    and Linux (e.g. 2.856032007695817e-18 vs 2.8560320076958175e-18). The
    analysis and the committed evidence are unchanged; the snapshot hash
    canonicalizes floats so last-bit libm noise cannot fail a cross-platform
    gate, while structure and 12 significant digits remain pinned.
    """
    if isinstance(value, float):
        return float(f"{value:.12g}")
    if isinstance(value, dict):
        return {key: _canonicalize_floats(item) for key, item in value.items()}
    if isinstance(value, list):
        return [_canonicalize_floats(item) for item in value]
    return value


class V2ByteIdenticalSnapshotTests(unittest.TestCase):
    """The v2/v1 analysis output must not drift when v3 support is added.

    Byte-identical means: every v2 artifact is the same bytes as the
    pre-v3 instrument produced, EXCEPT the instrument's own identity row
    (its SHA-256 is by definition the file's hash and necessarily changes
    when the file changes). The synthetic fixture is deterministic; the
    committed v2 campaign is the executed 2026-11-29/30 dataset.

    Raw JSON floats can differ in the last bit across libm/platform
    implementations (the Edwards ``exp`` path); ``_json_sha`` therefore
    rounds each float to 12 significant digits before hashing. The Markdown
    and console hashes stay raw because those surfaces render p-values
    rounded. The committed evidence bytes and the v2 instrument identity are
    not changed.
    """

    INSTRUMENT_LINE = re.compile(r"^\| Analysis instrument \|.*$", re.MULTILINE)

    @classmethod
    def setUpClass(cls):
        dataset = generate_synthetic_benchmark_dataset(36)
        cls.synthetic_rounds0 = analyze_arms(
            dataset, bootstrap_rounds=0, require_plan=False
        )
        cls.synthetic_rounds2000 = analyze_arms(
            dataset, bootstrap_rounds=2000, require_plan=False
        )
        repo = Path(__file__).resolve().parents[2]
        results = (repo / "docs" / "superpowers" / "audits" / "data"
                   / "ai-synthesis-ablation-v2-20261129-194255-results.json")
        cls._tmp = tempfile.TemporaryDirectory()
        (Path(cls._tmp.name) / "results.json").write_bytes(results.read_bytes())
        cls.v2_campaign = analyze_arms(
            load_benchmark_results(Path(cls._tmp.name)),
            bootstrap_rounds=0, require_plan=True,
        )

    @classmethod
    def tearDownClass(cls):
        cls._tmp.cleanup()

    @staticmethod
    def _json_sha(report):
        payload = json.loads(json.dumps(report, indent=2))
        payload.pop("instrument", None)
        canonical = _canonicalize_floats(payload)
        return hashlib.sha256(
            json.dumps(canonical, indent=2).encode()
        ).hexdigest()

    @classmethod
    def _md_sha(cls, report):
        markdown = cls.INSTRUMENT_LINE.sub(
            "| Analysis instrument | <instrument> |",
            render_markdown_report(report),
        )
        return hashlib.sha256(markdown.encode()).hexdigest()

    @staticmethod
    def _console_sha(report):
        buffer = io.StringIO()
        with contextlib.redirect_stdout(buffer):
            print_console_report(report)
        return hashlib.sha256(buffer.getvalue().encode()).hexdigest()

    def test_synthetic_rounds0_artifacts_are_frozen(self):
        # Pins computed with the pre-v3 instrument (52028fb5…); any v2
        # analysis change fails this test.
        self.assertEqual(
            self._json_sha(self.synthetic_rounds0),
            "a2b64855d4a484fed29fdb2d68fd070c0ef8f49be6d39e8a5d5787044d7f919d",
        )
        self.assertEqual(
            self._md_sha(self.synthetic_rounds0),
            "dc2c3beac7193b3fbb64bbded1247cf16a53b122cbf135071eaeae86c6240221",
        )
        self.assertEqual(
            self._console_sha(self.synthetic_rounds0),
            "359842f1286de5dc0e82652f334a525259f6f43da0faa8c23417dea2da1e9c26",
        )

    def test_synthetic_rounds2000_artifacts_are_frozen(self):
        self.assertEqual(
            self._json_sha(self.synthetic_rounds2000),
            "040254d446f3fc48e89c66d337c45dc775366233a0223c77a7f8b60203d8c766",
        )
        self.assertEqual(
            self._md_sha(self.synthetic_rounds2000),
            "ed334bfdd1486d15da2b0337eceff183790a50b01e484ba4a729bbf25bdcf587",
        )
        self.assertEqual(
            self._console_sha(self.synthetic_rounds2000),
            "ed6fdb74516472289560f0cc9a9cad753d16f5bab071c9b0e813bcb841bae7df",
        )

    def test_committed_v2_campaign_artifacts_are_frozen(self):
        # The executed v2 campaign (2026-11-29/30) re-analyzed by this
        # instrument; pins the full measured v2 surface.
        self.assertEqual(
            self._json_sha(self.v2_campaign),
            "e3b3c35c80f3ffabd483d9d000f863a3285506f069c98ff2ebd709a00e2428e9",
        )
        self.assertEqual(
            self._md_sha(self.v2_campaign),
            "c971438d48c2458d61bcf05b7d1432c15bc0be4af95246df711c3c51ce6cfa18",
        )
        self.assertEqual(
            self._console_sha(self.v2_campaign),
            "d6d7ed8c4090ca3d74a767c885f837d210c18d43cfc9c0f75d1124ff88068faa",
        )

    def test_v2_reports_carry_no_v3_only_surfaces(self):
        report = self.synthetic_rounds0
        self.assertNotIn("provider_analysis", report)
        self.assertNotIn("resource_basis", report)
        self.assertNotIn("primary_layer", report)
        self.assertEqual(report["primary_test"], PRIMARY_TEST)
        self.assertEqual(report["judge"]["layers"],
                         ["gates_only", "gates_fidelity",
                          "gates_fidelity_method_guard"])
        self.assertEqual(report["judge_consistency"]["primary_pass_source"],
                         "layer_c")
        for comparison in report["comparisons"].values():
            self.assertEqual(comparison["test_family"], "primary")
        markdown = render_markdown_report(report)
        self.assertNotIn("Provider analysis", markdown)
        self.assertNotIn("Resource basis", markdown)


# ── v3 (held-out, three requested provider aliases) ─────────────────────────

V3_FIXTURE_PATH = Path(statistical_report.__file__).resolve().with_name(
    "intents-v3.json"
)
V3_MODELS = ("DeepSeek", "GLM", "Qwen")
# The endpoint's response `model` field per requested alias (the GLM quirk).
V3_REPORTED_MODEL = {"DeepSeek": "DeepSeek", "GLM": "DeepSeek", "Qwen": "Qwen"}


def _v3_intents():
    return json.loads(V3_FIXTURE_PATH.read_text())["intents"]


def v3_campaign_metadata(seeds=2, models=V3_MODELS):
    """Campaign metadata in run_eval's real v3 recorded format."""
    import run_eval

    intents = _v3_intents()
    cells = run_eval.planned_cells(
        list(models), list(run_eval.ARMS), intents, seeds, "interleaved"
    )
    return {
        "stamp": "test-v3-stamp",
        "generated_at": "2026-11-30T00:00:00+00:00",
        "provider": "openai",
        "default_model": "DeepSeek",
        "arm_a_protocol": "openai",
        "profile": "compact",
        "attempts": 1,
        "max_retries": None,
        "budget_env": {
            "OXO_FLOW_AI_TIMEOUT_SECS": "600",
            "OXO_FLOW_AI_MAX_TOKENS": "16384",
        },
        "creds_source": "config",
        "judge": run_eval.judge_metadata(
            intents, method_steps_declared=True
        ),
        "seeds": seeds,
        "run_order": "interleaved",
        # The harness records `custom` for an explicit --intents fixture.
        "intents_version": "custom",
        "intents_file": "intents-v3.json",
        "intents_sha256": run_eval.sha256_file(V3_FIXTURE_PATH),
        "harness_sha256": (
            "sha256:" + statistical_report.FROZEN_V3_HARNESS_SHA256
        ),
        "binary_sha256": "sha256:" + "a" * 64,
        "cell_plan_sha256": run_eval.cell_plan_digest(cells),
        "campaign_note": "provider-free v3 unit-test campaign",
    }


def v3_run_record(model, intent, seed, variant, passed):
    declared = [step["id"] for step in intent.get("method_steps", [])]
    missing = [] if passed or not declared else [declared[0]]
    return {
        "variant": variant,
        "intent_id": intent["id"],
        "tier": intent["tier"],
        "domain": intent["domain"],
        "model": model,
        "requested_model": model,
        "reported_model": V3_REPORTED_MODEL[model],
        "seed": seed,
        "vague": bool(intent.get("vague")),
        "profile": "compact",
        "forbids": list(intent.get("forbids", [])),
        "generated": True,
        "input_tokens": 100,
        "output_tokens": 50,
        "est_cost_usd": 0.01,
        "wall_s": 10.0,
        "error": None,
        "all_gates_pass": True,
        "fidelity_pass": True,
        "method_guard_pass": True,
        "method_forbidden": [],
        "method_steps_pass": bool(passed),
        "method_steps_missing": missing,
        "success": bool(passed),
    }


def v3_campaign_runs(patterns=None, models=V3_MODELS, seeds=2):
    """Full v3 run rows; ``patterns`` overrides specific (model, intent, seed).

    Each override maps to an ``(a, b, c)`` pass tuple; the default is all
    three arms passing.
    """
    patterns = patterns or {}
    runs = []
    for model in models:
        for intent in _v3_intents():
            for seed in range(1, seeds + 1):
                if intent.get("vague"):
                    outcome = (True, True, True)
                else:
                    outcome = patterns.get(
                        (model, intent["id"], seed), (True, True, True)
                    )
                for variant, passed in zip(
                    ("unconstrained", "syntax-only", "full-contract"),
                    outcome,
                ):
                    runs.append(v3_run_record(
                        model, intent, seed, variant, passed
                    ))
    return runs


def v3_campaign_payload(patterns=None, models=V3_MODELS, seeds=2):
    return {
        "runs": v3_campaign_runs(patterns, models=models, seeds=seeds),
        **v3_campaign_metadata(seeds=seeds, models=models),
    }


def write_v3_campaign(root, payload):
    Path(root, "results.json").write_text(json.dumps(payload))
    return load_benchmark_results(Path(root))


class V3PlanGuardTests(unittest.TestCase):
    """The v3 campaign plan (fixture/harness/cells/models/execution) fails closed."""

    def test_frozen_v3_plan_validates(self):
        with tempfile.TemporaryDirectory() as tmp:
            dataset = write_v3_campaign(tmp, v3_campaign_payload())
            report = analyze_arms(dataset, bootstrap_rounds=0,
                                  require_plan=True)
        plan = report["plan"]
        self.assertEqual(plan["status"], "validated")
        self.assertEqual(plan["intents_version"], "v3")
        self.assertEqual(plan["models"], list(V3_MODELS))
        self.assertEqual(plan["provider_family"], list(V3_MODELS))
        self.assertEqual(plan["primary_layer"],
                         "gates_fidelity_method_steps_method_guard")
        self.assertEqual(plan["cell_plan_verification"], "verified")
        self.assertEqual(plan["specified_intents"], 33)
        self.assertEqual(plan["vague_intents"], 3)
        self.assertEqual(plan["seeds"], [1, 2])
        self.assertEqual(
            plan["planned_cells_per_arm"],
            {"primary_specified": 198,
             "primary_specified_per_provider": 66,
             "vague": 18,
             "all": 216},
        )
        self.assertEqual(plan["planned_total_cells"], 648)
        self.assertEqual(plan["actual_primary_paired_cells"], 198)
        # The three-alias order is part of the frozen cell plan.
        self.assertEqual(
            plan["cell_plan_sha256"],
            "c270e5810eeb6df1d56cf66bc416a422768f01da4e78a88841aea14dcd3417f6",
        )
        self.assertEqual(
            statistical_report.FROZEN_V3_INTENTS_SHA256,
            "5c7d882ab1a14f857214d72859542af973b4a986241339591c39b6e0f3cda954",
        )
        self.assertEqual(
            statistical_report.FROZEN_V3_HARNESS_SHA256,
            "abd7b27afa08f6433e9945b54262de211e59cf6bfc378683037833b9db6d5edb",
        )
        self.assertEqual(report["paired_cells"], 198)
        self.assertEqual(report["all_cells_per_arm"], 216)
        self.assertEqual(report["primary_test"],
                         statistical_report.FROZEN_V3_PRIMARY_TEST)
        self.assertEqual(report["secondary_test"],
                         statistical_report.FROZEN_V3_SECONDARY_TEST)
        self.assertEqual(report["primary_layer"],
                         "gates_fidelity_method_steps_method_guard")
        self.assertEqual(report["primary_label"], "pre-registered")
        provider_analysis = report["provider_analysis"]
        self.assertEqual(provider_analysis["primary"]["label"],
                         "pre-registered")
        for provider in V3_MODELS:
            entry = provider_analysis["providers"][provider]
            # The provider primary is the specified-intent population only:
            # 33 intents × 2 seeds = 66 paired cells (72 all-cells/arm).
            self.assertEqual(entry["paired_cells"], 66, provider)
            self.assertEqual(entry["all_cells_per_arm"], 72, provider)
        markdown = render_markdown_report(report)
        self.assertIn("Provider analysis — PRE-REGISTERED PRIMARY", markdown)

    def _reject(self, mutate, pattern):
        payload = v3_campaign_payload()
        mutate(payload)
        with tempfile.TemporaryDirectory() as tmp:
            dataset = write_v3_campaign(tmp, payload)
            with self.assertRaisesRegex(AnalysisError, pattern):
                analyze_arms(dataset, bootstrap_rounds=0, require_plan=True)

    def test_fixture_hash_deviation_fails_closed(self):
        self._reject(lambda p: p.__setitem__("intents_sha256", "0" * 64),
                     "intents_sha256")

    def test_harness_deviation_fails_closed(self):
        self._reject(
            lambda p: p.__setitem__("harness_sha256", "sha256:" + "0" * 64),
            "frozen v3 harness",
        )

    def test_cell_plan_deviation_fails_closed(self):
        import run_eval

        cells = run_eval.planned_cells(
            list(V3_MODELS), list(run_eval.ARMS), _v3_intents(), 2,
            "interleaved",
        )
        self._reject(
            lambda p: p.__setitem__(
                "cell_plan_sha256", run_eval.cell_plan_digest(cells[:-1])
            ),
            "cell plan",
        )

    def test_seed_and_order_deviations_fail_closed(self):
        self._reject(lambda p: p.__setitem__("seeds", 3), "seed plan")
        self._reject(lambda p: p.__setitem__("run_order", "serial"),
                     "run_order")

    def test_execution_parameter_deviations_fail_closed(self):
        mutations = {
            "profile": (lambda p: p.__setitem__("profile", "full"), "profile"),
            "attempts": (lambda p: p.__setitem__("attempts", 2), "attempts"),
            "max_retries": (
                lambda p: p.__setitem__("max_retries", 5), "max_retries"),
            "max_retries missing": (
                lambda p: p.pop("max_retries"), "max_retries"),
            "budget": (
                lambda p: p.__setitem__("budget_env", {
                    "OXO_FLOW_AI_MAX_TOKENS": "4096"}), "budget_env"),
            "budget context": (
                lambda p: p["budget_env"].__setitem__(
                    "OXO_FLOW_AI_CONTEXT_TOKENS", "131072"), "budget_env"),
            "creds_source": (
                lambda p: p.__setitem__("creds_source", "env"),
                "creds_source"),
            "judge version": (
                lambda p: p["judge"].__setitem__("version", "v2"),
                "judge version"),
            "judge primary layer": (
                lambda p: p["judge"].__setitem__(
                    "primary_layer", "gates_fidelity_method_guard"),
                "primary_layer"),
            "judge layers": (
                lambda p: p["judge"].__setitem__(
                    "layers", ["gates_only", "gates_fidelity",
                               "gates_fidelity_method_guard"]),
                "judge metadata"),
            "judge method steps": (
                lambda p: p["judge"]["method_steps"].pop(
                    next(iter(p["judge"]["method_steps"]))),
                "judge metadata"),
        }
        for name, (mutate, pattern) in mutations.items():
            with self.subTest(parameter=name):
                self._reject(mutate, pattern)

    def test_model_family_deviations_fail_closed(self):
        def drop_glm(payload):
            payload["runs"] = [row for row in payload["runs"]
                               if row["model"] != "GLM"]

        def rename_one_row(payload):
            for row in payload["runs"]:
                if row["model"] == "Qwen":
                    row["model"] = "GLM-4"
                    row["requested_model"] = "GLM-4"
                    break

        def mismatch_requested(payload):
            for row in payload["runs"]:
                if row["model"] == "Qwen":
                    row["requested_model"] = "DeepSeek"
                    break

        self._reject(drop_glm, "provider family")
        self._reject(rename_one_row, "pre-registered requested aliases")
        self._reject(mismatch_requested, "requested_model")
        self._reject(lambda p: p.__setitem__("provider", ""),
                     "provider must be a non-empty string")

    def test_row_deviations_fail_closed(self):
        def mutate_field(predicate, field, value):
            def mutate(payload):
                for row in payload["runs"]:
                    if predicate(row):
                        row[field] = value
                        return
                raise AssertionError("no matching row")
            return mutate

        def pop_field(predicate, field):
            def mutate(payload):
                for row in payload["runs"]:
                    if predicate(row):
                        row.pop(field)
                        return
                raise AssertionError("no matching row")
            return mutate

        first = lambda row: True  # noqa: E731
        self._reject(pop_field(first, "method_steps_pass"),
                     "no method-step verdict")
        self._reject(pop_field(first, "method_guard_pass"),
                     "no method-guard verdict")
        self._reject(mutate_field(first, "profile", "full"), "profile")
        self._reject(mutate_field(first, "tier", "impossible"), "tier")
        self._reject(mutate_field(first, "method_steps_missing", ["bogus"]),
                     "undeclared method step")
        self._reject(mutate_field(first, "method_steps_pass", False),
                     "method_steps_pass disagrees")
        vague_row = lambda row: row["vague"]  # noqa: E731
        self._reject(mutate_field(vague_row, "vague", False),
                     "vague flag")

    def test_missing_and_extra_cells_fail_closed(self):
        def drop_one_cell(payload):
            payload["runs"].pop()

        def extra_model_cell(payload):
            row = dict(payload["runs"][0])
            row["intent_id"] = "not-in-the-fixture"
            payload["runs"].append(row)

        self._reject(drop_one_cell, "frozen v3 cell plan")
        self._reject(extra_model_cell, "not in the frozen v3 fixture")

    def test_v3_identity_is_detected_without_the_judge_version(self):
        # The v3 fixture hash alone routes the dataset to the v3 guard; the
        # missing judge version fails there, never as a v2 "intent set" error.
        def drop_judge(payload):
            payload.pop("judge")

        self._reject(drop_judge, "judge metadata is missing")

    def test_fixture_drift_is_detected(self):
        payload = json.loads(V3_FIXTURE_PATH.read_text())
        payload["description"] = str(payload.get("description", "")) + " "
        with tempfile.TemporaryDirectory() as tmp:
            drifted = Path(tmp) / "intents-v3.json"
            drifted.write_text(json.dumps(payload))
            with patch.object(statistical_report, "FROZEN_V3_INTENTS_PATH",
                              drifted):
                with self.assertRaisesRegex(AnalysisError, "drifted"):
                    statistical_report.load_frozen_v3_plan()

    def test_cli_refuses_a_non_frozen_v3_payload(self):
        payload = v3_campaign_payload()
        payload["profile"] = "full"
        with tempfile.TemporaryDirectory() as tmp:
            write_v3_campaign(tmp, payload)
            argv = [sys.argv[0], "--results-dir", tmp]
            stderr = io.StringIO()
            with patch.object(sys, "argv", argv), \
                    contextlib.redirect_stdout(io.StringIO()), \
                    contextlib.redirect_stderr(stderr):
                with self.assertRaises(SystemExit) as raised:
                    statistical_report.main()
            self.assertEqual(raised.exception.code, 2)
            self.assertIn("profile", stderr.getvalue())


def v3_measured_row(model, intent_id, seed, passed, *, tier="medium"):
    """A measured v3 row with all cumulative judge components."""
    return {
        "model": model,
        "intent_id": intent_id,
        "seed": seed,
        "tier": tier,
        "vague": False,
        "gates_pass": True,
        "fidelity_pass": True,
        "method_guard_pass": True,
        "method_guard_reported": True,
        "method_steps_pass": bool(passed),
        "method_steps_reported": True,
        "method_steps_missing": [] if passed else ["step-1"],
        "method_forbidden": [],
        "pass": bool(passed),
        "recorded_success": bool(passed),
        "requested_model": model,
        "reported_model": V3_REPORTED_MODEL.get(model, model),
        "wall_s": 5.0,
        "tokens": 15,
        "input_tokens": 10,
        "output_tokens": 5,
        "cost": 0.01,
        "generated": True,
        "error": None,
        "session_error": None,
    }


def v3_provider_dataset(pattern_by_provider, n_intents=8):
    """Small measured v3 dataset: each provider gets n_intents × 1 seed.

    ``pattern_by_provider`` maps provider -> list of ``(a, b, c)`` tuples,
    one per intent. Every row carries an explicit method-step verdict.
    """
    dataset = measured_dataset({})
    for provider, patterns in pattern_by_provider.items():
        for index, (a, b, c) in enumerate(patterns):
            intent_id = f"i{index:02d}"
            for arm, passed in (("arm_a", a), ("arm_b", b), ("arm_c", c)):
                dataset[arm].append(v3_measured_row(
                    provider, intent_id, 1, passed
                ))
    return dataset


def patterned(provider, pattern, n_intents=8):
    return {provider: [pattern] * n_intents}


class V3DecompositionAndProviderTests(unittest.TestCase):
    """Layer (d), step-only blocks, and the provider-family analysis."""

    @classmethod
    def setUpClass(cls):
        # GLM: 8 C-only failures (c=8); Qwen: 3 B-only failures (b=3);
        # DeepSeek: no discordant cells. All cells carry step verdicts.
        dataset = v3_provider_dataset({
            "DeepSeek": [(False, True, True)] * 8,
            "GLM": [(False, True, False)] * 8,
            "Qwen": ([(False, False, True)] * 3
                     + [(False, True, True)] * 5),
        })
        cls.report = analyze_arms(dataset, bootstrap_rounds=0,
                                  require_plan=False)
        cls.provider_analysis = cls.report["provider_analysis"]

    def test_layer_d_is_the_primary_and_step_blocks_are_isolated(self):
        for arm in ("arm_a", "arm_b", "arm_c"):
            decomposition = self.report["metrics"][arm]["success_decomposition"]
            layers = decomposition["layers"]
            self.assertIn("gates_fidelity_method_steps_method_guard", layers)
            self.assertEqual(layers["gates_only"]["pass_count"], 24)
            self.assertEqual(
                self.report["metrics"][arm]["primary_pass_layer"],
                "gates_fidelity_method_steps_method_guard",
            )
        # 11 step-only failures (8 GLM C + 3 Qwen B), all at layer (c).
        self.assertEqual(
            self.report["metrics"]["arm_c"]["success_decomposition"]
            ["method_steps_blocked"], 8
        )
        self.assertEqual(
            self.report["metrics"]["arm_b"]["success_decomposition"]
            ["method_steps_blocked"], 3
        )
        self.assertEqual(self.report["judge"]["primary_layer"],
                         "gates_fidelity_method_steps_method_guard")
        self.assertEqual(len(self.report["judge"]["layers"]), 4)
        self.assertEqual(
            self.report["judge_consistency"]["primary_pass_source"], "layer_d"
        )

    def test_step_only_blocks_do_not_count_guard_blocks(self):
        decomposition = self.report["metrics"]["arm_c"]["success_decomposition"]
        self.assertEqual(decomposition["method_guard_blocked"], 0)
        self.assertEqual(decomposition["method_steps_blocked"], 8)
        self.assertEqual(decomposition["method_steps_reported"], 24)

    def test_provider_primary_is_holm_over_three_providers(self):
        primary = self.provider_analysis["primary"]
        self.assertEqual(primary["holm_family_size"], 3)
        by_provider = primary["by_provider"]
        # GLM: 8 discordant C-only -> exact p = 2/2^8; Holm 3x.
        self.assertEqual((by_provider["GLM"]["b"], by_provider["GLM"]["c"]),
                         (0, 8))
        self.assertAlmostEqual(by_provider["GLM"]["p_value_exact"],
                               2 / 2 ** 8, places=15)
        self.assertAlmostEqual(by_provider["GLM"]["p_value_holm"],
                               3 * 2 / 2 ** 8, places=15)
        self.assertTrue(by_provider["GLM"]["significant"])
        # Qwen: 3 discordant B-only -> raw p = 2/2^3; Holm 2x.
        self.assertEqual((by_provider["Qwen"]["b"], by_provider["Qwen"]["c"]),
                         (3, 0))
        self.assertAlmostEqual(by_provider["Qwen"]["p_value_exact"],
                               2 / 2 ** 3, places=15)
        self.assertAlmostEqual(by_provider["Qwen"]["p_value_holm"],
                               2 * 2 / 2 ** 3, places=15)
        self.assertFalse(by_provider["Qwen"]["significant"])
        # DeepSeek: no discordant cells.
        self.assertEqual((by_provider["DeepSeek"]["b"],
                          by_provider["DeepSeek"]["c"]), (0, 0))
        self.assertEqual(by_provider["DeepSeek"]["p_value_exact"], 1.0)
        self.assertEqual(primary["significant_providers"], ["GLM"])
        self.assertTrue(primary["any_significant"])
        self.assertFalse(primary["all_significant"])

    def test_grouping_uses_the_requested_alias_not_the_response_field(self):
        # GLM rows report `DeepSeek` in the endpoint's model field; the
        # analysis must still keep GLM as its own stratum.
        entries = self.provider_analysis["providers"]
        self.assertEqual(entries["GLM"]["paired_cells"], 8)
        self.assertEqual(entries["GLM"]["reported_model_evidence"]
                         ["reported_models"], {"DeepSeek": 24})
        self.assertEqual(entries["Qwen"]["paired_cells"], 8)
        self.assertIn("not a reliable identity discriminator",
                      statistical_report.FROZEN_V3_PROVIDER_PROBE
                      ["reported_model_note"])

    def test_pooled_stratified_secondary_is_exact(self):
        pooled = self.provider_analysis["pooled_provider_stratified"]
        self.assertEqual(pooled["test"], "pooled_sign_test")
        self.assertIn("pooled unstratified binomial",
                      pooled["test_description"])
        self.assertIn("independence assumption is approximate",
                      pooled["independence_note"])
        self.assertEqual((pooled["b"], pooled["c"]), (3, 8))
        self.assertEqual(pooled["role"], "secondary")
        expected = statistical_report.exact_two_sided_binomial_p(3, 8)
        self.assertAlmostEqual(pooled["p_value_exact"], expected, places=15)
        # van Elteren weighting differs from the equal-weight pooled test on
        # these unequal strata (a mutant that always pools fails).
        self.assertNotAlmostEqual(
            pooled["van_elteren_sensitivity"]["p_value_exact"],
            pooled["p_value_exact"], places=6,
        )

    def test_interaction_is_exploratory_and_hand_computed(self):
        interaction = self.provider_analysis["interaction"]
        self.assertEqual(interaction["status"], "computed")
        self.assertEqual(interaction["label"], "exploratory")
        self.assertNotIn("p_value", interaction)
        providers = interaction["providers"]
        # GLM C-B = 0 - 1 = -1; DeepSeek = 0; Qwen = 1 - 5/8 = 0.375.
        self.assertEqual(providers["GLM"]["b_minus_c"]["estimate"], -1.0)
        self.assertEqual(providers["DeepSeek"]["b_minus_c"]["estimate"], 0.0)
        self.assertEqual(providers["Qwen"]["b_minus_c"]["estimate"], 0.375)
        self.assertIsNone(providers["GLM"]["b_minus_c"]["ci95"])
        dod = {
            tuple(item["providers"]): item["difference_in_differences"]
            for item in interaction["pairwise_difference_in_differences"]
        }
        self.assertEqual(dod[("DeepSeek", "GLM")], 1.0)
        self.assertEqual(dod[("DeepSeek", "Qwen")], -0.375)
        self.assertEqual(dod[("GLM", "Qwen")], -1.375)

    def test_provider_metrics_carry_counts_tokens_cost_and_wall(self):
        metrics = self.provider_analysis["providers"]["GLM"]["metrics"]
        for arm in ("arm_a", "arm_b", "arm_c"):
            self.assertEqual(metrics[arm]["total_samples"], 8)
            self.assertEqual(metrics[arm]["primary_pass_layer"],
                             "gates_fidelity_method_steps_method_guard")
            self.assertIn("mean_wall_s", metrics[arm])
            self.assertIn("mean_tokens", metrics[arm])
            self.assertIn("mean_cost_usd", metrics[arm])
        self.assertEqual(metrics["arm_c"]["pass_count"], 0)
        self.assertEqual(metrics["arm_b"]["pass_count"], 8)

    def test_resource_basis_says_the_cash_cost_is_zero(self):
        basis = self.report["resource_basis"]
        self.assertEqual(basis["actual_cash_cost_usd"], 0.0)
        self.assertIn("free", basis["cost_basis"].lower())
        self.assertIn("not a bill", basis["nominal_estimate_note"])
        self.assertIn("input_tokens", basis["resource_measures"])
        self.assertIn("output_tokens", basis["resource_measures"])
        self.assertIn("wall_s", basis["resource_measures"])
        self.assertTrue(any("cash cost is $0" in item
                            for item in self.report["limitations"]))

    def test_mixed_legacy_rows_keep_layer_d_equal_to_layer_c(self):
        dataset = v3_provider_dataset(patterned("DeepSeek", (True, True, True)))
        # Keep one graded row so the arm still carries a layer-(d) surface;
        # the rest are legacy rows without a step verdict.
        for row in dataset["arm_a"][1:]:
            row.pop("method_steps_pass")
        dataset["arm_a"][0]["method_steps_reported"] = False
        report = analyze_arms(dataset, bootstrap_rounds=0, require_plan=False)
        decomposition = report["metrics"]["arm_a"]["success_decomposition"]
        self.assertEqual(
            decomposition["layers"]["gates_fidelity_method_guard"]["pass_count"],
            decomposition["layers"]
            ["gates_fidelity_method_steps_method_guard"]["pass_count"],
        )

    def test_provider_analysis_requires_at_least_two_providers(self):
        dataset = v3_provider_dataset(patterned("DeepSeek", (False, True, True)))
        interaction = statistical_report.provider_arm_interaction(
            dataset, rounds=0
        )
        self.assertEqual(interaction["status"], "unavailable")


class StratifiedExactTestTests(unittest.TestCase):
    """Known-value oracles for the exact provider-stratified sign test."""

    @staticmethod
    def _brute_force_van_elteren(strata):
        null = {Fraction(0): 1}
        observed = Fraction(0)
        for _label, b, c in strata:
            n = b + c
            weight = Fraction(1, n + 1)
            distribution = {}
            for x in range(n + 1):
                statistic = weight * (2 * x - n)
                distribution[statistic] = (
                    distribution.get(statistic, 0) + math.comb(n, x)
                )
            merged = {}
            for left, left_count in null.items():
                for right, right_count in distribution.items():
                    key = left + right
                    merged[key] = (merged.get(key, 0)
                                   + left_count * right_count)
            null = merged
            observed += weight * (b - c)
        total = sum(null.values())
        return sum(count for statistic, count in null.items()
                   if abs(statistic) >= abs(observed)) / total

    def test_single_stratum_matches_the_exact_mcnemar(self):
        for b, c in ((0, 5), (5, 0), (3, 3), (10, 1), (0, 0)):
            with self.subTest(b=b, c=c):
                result = statistical_report.stratified_mcnemar_exact(
                    [("only", b, c)]
                )
                self.assertEqual(result["p_value_exact"],
                                 mcnemar_exact([True] * c + [False] * b,
                                               [False] * c + [True] * b)
                                 ["p_value_exact"])

    def test_equal_weight_strata_equal_the_pooled_binomial(self):
        strata = [("a", 10, 1), ("b", 0, 3), ("c", 2, 2)]
        result = statistical_report.stratified_mcnemar_exact(strata)
        self.assertEqual((result["b"], result["c"]), (12, 6))
        self.assertEqual(result["p_value_exact"],
                         statistical_report.exact_two_sided_binomial_p(12, 6))

    def test_van_elteren_sensitivity_matches_brute_force(self):
        cases = [
            [("a", 3, 0), ("b", 0, 1)],
            [("a", 10, 1), ("b", 0, 3)],
            [("a", 5, 5), ("b", 1, 0), ("c", 0, 2)],
        ]
        for strata in cases:
            with self.subTest(strata=strata):
                result = statistical_report.stratified_mcnemar_exact(strata)
                self.assertAlmostEqual(
                    result["van_elteren_sensitivity"]["p_value_exact"],
                    self._brute_force_van_elteren(strata),
                    places=15,
                )

    def test_van_elteren_weighting_is_not_just_pooling(self):
        strata = [("a", 3, 0), ("b", 0, 1)]
        result = statistical_report.stratified_mcnemar_exact(strata)
        self.assertNotAlmostEqual(
            result["van_elteren_sensitivity"]["p_value_exact"],
            result["p_value_exact"], places=6,
        )

    def test_asymptotic_statistic_is_the_paired_score(self):
        result = statistical_report.stratified_mcnemar_exact(
            [("a", 10, 1), ("b", 0, 3)]
        )
        # (B - C)^2 / (B + C) = (10 - 4)^2 / 14 = 36/14.
        self.assertAlmostEqual(result["asymptotic"]["chi2"], 36 / 14,
                               places=4)
        self.assertAlmostEqual(
            result["asymptotic"]["p_value"],
            statistical_report.chi2_p_value_df1(36 / 14), places=15,
        )

    def test_stratum_validation_fails_closed(self):
        with self.assertRaisesRegex(AnalysisError, "at least one stratum"):
            statistical_report.stratified_mcnemar_exact([])
        for bad in ((-1, 0), (0, -2), (True, 0), (0, 1.5)):
            with self.subTest(bad=bad):
                with self.assertRaises(AnalysisError):
                    statistical_report.stratified_mcnemar_exact(
                        [("a", bad[0], bad[1])]
                    )
        with self.assertRaises(AnalysisError):
            statistical_report.stratified_mcnemar_exact([("", 1, 1)])


class InteractionBootstrapTests(unittest.TestCase):
    """The exploratory interaction must resample (model, intent) clusters."""

    @staticmethod
    def _dataset():
        dataset = measured_dataset({})
        patterns = {
            # DeepSeek: C fails on 2 of 4 intents (both seeds).
            "DeepSeek": [(False, True, False), (False, True, False),
                         (False, False, True), (False, True, True)],
            # GLM: C fails on 2 of 4 intents, all B pass.
            "GLM": [(False, True, False), (False, True, False),
                    (False, True, True), (False, True, True)],
            # Qwen: no difference.
            "Qwen": [(False, True, True)] * 4,
        }
        for model, cells in patterns.items():
            for index, (a, b, c) in enumerate(cells):
                for seed in (1, 2):
                    for arm, passed in (
                        ("arm_a", a), ("arm_b", b), ("arm_c", c),
                    ):
                        dataset[arm].append(v3_measured_row(
                            model, f"i{index}", seed, passed
                        ))
        return dataset

    def test_cluster_bootstrap_known_cis_and_determinism(self):
        dataset = self._dataset()
        result = statistical_report.provider_arm_interaction(dataset, rounds=100)
        self.assertEqual(result["status"], "computed")
        self.assertEqual(result["rounds"], 100)
        self.assertIn("cluster", result["bootstrap_unit"])
        providers = result["providers"]
        self.assertEqual(providers["DeepSeek"]["b_minus_c"],
                         {"estimate": -0.25, "ci95": [-1.0, 0.5]})
        self.assertEqual(providers["GLM"]["b_minus_c"],
                         {"estimate": -0.5, "ci95": [-1.0, 0.0]})
        self.assertEqual(providers["Qwen"]["b_minus_c"],
                         {"estimate": 0.0, "ci95": [0.0, 0.0]})
        dod = {
            tuple(item["providers"]): item
            for item in result["pairwise_difference_in_differences"]
        }
        self.assertEqual(dod[("DeepSeek", "GLM")]["ci95"], [-0.5, 1.25])
        self.assertEqual(dod[("DeepSeek", "Qwen")]["ci95"], [-1.0, 0.5])
        self.assertEqual(dod[("GLM", "Qwen")]["ci95"], [-1.0, 0.0])
        # Same call, same CIs (fixed RNG seed; cluster keys sorted).
        self.assertEqual(
            statistical_report.provider_arm_interaction(dataset, rounds=100),
            result,
        )
        # A different seed changes the resampled CIs, proving the seed and
        # the resampling unit are live.
        other = statistical_report.provider_arm_interaction(
            dataset, rounds=100, seed=99
        )
        self.assertNotEqual(other["providers"], result["providers"])


class V3ReportSurfaceTests(unittest.TestCase):
    """JSON, Markdown, and console surfaces name the v3 primary clearly."""

    @classmethod
    def setUpClass(cls):
        dataset = v3_provider_dataset({
            "DeepSeek": [(False, True, True)] * 8,
            "GLM": [(False, True, False)] * 8,
            "Qwen": ([(False, False, True)] * 3
                     + [(False, True, True)] * 5),
        })
        cls.report = analyze_arms(dataset, bootstrap_rounds=0,
                                  require_plan=False)
        cls.markdown = render_markdown_report(cls.report)
        buffer = io.StringIO()
        with contextlib.redirect_stdout(buffer):
            print_console_report(cls.report)
        cls.console = buffer.getvalue()

    def test_json_primary_is_per_provider_and_pooled_is_labeled(self):
        self.assertEqual(self.report["primary_test"],
                         "exact_two_sided_mcnemar_holm_per_provider")
        self.assertEqual(self.report["secondary_test"],
                         "pooled_sign_test")
        self.assertEqual(
            self.report["secondary_test_preregistered_label"],
            "pooled_provider_stratified_exact_sign_test",
        )
        self.assertEqual(
            self.report["secondary_test_status"],
            "post_data_label_correction",
        )
        primary = self.report["provider_analysis"]["primary"]
        self.assertEqual(primary["holm_family_size"], 3)
        self.assertEqual(primary["contrast"], "arm_c_vs_arm_b")
        self.assertEqual(self.report["provider_analysis"]["provider_family"],
                         list(V3_MODELS))
        # The pooled block is labeled descriptive; the per-provider block is
        # labeled secondary; only provider_analysis.primary is primary.
        for comparison in self.report["comparisons"].values():
            self.assertEqual(comparison["test_family"],
                             "descriptive_pooled_across_providers")
        for entry in self.report["provider_analysis"]["providers"].values():
            for comparison in entry["comparisons"].values():
                self.assertEqual(comparison["test_family"],
                                 "secondary_within_provider")
        self.assertEqual(primary["by_provider"]["GLM"]["test"],
                         "exact_two_sided_mcnemar")
        # JSON-serializable, no Fraction/NaN leakage.
        payload = json.loads(json.dumps(self.report))
        self.assertIn("provider_analysis", payload)
        self.assertEqual(payload["resource_basis"]["actual_cash_cost_usd"],
                         0.0)

    def test_markdown_names_the_provider_primary_and_step_blocks(self):
        # This dataset is programmatic (no validated frozen plan), so the
        # provider block is labelled exploratory, not pre-registered.
        for needle in (
            "Provider analysis — EXPLORATORY (no validated frozen plan)",
            "Provider family (requested aliases): **DeepSeek, GLM, Qwen**",
            "Secondary — pooled exact sign test (equal-weight provider strata)",
            "Exploratory — provider × arm interaction",
            "Pooled analysis across requested aliases (descriptive; NOT the "
            "pre-registered primary)",
            "(d) gates + fidelity + method steps + method guard",
            "Step-only blocks",
            "Resource basis",
            "Actual cash cost: $0.00",
            "not a reliable identity discriminator",
        ):
            self.assertIn(needle, self.markdown)
        # The pooled B vs C row must not be labeled as the pre-registered
        # primary; the per-provider table carries that label.
        self.assertIn("(pooled descriptive; per-provider is primary)",
                      self.markdown)
        self.assertIn("Within-provider A/B/C contrasts (secondary",
                      self.markdown)
        self.assertIn("(secondary within-provider)", self.markdown)

    def test_console_names_the_provider_primary_and_cost_basis(self):
        for needle in (
            "Provider analysis — EXPLORATORY (no validated frozen plan)",
            "Holm over the 3 provider contrasts",
            "GLM: N=8 b=0 c=8",
            "Pooled exact sign test (secondary; equal-weight provider strata)",
            "Provider x arm interaction (EXPLORATORY",
            "(d) gates+fidelity+steps+guard",
            "Resource basis: actual cash cost $0",
        ):
            self.assertIn(needle, self.console)
        self.assertIn("[primary contrast; pooled descriptive]",
                      self.console)
        self.assertNotIn("[PRIMARY]", self.console)

    def test_provider_analysis_is_absent_from_v2_reports(self):
        v2 = analyze_arms(generate_synthetic_benchmark_dataset(4),
                          bootstrap_rounds=0)
        self.assertNotIn("provider_analysis", v2)
        markdown = render_markdown_report(v2)
        self.assertNotIn("Provider analysis", markdown)


if __name__ == "__main__":
    unittest.main()
