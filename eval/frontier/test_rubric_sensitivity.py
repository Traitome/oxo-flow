"""Provider-free tests for the rubric sensitivity harness (#1445 L4).

Every test runs offline: the rater callable is monkeypatched or passed in
directly, no provider is contacted, and no test sleeps. The suite pins the
frozen protocol decisions from §16: sample determinism, tier quotas and
domain-aware preference, the ratable-only rule, blinding, cross-alias rater
assignment, order shuffling, strict parsing with one retry, the reliability
statistics, the pass cutoff, control separation, evidence sanitization, and
byte-deterministic output.
"""

import contextlib
import io
import json
import tempfile
import unittest
from pathlib import Path

import rubric_protocol as rp
import rubric_sample as rsm
import rubric_sensitivity as rs
import rubric_stats as rst

VALID_RESPONSE = json.dumps({
    "criterion_1": 4,
    "criterion_2": 4,
    "criterion_3": 4,
    "criterion_4": 3,
    "criterion_5": 3,
    "rationale": "the method chain is coherent and well specified",
})

WORKFLOW_TEXT = '[workflow]\nname = "test-workflow"\nversion = "1.0.0"\n'


def _intent(intent_id, tier="easy", domain="qc"):
    return {
        "id": intent_id,
        "tier": tier,
        "domain": domain,
        "intent": f"Intent text for {intent_id}",
    }


def _write_cell(root, alias, arm, intent_id, seed=1, generated=True,
                workflow=None, method_steps_pass=False, extra=None):
    cell = Path(root) / rsm.cell_name(alias, arm, intent_id, seed)
    cell.mkdir(parents=True, exist_ok=True)
    row = {
        "intent_id": intent_id,
        "variant": arm,
        "seed": seed,
        "requested_model": alias,
        "generated": generated,
        "method_steps_pass": method_steps_pass,
    }
    if extra:
        row.update(extra)
    (cell / "result.json").write_text(json.dumps(row))
    if workflow is not None:
        (cell / "workflow.oxoflow").write_text(workflow)
    return cell


def _populate_all(results_dir, intent_ids):
    for intent_id in intent_ids:
        for arm in rsm.ARMS:
            for alias in rsm.ALIASES:
                _write_cell(
                    results_dir, alias, arm, intent_id, seed=1,
                    generated=True,
                    workflow=f'[workflow]\nname = "wf-{intent_id}"\n',
                )


class FakeChat:
    """A scripted provider-free replacement for the rater call."""

    def __init__(self, responses=None, responder=None):
        self.responses = list(responses or [])
        self.responder = responder
        self.calls = []

    def __call__(self, creds, model, system, user, max_tokens, timeout,
                 temperature=0.0):
        self.calls.append({
            "creds": creds,
            "model": model,
            "system": system,
            "user": user,
            "max_tokens": max_tokens,
            "timeout": timeout,
            "temperature": temperature,
        })
        if self.responder is not None:
            return self.responder(model=model, user=user)
        if self.responses:
            return self.responses.pop(0)
        return (
            VALID_RESPONSE,
            {"input": 10, "output": 5, "reported_model": f"reported-{model}"},
            None,
        )


CREDS = {
    "provider": "openai",
    "api_key": "dummy",
    "api_url": "http://fake-endpoint.invalid/v1",
    "model": "DeepSeek",
}


class FrozenProtocolConstantsTests(unittest.TestCase):
    def test_frozen_protocol_constants(self):
        self.assertEqual(rsm.RUBRIC_SAMPLE_SEED, 20261202)
        self.assertEqual(rsm.RUBRIC_ORDER_SEED, 20261202)
        self.assertEqual(rst.RUBRIC_BOOTSTRAP_SEED, 20261202)
        self.assertEqual(rsm.RUBRIC_CAMPAIGN_SEED, 1)
        self.assertEqual(rsm.RUBRIC_SAMPLE_SIZE, 10)
        self.assertEqual(
            rsm.TIER_QUOTAS, {"easy": 2, "medium": 4, "hard": 4}
        )
        self.assertEqual(rst.BOOTSTRAP_RESAMPLES, 2000)
        self.assertEqual(rp.PASS_TOTAL_CUTOFF, 15)
        self.assertEqual(rst.KAPPA_FLOOR, 0.60)
        self.assertEqual(rst.ICC_FLOOR, 0.70)
        self.assertEqual(rp.MAX_TOKENS, 512)
        self.assertEqual(rp.TIMEOUT_S, 300)
        self.assertEqual(rp.TEMPERATURE, 0.0)
        self.assertEqual(rsm.ALIASES, ("DeepSeek", "GLM", "Qwen"))
        self.assertEqual(rsm.CONTROL_RATERS, ("DeepSeek", "GLM"))
        self.assertEqual(rs.FORMAT, "oxo-flow.rubric-sensitivity/v1")


class SampleSelectionTests(unittest.TestCase):
    def setUp(self):
        rows = rsm.load_intents(rsm.INTENTS_V3)
        self.specified = rsm.specified_intents(rows)
        self.vague_ids = {row["id"] for row in rows if row.get("vague")}

    def test_selects_ten_intents_with_frozen_tier_quotas(self):
        # Act
        sample = rsm.select_sample(self.specified)
        # Assert
        self.assertEqual(len(sample), 10)
        counts = {
            tier: sum(1 for row in sample if row["tier"] == tier)
            for tier in rsm.TIERS
        }
        self.assertEqual(counts, {"easy": 2, "medium": 4, "hard": 4})

    def test_excludes_vague_intents_from_the_frame(self):
        # Act
        sample = rsm.select_sample(self.specified)
        # Assert
        self.assertEqual(len(self.specified), 33)
        self.assertEqual(len(self.vague_ids), 3)
        self.assertFalse(self.vague_ids & {row["id"] for row in sample})

    def test_same_seed_selects_the_same_intents(self):
        # Arrange
        intents = [_intent(f"e{i}") for i in range(1, 5)]
        # Act
        first = rsm.select_sample(intents, quotas={"easy": 2}, size=2, seed=7)
        second = rsm.select_sample(intents, quotas={"easy": 2}, size=2, seed=7)
        # Assert
        self.assertEqual(
            [row["id"] for row in first], [row["id"] for row in second]
        )

    def test_different_seed_changes_the_tie_break_selection(self):
        # A single-domain tier has no domain novelty, so selection is purely
        # the seeded shuffle. These two seeds are known to differ.
        intents = [_intent(f"e{i}") for i in range(1, 5)]
        # Act
        first = rsm.select_sample(intents, quotas={"easy": 2}, size=2,
                                seed=rsm.RUBRIC_SAMPLE_SEED)
        second = rsm.select_sample(intents, quotas={"easy": 2}, size=2,
                                  seed=rsm.RUBRIC_SAMPLE_SEED + 1)
        # Assert
        self.assertNotEqual(
            {row["id"] for row in first}, {row["id"] for row in second}
        )

    def test_domain_aware_preference_covers_new_domains_first(self):
        # Arrange
        intents = [
            _intent("e1", domain="d1"),
            _intent("e2", domain="d1"),
            _intent("e3", domain="d2"),
            _intent("e4", domain="d2"),
        ]
        # Act
        sample = rsm.select_sample(intents, quotas={"easy": 2}, size=2, seed=1)
        # Assert
        self.assertEqual({row["domain"] for row in sample}, {"d1", "d2"})

    def test_tier_shortfall_fills_from_medium_then_hard_then_easy(self):
        # Arrange: easy has 1 of 2, medium has 6 of 4, hard has 6 of 4.
        intents = (
            [_intent("e1", tier="easy", domain="d1")]
            + [_intent(f"m{i}", tier="medium", domain=f"m{i}") for i in range(6)]
            + [_intent(f"h{i}", tier="hard", domain=f"h{i}") for i in range(6)]
        )
        # Act
        sample = rsm.select_sample(intents, quotas=rsm.TIER_QUOTAS, size=10,
                                  seed=1)
        # Assert
        counts = {
            tier: sum(1 for row in sample if row["tier"] == tier)
            for tier in rsm.TIERS
        }
        self.assertEqual(counts, {"easy": 1, "medium": 5, "hard": 4})

    def test_shortfall_larger_than_the_frame_errors(self):
        with self.assertRaises(rp.RubricError):
            rsm.select_sample([_intent("e1")], quotas={"easy": 2}, size=2)


class BlindingAndPromptTests(unittest.TestCase):
    def test_prompt_contains_only_the_intent_and_workflow_text(self):
        # Act
        prompt = rp.build_rater_prompt("An RNA-seq intent", WORKFLOW_TEXT)
        # Assert
        self.assertIn("An RNA-seq intent", prompt)
        self.assertIn(WORKFLOW_TEXT, prompt)
        for token in (
            "unconstrained", "syntax-only", "full-contract",
            "DeepSeek", "GLM", "Qwen", "governed-v3",
            "/Users/", "result.json", "method_steps_pass",
        ):
            self.assertNotIn(token, prompt)

    def test_prompt_hash_is_pinned_to_the_frozen_template(self):
        self.assertEqual(
            rp.PROMPT_SHA256,
            "sha256:28880e0c1065b54af32d6cf13b5afbb76e1f3992018c1411f741991f1dc815e1",
        )
        self.assertEqual(
            rp.SYSTEM_PROMPT_SHA256,
            "sha256:532717ac204b21a9808861cb8ec8aafc979581a25008babd2cf446b794dca85e",
        )
        self.assertIn("<INTENT TEXT>", rp.PROMPT_TEMPLATE)
        self.assertIn("<WORKFLOW TEXT>", rp.PROMPT_TEMPLATE)

    def test_blinding_leak_detects_campaign_metadata(self):
        prompt = rp.build_rater_prompt(
            "intent", "A workflow mentioning full-contract"
        )
        # Act
        leak = rsm.blinding_leak(
            prompt,
            generator="DeepSeek",
            arm="full-contract",
            cell="DeepSeek__full-contract__x__s1",
        )
        # Assert
        self.assertEqual(leak, "arm_label")

    def test_blinding_leak_detects_generator_alias(self):
        prompt = rp.build_rater_prompt("intent", "generated by DeepSeek")
        leak = rsm.blinding_leak(
            prompt,
            generator="DeepSeek",
            arm="unconstrained",
            cell="c",
        )
        self.assertEqual(leak, "generator_alias")

    def test_prompt_rejects_empty_texts(self):
        with self.assertRaises(rp.RubricError):
            rp.build_rater_prompt("", WORKFLOW_TEXT)
        with self.assertRaises(rp.RubricError):
            rp.build_rater_prompt("intent", "   ")


class ManifestTests(unittest.TestCase):
    def test_cross_alias_raters_never_generate_and_slots_differ(self):
        for generator in rsm.ALIASES:
            raters = rsm.raters_for(generator)
            self.assertEqual(len(raters), 2)
            self.assertNotIn(generator, raters)
            self.assertEqual(len(set(raters)), 2)

    def test_manifest_records_no_workflow_and_leaves_it_unscored(self):
        # Arrange
        selected = [_intent("qc-test")]
        with tempfile.TemporaryDirectory() as tmp:
            results_dir = Path(tmp) / "results"
            results_dir.mkdir()
            _write_cell(results_dir, "DeepSeek", "unconstrained", "qc-test",
                        generated=True, workflow=WORKFLOW_TEXT)
            rows = rsm.load_results_dir(results_dir, {"qc-test"})
            # Act
            manifest, texts = rsm.build_sample_manifest(
                selected, rows, results_dir,
                {"qc-test": "Intent text for qc-test"},
            )
            # Assert
            self.assertEqual(len(manifest), 9)
            ratable = [entry for entry in manifest if entry["ratable"]]
            self.assertEqual(len(ratable), 1)
            self.assertEqual(len(texts), 1)
            for entry in manifest:
                if entry["ratable"]:
                    continue
                self.assertEqual(entry["reason"], "no_workflow")
                self.assertIsNone(entry["workflow_sha256"])
            self.assertFalse(
                any("score" in entry or "total" in entry for entry in manifest)
            )

    def test_generated_cell_without_workflow_file_is_no_workflow(self):
        selected = [_intent("qc-test")]
        with tempfile.TemporaryDirectory() as tmp:
            results_dir = Path(tmp) / "results"
            results_dir.mkdir()
            _write_cell(results_dir, "GLM", "syntax-only", "qc-test",
                        generated=True, workflow=None)
            rows = rsm.load_results_dir(results_dir, {"qc-test"})
            manifest, texts = rsm.build_sample_manifest(
                selected, rows, results_dir, {"qc-test": "intent"},
            )
            entry = next(
                item for item in manifest
                if item["generator"] == "GLM"
                and item["arm"] == "syntax-only"
            )
            self.assertFalse(entry["ratable"])
            self.assertEqual(entry["reason"], "no_workflow")
            self.assertEqual(texts, {})

    def test_blinding_violation_makes_the_cell_not_ratable(self):
        selected = [_intent("qc-test")]
        with tempfile.TemporaryDirectory() as tmp:
            results_dir = Path(tmp) / "results"
            results_dir.mkdir()
            _write_cell(
                results_dir, "Qwen", "full-contract", "qc-test",
                generated=True,
                workflow="[workflow]\n# arm full-contract\n",
            )
            rows = rsm.load_results_dir(results_dir, {"qc-test"})
            manifest, texts = rsm.build_sample_manifest(
                selected, rows, results_dir, {"qc-test": "intent"},
            )
            entry = next(
                item for item in manifest
                if item["generator"] == "Qwen"
                and item["arm"] == "full-contract"
            )
            self.assertFalse(entry["ratable"])
            self.assertEqual(entry["reason"], "blinding_violation")
            self.assertIn("blinding_violation", entry)
            self.assertEqual(texts, {})

    def test_manifest_never_contains_absolute_paths(self):
        selected = [_intent("qc-test")]
        with tempfile.TemporaryDirectory() as tmp:
            results_dir = Path(tmp) / "results"
            results_dir.mkdir()
            _write_cell(results_dir, "DeepSeek", "unconstrained", "qc-test",
                        generated=True, workflow=WORKFLOW_TEXT)
            rows = rsm.load_results_dir(results_dir, {"qc-test"})
            manifest, _ = rsm.build_sample_manifest(
                selected, rows, results_dir, {"qc-test": "intent"},
            )
            serialized = json.dumps(manifest)
            self.assertNotIn(str(results_dir), serialized)
            self.assertNotIn("/Users/", serialized)
            self.assertNotIn(str(Path(tmp)), serialized)


class OrderTests(unittest.TestCase):
    def _manifest(self, count=5):
        return [
            {
                "intent_id": f"i{index}",
                "arm": rsm.ARMS[index % len(rsm.ARMS)],
                "generator": rsm.ALIASES[index % len(rsm.ALIASES)],
                "raters": list(rsm.raters_for(
                    rsm.ALIASES[index % len(rsm.ALIASES)]
                )),
                "ratable": True,
            }
            for index in range(count)
        ]

    def test_order_is_deterministic_for_the_same_seed(self):
        manifest = self._manifest()
        first = rsm.build_presentation_orders(manifest, seed=11)
        second = rsm.build_presentation_orders(manifest, seed=11)
        self.assertEqual(first, second)

    def test_order_changes_with_the_seed(self):
        manifest = self._manifest()
        first = rsm.build_presentation_orders(manifest, seed=11)
        second = rsm.build_presentation_orders(manifest, seed=12)
        self.assertNotEqual(first, second)

    def test_each_rater_sees_every_workflow_exactly_once(self):
        manifest = self._manifest()
        orders = rsm.build_presentation_orders(manifest)
        for rater, keys in orders.items():
            expected = {
                rsm.workflow_key(entry["intent_id"], entry["arm"],
                                entry["generator"])
                for entry in manifest if rater in entry["raters"]
            }
            self.assertEqual(len(keys), len(expected))
            self.assertEqual(set(keys), expected)


class ParsingTests(unittest.TestCase):
    def test_strict_json_object_is_accepted(self):
        score = rp.parse_rubric_response(VALID_RESPONSE)
        self.assertEqual(score["criterion_1"], 4)
        self.assertEqual(score["total"], 18)
        self.assertTrue(score["categorical_pass"])
        self.assertEqual(score["rationale_word_count"], 8)

    def test_markdown_fenced_response_is_rejected_as_invalid_json(self):
        with self.assertRaises(rp.RubricParseError) as ctx:
            rp.parse_rubric_response(f"```json\n{VALID_RESPONSE}\n```")
        self.assertEqual(ctx.exception.category, "invalid_json")

    def test_empty_response_is_rejected(self):
        with self.assertRaises(rp.RubricParseError) as ctx:
            rp.parse_rubric_response("   ")
        self.assertEqual(ctx.exception.category, "empty_response")

    def test_float_and_boolean_criteria_are_rejected(self):
        for bad in (3.0, True):
            payload = json.loads(VALID_RESPONSE)
            payload["criterion_1"] = bad
            with self.assertRaises(rp.RubricParseError) as ctx:
                rp.parse_rubric_response(json.dumps(payload))
            self.assertEqual(ctx.exception.category, "schema_invalid")

    def test_out_of_range_criteria_are_rejected(self):
        for bad in (-1, 6):
            payload = json.loads(VALID_RESPONSE)
            payload["criterion_2"] = bad
            with self.assertRaises(rp.RubricParseError):
                rp.parse_rubric_response(json.dumps(payload))

    def test_missing_criterion_or_rationale_is_rejected(self):
        payload = json.loads(VALID_RESPONSE)
        del payload["criterion_5"]
        with self.assertRaises(rp.RubricParseError):
            rp.parse_rubric_response(json.dumps(payload))
        payload = json.loads(VALID_RESPONSE)
        del payload["rationale"]
        with self.assertRaises(rp.RubricParseError):
            rp.parse_rubric_response(json.dumps(payload))

    def test_long_rationale_is_accepted_and_recorded_as_is(self):
        rationale = " ".join(["word"] * 100)
        payload = json.loads(VALID_RESPONSE)
        payload["rationale"] = rationale
        score = rp.parse_rubric_response(json.dumps(payload))
        self.assertEqual(score["rationale"], rationale)
        self.assertEqual(score["rationale_word_count"], 100)

    def test_pass_cutoff_is_total_fourteen_fail_fifteen_pass(self):
        self.assertFalse(14 >= rp.PASS_TOTAL_CUTOFF)
        self.assertTrue(15 >= rp.PASS_TOTAL_CUTOFF)
        payload = json.loads(VALID_RESPONSE)
        payload.update({
            "criterion_1": 3, "criterion_2": 3, "criterion_3": 3,
            "criterion_4": 3, "criterion_5": 2,
        })
        self.assertFalse(
            rp.parse_rubric_response(json.dumps(payload))["categorical_pass"]
        )
        payload["criterion_5"] = 3
        self.assertTrue(
            rp.parse_rubric_response(json.dumps(payload))["categorical_pass"]
        )


class RetryTests(unittest.TestCase):
    def test_first_invalid_then_valid_scores_with_two_attempts(self):
        # Arrange
        chat = FakeChat(responses=[
            ("not json", {"input": 3, "output": 1}, None),
            (VALID_RESPONSE, {"input": 4, "output": 2}, None),
        ])
        # Act
        outcome = rp.rate_with_retry(chat, CREDS, "GLM", "prompt")
        # Assert
        self.assertIsNotNone(outcome["score"])
        self.assertEqual(len(outcome["attempts"]), 2)
        self.assertEqual(outcome["attempts"][0]["error"], "invalid_json")
        self.assertIsNone(outcome["attempts"][1]["error"])
        self.assertEqual(outcome["usage"], {"input": 7, "output": 3})
        self.assertTrue(
            all("reported_model" in attempt for attempt in outcome["attempts"])
        )

    def test_two_invalid_attempts_record_missing_and_never_impute(self):
        chat = FakeChat(responses=[
            ("not json", {}, None),
            ("still not json", {}, None),
        ])
        # Act
        outcome = rp.rate_with_retry(chat, CREDS, "Qwen", "prompt")
        # Assert
        self.assertIsNone(outcome["score"])
        self.assertEqual(outcome["error"], "invalid_json")
        self.assertEqual(len(outcome["attempts"]), 2)
        self.assertNotIn("total", outcome)

    def test_transport_error_is_retried_once_then_recorded(self):
        chat = FakeChat(responses=[
            (None, {}, "connection refused"),
            (VALID_RESPONSE, {}, None),
        ])
        outcome = rp.rate_with_retry(chat, CREDS, "Qwen", "prompt")
        self.assertIsNotNone(outcome["score"])
        self.assertEqual(outcome["attempts"][0]["error"], "transport_error")

        failing = FakeChat(responses=[
            (None, {}, "connection refused"),
            (None, {}, "connection refused"),
        ])
        missing = rp.rate_with_retry(failing, CREDS, "Qwen", "prompt")
        self.assertIsNone(missing["score"])
        self.assertEqual(missing["error"], "transport_error")

    def test_retry_uses_the_same_prompt(self):
        chat = FakeChat(responses=[
            ("not json", {}, None),
            (VALID_RESPONSE, {}, None),
        ])
        rp.rate_with_retry(chat, CREDS, "GLM", "the frozen prompt")
        self.assertEqual(len(chat.calls), 2)
        self.assertEqual(chat.calls[0]["user"], chat.calls[1]["user"])
        self.assertEqual(chat.calls[0]["system"], chat.calls[1]["system"])
        self.assertEqual(chat.calls[0]["model"], chat.calls[1]["model"])
        self.assertEqual(chat.calls[0]["temperature"], 0.0)
        self.assertEqual(chat.calls[0]["max_tokens"], 512)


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


def _rating(intent_id, arm, generator, rater, total):
    return {
        "intent_id": intent_id,
        "arm": arm,
        "generator": generator,
        "rater": rater,
        "total": total,
        "categorical_pass": total >= rp.PASS_TOTAL_CUTOFF,
    }


def _ratings_for(intents, totals_by_arm):
    ratings = []
    for intent_id in intents:
        for arm in rsm.ARMS:
            for generator in rsm.ALIASES:
                for rater in rsm.raters_for(generator):
                    ratings.append(
                        _rating(intent_id, arm, generator, rater,
                                totals_by_arm[arm])
                    )
    return ratings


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


def _control_item(group, criterion_1, total):
    role = "negative_control" if group == "negative" else "positive_control"
    return {
        "file": f"{group}.oxoflow",
        "role": role,
        "group": group,
        "intent_id": "intent",
        "workflow_sha256": None,
        "mean_criterion_1": criterion_1,
        "mean_total": total,
        "ratings": [],
    }


class ControlSeparationTests(unittest.TestCase):
    def test_separation_passes_at_the_frozen_bounds(self):
        result = rs.evaluate_control_separation([
            _control_item("negative", 1.0, 6.0),
            _control_item("negative", 2.0, 12.0),
            _control_item("correct", 4.0, 18.0),
            _control_item("correct", 5.0, 22.0),
        ])
        self.assertEqual(result["validity_check"], "passed")
        self.assertEqual(result["failure_reasons"], [])
        self.assertEqual(result["negative"]["criterion_1_mean"], 1.5)
        self.assertEqual(result["correct"]["total_mean"], 20.0)

    def test_separation_fails_when_negative_controls_score_high(self):
        result = rs.evaluate_control_separation([
            _control_item("negative", 3.0, 15.0),
            _control_item("correct", 5.0, 22.0),
        ])
        self.assertEqual(result["validity_check"], "failed")
        self.assertIn(
            "negative_controls_scored_too_high", result["failure_reasons"]
        )

    def test_separation_fails_when_correct_controls_score_low(self):
        result = rs.evaluate_control_separation([
            _control_item("negative", 1.0, 5.0),
            _control_item("correct", 3.0, 17.0),
        ])
        self.assertEqual(result["validity_check"], "failed")
        self.assertIn(
            "correct_controls_scored_too_low", result["failure_reasons"]
        )

    def test_missing_control_rating_fails_instead_of_imputing(self):
        item = _control_item("negative", None, None)
        result = rs.evaluate_control_separation([
            item,
            _control_item("correct", 5.0, 22.0),
        ])
        self.assertEqual(result["validity_check"], "failed")
        self.assertIn("missing_control_rating", result["failure_reasons"])

    def test_real_corpus_loads_all_controls_and_groups(self):
        controls = rsm.load_control_corpus()
        self.assertEqual(len(controls), 5)
        self.assertEqual(
            sum(1 for item in controls if item["group"] == "negative"), 3
        )
        self.assertEqual(
            sum(1 for item in controls if item["group"] == "correct"), 2
        )
        for control in controls:
            self.assertIn("intent_text", control)
            self.assertTrue(control["workflow_text"].strip())


class ControlCorpusValidationTests(unittest.TestCase):
    def _fixture(self, tmp, controls):
        corpus = Path(tmp) / "controls"
        corpus.mkdir()
        (corpus / "a.oxoflow").write_text("[workflow]\nname = \"a\"\n")
        intents = Path(tmp) / "intents.json"
        intents.write_text(json.dumps({
            "intents": [
                {"id": "i1", "tier": "easy", "domain": "qc", "intent": "x"}
            ]
        }))
        (corpus / "controls.json").write_text(json.dumps({"controls": controls}))
        return corpus / "controls.json", intents

    def test_missing_control_file_errors(self):
        with tempfile.TemporaryDirectory() as tmp:
            manifest, intents = self._fixture(tmp, [{
                "file": "missing.oxoflow",
                "role": "negative_control",
                "intent_id": "i1",
            }])
            with self.assertRaises(rp.RubricError):
                rsm.load_control_corpus(
                    manifest, intent_fixtures=(intents,)
                )

    def test_unknown_role_errors(self):
        with tempfile.TemporaryDirectory() as tmp:
            manifest, intents = self._fixture(tmp, [{
                "file": "a.oxoflow",
                "role": "mystery",
                "intent_id": "i1",
            }])
            with self.assertRaises(rp.RubricError):
                rsm.load_control_corpus(
                    manifest, intent_fixtures=(intents,)
                )

    def test_unresolvable_control_intent_errors(self):
        with tempfile.TemporaryDirectory() as tmp:
            manifest, intents = self._fixture(tmp, [{
                "file": "a.oxoflow",
                "role": "negative_control",
                "intent_id": "unknown-intent",
            }])
            with self.assertRaises(rp.RubricError):
                rsm.load_control_corpus(
                    manifest, intent_fixtures=(intents,)
                )

    def test_corpus_without_a_correct_control_errors(self):
        with tempfile.TemporaryDirectory() as tmp:
            manifest, intents = self._fixture(tmp, [{
                "file": "a.oxoflow",
                "role": "negative_control",
                "intent_id": "i1",
            }])
            with self.assertRaises(rp.RubricError):
                rsm.load_control_corpus(
                    manifest, intent_fixtures=(intents,)
                )


class ResultsDirValidationTests(unittest.TestCase):
    def test_missing_directory_errors(self):
        with tempfile.TemporaryDirectory() as tmp:
            with self.assertRaises(rp.RubricError):
                rsm.load_results_dir(Path(tmp) / "nope", {"i1"})

    def test_empty_directory_errors(self):
        with tempfile.TemporaryDirectory() as tmp:
            with self.assertRaises(rp.RubricError):
                rsm.load_results_dir(Path(tmp), {"i1"})

    def test_non_v3_result_row_errors(self):
        with tempfile.TemporaryDirectory() as tmp:
            cell = Path(tmp) / rsm.cell_name(
                "DeepSeek", "unconstrained", "i1", 1
            )
            cell.mkdir()
            (cell / "result.json").write_text(json.dumps({
                "intent_id": "i1",
                "variant": "unconstrained",
                "seed": 1,
                "requested_model": "DeepSeek",
                "generated": True,
            }))
            with self.assertRaises(rp.RubricError) as ctx:
                rsm.load_results_dir(Path(tmp), {"i1"})
            self.assertIn("method_steps_pass", str(ctx.exception))

    def test_unknown_intent_id_errors(self):
        with tempfile.TemporaryDirectory() as tmp:
            _write_cell(tmp, "DeepSeek", "unconstrained", "not-a-v3-intent")
            with self.assertRaises(rp.RubricError):
                rsm.load_results_dir(Path(tmp), {"i1"})

    def test_malformed_cell_directory_errors(self):
        with tempfile.TemporaryDirectory() as tmp:
            cell = Path(tmp) / "not-a-cell-name"
            cell.mkdir()
            (cell / "result.json").write_text(json.dumps({
                "intent_id": "i1",
                "variant": "unconstrained",
                "seed": 1,
                "requested_model": "DeepSeek",
                "generated": True,
                "method_steps_pass": True,
            }))
            with self.assertRaises(rp.RubricError):
                rsm.load_results_dir(Path(tmp), {"i1"})

    def test_directory_row_disagreement_errors(self):
        with tempfile.TemporaryDirectory() as tmp:
            cell = _write_cell(tmp, "DeepSeek", "unconstrained", "i1")
            payload = json.loads((cell / "result.json").read_text())
            payload["requested_model"] = "GLM"
            (cell / "result.json").write_text(json.dumps(payload))
            with self.assertRaises(rp.RubricError):
                rsm.load_results_dir(Path(tmp), {"i1"})


class SanitizationTests(unittest.TestCase):
    def test_sanitize_strips_absolute_paths_and_credentials(self):
        payload = {
            "rationale": "see /Users/alice/private/run/workflow.oxoflow",
            "nested": [
                "file:///Users/bob/data.txt",
                "/home/carol/x",
                r"see C:\Users\dave\run\workflow.oxoflow",
            ],
            "endpoint": CREDS["api_url"],
            "key": CREDS["api_key"],
        }
        # Act
        clean = rp.sanitize_payload(payload, CREDS)
        serialized = json.dumps(clean)
        # Assert
        self.assertNotIn("/Users/", serialized)
        self.assertNotIn("/home/", serialized)
        self.assertEqual(clean["nested"][2], "see <redacted-path>")
        self.assertNotIn(CREDS["api_url"], serialized)
        self.assertNotIn(CREDS["api_key"], serialized)
        self.assertIn("<redacted-path>", serialized)
        self.assertIn("<redacted-credential>", serialized)

    def test_sanitize_is_idempotent(self):
        payload = {"text": "open /Users/alice/x/y and /tmp/a/b"}
        once = rp.sanitize_payload(payload, CREDS)
        twice = rp.sanitize_payload(once, CREDS)
        self.assertEqual(once, twice)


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


class EndToEndTests(unittest.TestCase):
    def _run(self, results_dir, chat):
        return rs.run_rubric(
            results_dir=results_dir,
            creds=CREDS,
            call=chat,
        )

    def test_output_is_byte_identical_for_identical_inputs(self):
        # Arrange
        rows = rsm.load_intents(rsm.INTENTS_V3)
        selected = rsm.select_sample(rsm.specified_intents(rows))
        with tempfile.TemporaryDirectory() as tmp:
            results_dir = Path(tmp) / "governed-v3-test"
            results_dir.mkdir()
            _populate_all(results_dir, [row["id"] for row in selected])
            # Act
            first = self._run(results_dir, FakeChat())
            second = self._run(results_dir, FakeChat())
            # Assert
            first_json = json.dumps(first, sort_keys=True, indent=2)
            second_json = json.dumps(second, sort_keys=True, indent=2)
            self.assertEqual(first_json, second_json)
            self.assertNotIn(str(results_dir), first_json)
            self.assertNotIn("/Users/", first_json)
            self.assertNotIn(CREDS["api_url"], first_json)
            self.assertNotIn(CREDS["api_key"], first_json)
            markdown = rs.render_markdown(first)
            self.assertNotIn(str(results_dir), markdown)
            self.assertNotIn("/Users/", markdown)

    def test_end_to_end_sample_reliability_and_control_gating(self):
        rows = rsm.load_intents(rsm.INTENTS_V3)
        selected = rsm.select_sample(rsm.specified_intents(rows))
        with tempfile.TemporaryDirectory() as tmp:
            results_dir = Path(tmp) / "governed-v3-test"
            results_dir.mkdir()
            _populate_all(results_dir, [row["id"] for row in selected])
            # Act: every call scores 18, so controls cannot separate.
            evidence = self._run(results_dir, FakeChat())
            # Assert
            self.assertEqual(evidence["rubric_status"], "executed")
            self.assertEqual(len(evidence["sample_manifest"]), 90)
            self.assertTrue(
                all(entry["ratable"] for entry in evidence["sample_manifest"])
            )
            self.assertEqual(len(evidence["ratings"]), 180)
            self.assertEqual(evidence["missing_ratings"], [])
            self.assertTrue(evidence["reliability"]["floor_met"])
            self.assertEqual(
                evidence["controls"]["validity_check"], "failed"
            )
            self.assertIsNone(evidence["analysis"])
            self.assertIn(
                "control_separation_failed",
                evidence["analysis_skipped_reason"],
            )
            for entry in evidence["sample_manifest"]:
                self.assertIn(
                    entry["generator"], ("DeepSeek", "GLM", "Qwen")
                )
                self.assertNotIn(entry["generator"], entry["raters"])
                self.assertEqual(len(set(entry["raters"])), 2)
                self.assertEqual(
                    set(entry["order"]), set(entry["raters"])
                )
                for position in entry["order"].values():
                    self.assertIsInstance(position, int)

    def test_no_workflow_cell_is_never_given_a_zero_score(self):
        rows = rsm.load_intents(rsm.INTENTS_V3)
        selected = rsm.select_sample(rsm.specified_intents(rows))
        target = selected[0]["id"]
        with tempfile.TemporaryDirectory() as tmp:
            results_dir = Path(tmp) / "governed-v3-test"
            results_dir.mkdir()
            _populate_all(results_dir, [row["id"] for row in selected])
            _write_cell(
                results_dir, "Qwen", "full-contract", target, seed=1,
                generated=False, workflow=None,
            )
            # Act
            evidence = self._run(results_dir, FakeChat())
            # Assert
            entry = next(
                item for item in evidence["sample_manifest"]
                if item["intent_id"] == target
                and item["arm"] == "full-contract"
                and item["generator"] == "Qwen"
            )
            self.assertFalse(entry["ratable"])
            self.assertEqual(entry["reason"], "no_workflow")
            self.assertIsNone(entry["workflow_sha256"])
            # No rating record exists for that workflow, and nothing is zero.
            self.assertFalse([
                rating for rating in evidence["ratings"]
                if rating["intent_id"] == target
                and rating["arm"] == "full-contract"
                and rating["generator"] == "Qwen"
            ])
            self.assertTrue(all(
                rating["total"] > 0 for rating in evidence["ratings"]
            ))

    def test_cli_fails_closed_and_writes_nothing_on_missing_results_dir(self):
        with tempfile.TemporaryDirectory() as tmp:
            out_json = Path(tmp) / "out.json"
            out_md = Path(tmp) / "out.md"
            # Act
            with self.assertRaises(SystemExit) as ctx:
                rs.main([
                    "--results-dir", str(Path(tmp) / "does-not-exist"),
                    "--creds-from", "config",
                    "--out-json", str(out_json),
                    "--out-md", str(out_md),
                ])
            # Assert
            self.assertNotEqual(ctx.exception.code, 0)
            self.assertFalse(out_json.exists())
            self.assertFalse(out_md.exists())

    def test_cli_help_exits_zero(self):
        with contextlib.redirect_stdout(io.StringIO()):
            with self.assertRaises(SystemExit) as ctx:
                rs.main(["--help"])
        self.assertEqual(ctx.exception.code, 0)


if __name__ == "__main__":
    unittest.main()
