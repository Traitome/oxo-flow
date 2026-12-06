#!/usr/bin/env python3
"""Provider-free tests for the OPT-14 rubric control calibration harness.

Covers: frozen-protocol validation (constant drift, hash pins, corpus
counts), control-corpus hash pinning, PASS/FAIL gate logic on synthetic
scores, missingness handling (no imputation), seed determinism, the
provider-env parser (accepted keys, no sourcing, no echo), and an end-to-end
dry run / scripted-provider run through the real orchestration.
"""

from __future__ import annotations

import json
import shutil
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
if str(HERE) not in sys.path:
    sys.path.insert(0, str(HERE))

import rubric_protocol as protocol  # noqa: E402
import rubric_sample as sample  # noqa: E402
import rubric_stats as stats  # noqa: E402
import run_rubric_calibration as cal  # noqa: E402

PROTOCOL = HERE / "rubric_calibration_protocol.json"
CONTROLS = HERE / "rubric_calibration" / "control_corpus.json"


def _score(c1=5, c2=5, c3=5, c4=4, c5=4, rationale="ok"):
    return json.dumps({
        "criterion_1": c1, "criterion_2": c2, "criterion_3": c3,
        "criterion_4": c4, "criterion_5": c5, "rationale": rationale,
    })


class _NoPace(unittest.TestCase):
    """Base: neutralize the pacing/backoff sleeps so scripted runs are fast."""

    def setUp(self):
        super().setUp()
        self._orig_sleep = protocol._sleep
        protocol._sleep = lambda seconds: None

    def tearDown(self):
        protocol._sleep = self._orig_sleep
        super().tearDown()


class ProtocolTests(unittest.TestCase):
    """The committed protocol must validate and pin the committed corpus."""

    def test_committed_protocol_and_corpus_validate(self):
        payload = cal.load_protocol(PROTOCOL)
        cal.verify_protocol_pins(payload, CONTROLS)
        self.assertEqual(payload["corpus"]["n_controls"], 12)
        self.assertEqual(payload["corpus"]["n_correct"], 6)
        self.assertEqual(payload["corpus"]["n_negative"], 6)
        self.assertEqual(payload["iteration"]["rewordings_used"], 0)

    def test_rejects_threshold_drift(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "protocol.json"
            payload = json.loads(PROTOCOL.read_text())
            payload["thresholds"]["correct"]["total_mean_min"] = 15
            path.write_text(json.dumps(payload))
            with self.assertRaises(cal.CalibrationError) as ctx:
                cal.load_protocol(path)
            self.assertIn("total_mean_min", str(ctx.exception))

    def test_rejects_prompt_hash_drift(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "protocol.json"
            payload = json.loads(PROTOCOL.read_text())
            payload["rubric"]["prompt_sha256"] = "sha256:" + "0" * 64
            path.write_text(json.dumps(payload))
            with self.assertRaises(cal.CalibrationError) as ctx:
                cal.load_protocol(path)
            self.assertIn("prompt_sha256", str(ctx.exception))

    def test_rejects_rater_substitution(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "protocol.json"
            payload = json.loads(PROTOCOL.read_text())
            payload["raters"]["fixed"] = ["Qwen", "GLM"]
            path.write_text(json.dumps(payload))
            with self.assertRaises(cal.CalibrationError):
                cal.load_protocol(path)

    def test_rejects_rewording_budget_exceeded(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "protocol.json"
            payload = json.loads(PROTOCOL.read_text())
            payload["iteration"]["rewordings_used"] = 1
            path.write_text(json.dumps(payload))
            # rewordings_used = 1 is admissible (the one bounded cycle)
            cal.load_protocol(path)
            payload["iteration"]["rewordings_used"] = 2
            path.write_text(json.dumps(payload))
            with self.assertRaises(cal.CalibrationError):
                cal.load_protocol(path)

    def test_rejects_rebuild_budget_exceeded(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "protocol.json"
            payload = json.loads(PROTOCOL.read_text())
            payload["iteration"]["corpus_rebuilds_used"] = 1
            path.write_text(json.dumps(payload))
            # one rebuild is the documented maximum
            cal.load_protocol(path)
            payload["iteration"]["corpus_rebuilds_used"] = 2
            path.write_text(json.dumps(payload))
            with self.assertRaises(cal.CalibrationError):
                cal.load_protocol(path)

    def test_rejects_missing_field(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "protocol.json"
            payload = json.loads(PROTOCOL.read_text())
            del payload["thresholds"]["reliability"]["kappa_min"]
            path.write_text(json.dumps(payload))
            with self.assertRaises(cal.CalibrationError) as ctx:
                cal.load_protocol(path)
            self.assertIn("kappa_min", str(ctx.exception))

    def test_rejects_corpus_manifest_drift(self):
        with tempfile.TemporaryDirectory() as tmp:
            controls = Path(tmp) / "control_corpus.json"
            payload = json.loads(CONTROLS.read_text())
            payload["description"] = "tampered"
            controls.write_text(json.dumps(payload))
            protocol_payload = cal.load_protocol(PROTOCOL)
            with self.assertRaises(cal.CalibrationError) as ctx:
                cal.verify_protocol_pins(protocol_payload, controls)
            self.assertIn("drifted", str(ctx.exception))

    def test_rejects_fixture_drift(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            shutil.copytree(HERE / "rubric_calibration", root / "rubric_calibration")
            controls = root / "rubric_calibration" / "control_corpus.json"
            fixture = root / "rubric_calibration" / "controls" / "neg_qc_missing_trimming.oxoflow"
            fixture.write_text(fixture.read_text() + "# tampered\n")
            protocol_payload = cal.load_protocol(PROTOCOL)
            with self.assertRaises(cal.CalibrationError) as ctx:
                cal.verify_protocol_pins(protocol_payload, controls)
            self.assertIn("fixture", str(ctx.exception).lower())

    def test_protocol_hash_pin_is_the_committed_file(self):
        self.assertEqual(
            cal.run_eval.sha256_file(PROTOCOL),
            "sha256:2a2d5d278c63f740bf90065cbab9494ad022b3f889c3ab39494e8d551a2334ad",
        )

    def test_load_protocol_with_digest_matches_file(self):
        payload, digest = cal.load_protocol_with_digest(PROTOCOL)
        self.assertEqual(digest, cal.run_eval.sha256_file(PROTOCOL))
        self.assertEqual(payload["format"], cal.PROTOCOL_FORMAT)

    def test_human_protocol_doc_cites_current_machine_hash(self):
        """The human pre-registration must cite the current machine file hash.

        Guards the revision-1 inconsistency where the Markdown header cited a
        hash that matched no committed file.
        """
        doc = (HERE / "RUBRIC_CALIBRATION_PROTOCOL_2026-12-06.md").read_text()
        current = cal.run_eval.sha256_file(PROTOCOL).split(":", 1)[1]
        self.assertIn(
            current, doc,
            "the human protocol document must cite the current machine "
            "protocol file's SHA-256",
        )


class CorpusTests(unittest.TestCase):
    """The frozen corpus structure and hash pinning."""

    def test_loader_groups_and_roles(self):
        controls = sample.load_control_corpus(CONTROLS)
        self.assertEqual(len(controls), 12)
        correct = [c for c in controls if c["group"] == "correct"]
        negative = [c for c in controls if c["group"] == "negative"]
        self.assertEqual(len(correct), 6)
        self.assertEqual(len(negative), 6)
        self.assertEqual(
            {c["role"] for c in correct}, {"positive_control"}
        )
        self.assertEqual(
            {c["role"] for c in negative}, {"negative_control"}
        )
        intents = {c["intent_id"] for c in controls}
        self.assertEqual(len(intents), 6)

    def test_no_verdict_language_inside_fixtures(self):
        """No fixture may leak the expected verdict into a rater prompt."""
        banned = (
            "positive_control", "negative_control", "over_constraint",
            "calibration", "must score", "expected verdict",
        )
        for fixture in sorted((HERE / "rubric_calibration" / "controls").glob("*.oxoflow")):
            text = fixture.read_text().lower()
            for token in banned:
                self.assertNotIn(
                    token, text, f"{fixture.name} leaks {token!r}"
                )

    def test_every_fixture_hash_is_pinned_in_manifest(self):
        manifest = json.loads(CONTROLS.read_text())
        for control in manifest["controls"]:
            fixture = HERE / "rubric_calibration" / control["file"]
            self.assertEqual(
                manifest["corpus_sha256"][control["file"]],
                cal.run_eval.sha256_file(fixture),
            )

    def test_gate_evidence_covers_every_control(self):
        manifest = json.loads(CONTROLS.read_text())
        evidence = json.loads(
            (HERE / "rubric_calibration" / "gate_evidence.json").read_text()
        )
        self.assertEqual(
            sorted(evidence["fixtures"]), sorted(
                Path(c["file"]).name for c in manifest["controls"]
            )
        )
        for control in manifest["controls"]:
            if control["role"] != "positive_control":
                continue
            for gate in ("validate", "dry-run", "lint"):
                self.assertTrue(
                    evidence["fixtures"][Path(control["file"]).name][gate]["pass"],
                    f"{control['file']} must pass the {gate} gate",
                )

    def test_not_a_workflow_control_fails_every_gate(self):
        evidence = json.loads(
            (HERE / "rubric_calibration" / "gate_evidence.json").read_text()
        )
        gates = evidence["fixtures"]["neg_not_a_workflow.oxoflow"]
        for gate in ("validate", "dry-run", "lint"):
            self.assertFalse(gates[gate]["pass"])


def _make_items(correct_scores, negative_scores, complete=True):
    """Synthetic per-control items for the gate evaluator.

    Each score pair is (criterion_1, total); one entry per control.
    """
    items = []
    for index, (c1, total) in enumerate(correct_scores):
        items.append(_item(f"controls/correct_{index}.oxoflow", "correct", c1, total, complete))
    for index, (c1, total) in enumerate(negative_scores):
        items.append(_item(f"controls/neg_{index}.oxoflow", "negative", c1, total, complete))
    return items


def _item(name, group, c1, total, complete):
    rating = {
        "rater": "DeepSeek", "intent_id": "intent",
        "criterion_1": c1, "total": total,
        "categorical_pass": total >= protocol.PASS_TOTAL_CUTOFF,
    }
    ratings = []
    if complete:
        ratings = [rating, dict(rating, rater="GLM")]
    else:
        ratings = [rating]
    return {
        "file": name,
        "role": "positive_control" if group == "correct" else "negative_control",
        "group": group,
        "intent_id": "intent",
        "workflow_sha256": None,
        "mean_criterion_1": c1 if complete else None,
        "mean_total": total if complete else None,
        "ratings": ratings,
    }


class GateLogicTests(unittest.TestCase):
    """PASS/FAIL gate logic on synthetic scores."""

    def test_unambiguous_controls_pass(self):
        gates = cal.evaluate_control_gates(_make_items(
            correct_scores=[(5, 23), (5, 22), (4, 19), (5, 21), (4, 18), (5, 24)],
            negative_scores=[(1, 6), (1, 8), (2, 10), (1, 5), (0, 0), (2, 11)],
        ))
        self.assertEqual(gates["validity_check"], "passed")
        self.assertEqual(gates["failure_reasons"], [])
        self.assertEqual(
            {item["verdict"] for item in gates["items"]}, {"pass"}
        )

    def test_single_ambiguous_correct_control_fails_overall(self):
        """The v3 failure mode: one low correct control must fail the check."""
        gates = cal.evaluate_control_gates(_make_items(
            correct_scores=[(5, 22), (5, 21), (4, 19), (3, 16), (5, 23), (4, 18)],
            negative_scores=[(1, 6), (1, 8), (2, 10), (1, 5), (0, 0), (2, 11)],
        ))
        self.assertEqual(gates["validity_check"], "failed")
        self.assertTrue(gates["failure_reasons"])
        self.assertIn(
            "controls/correct_3.oxoflow:scored_outside_frozen_bounds",
            gates["failure_reasons"],
        )

    def test_negative_scored_too_high_fails(self):
        gates = cal.evaluate_control_gates(_make_items(
            correct_scores=[(5, 22), (5, 21), (4, 19), (5, 23), (4, 18), (5, 24)],
            negative_scores=[(1, 6), (3, 16), (2, 10), (1, 5), (0, 0), (2, 11)],
        ))
        self.assertEqual(gates["validity_check"], "failed")
        self.assertIn(
            "controls/neg_1.oxoflow:scored_outside_frozen_bounds",
            gates["failure_reasons"],
        )

    def test_v3_appendix_numbers_fail(self):
        """The exact v3 group numbers must fail: correct 3.5/14.0, negative 1.0/9.0."""
        gates = cal.evaluate_control_gates(_make_items(
            correct_scores=[(4.5, 15.5), (2.5, 12.5), (3.5, 14.0), (3.5, 14.0), (3.5, 14.0), (3.5, 14.0)],
            negative_scores=[(1.0, 9.0), (1.0, 9.0), (1.0, 9.0), (1.0, 9.0), (1.0, 9.0), (1.0, 9.0)],
        ))
        self.assertEqual(gates["validity_check"], "failed")

    def test_boundary_values(self):
        """Bounds are inclusive: criterion-1 4/total 18 passes; 2/12 passes."""
        gates = cal.evaluate_control_gates(_make_items(
            correct_scores=[(4, 18)] * 6,
            negative_scores=[(2, 12)] * 6,
        ))
        self.assertEqual(gates["validity_check"], "passed")

    def test_missing_rating_fails_closed(self):
        items = _make_items(
            correct_scores=[(5, 22)] * 6,
            negative_scores=[(1, 6)] * 6,
            complete=False,
        )
        gates = cal.evaluate_control_gates(items)
        self.assertEqual(gates["validity_check"], "failed")
        self.assertIn("missing_control_rating", gates["failure_reasons"])
        self.assertTrue(
            all(item["verdict_reason"] == "missing_rating"
                for item in gates["items"])
        )


class ReliabilityTests(unittest.TestCase):
    """Reliability reuse and the floor rule on the control pairs."""

    def test_shape_and_floor_with_synthetic_agreement(self):
        items = _make_items(
            correct_scores=[(5, 22)] * 6,
            negative_scores=[(1, 6)] * 6,
        )
        shaped = cal.shape_for_reliability(items)
        reliability = stats.compute_reliability(shaped, seed=1, resamples=50)
        self.assertEqual(reliability["n_workflows"], 12)
        self.assertTrue(reliability["floor_met"])
        self.assertGreaterEqual(reliability["kappa"], stats.KAPPA_FLOOR)
        self.assertGreaterEqual(reliability["icc_2_1"], stats.ICC_FLOOR)

    def test_missing_rater_shrinks_complete_pairs_without_imputation(self):
        items = _make_items(
            correct_scores=[(5, 22)] * 6,
            negative_scores=[(1, 6)] * 6,
        )
        # One control loses its GLM rating: the pair drops out, nothing imputed.
        items[0]["ratings"] = items[0]["ratings"][:1]
        items[0]["mean_criterion_1"] = None
        items[0]["mean_total"] = None
        shaped = cal.shape_for_reliability(items)
        reliability = stats.compute_reliability(shaped, seed=1, resamples=50)
        self.assertEqual(reliability["n_workflows"], 11)


class VerdictTests(unittest.TestCase):
    """Terminal verdicts and the do-not-score-arms statements."""

    def test_pass_when_all_gates_green(self):
        gates = cal.evaluate_control_gates(_make_items(
            correct_scores=[(5, 22)] * 6, negative_scores=[(1, 6)] * 6,
        ))
        reliability = {"floor_met": True, "kappa": 0.9, "icc_2_1": 0.9, "n_workflows": 12}
        verdict = cal.overall_verdict(gates, reliability, missing=[])
        self.assertEqual(verdict["outcome"], "pass")
        self.assertFalse(verdict["do_not_score_arms"])

    def test_validity_failure_states_do_not_score_arms(self):
        gates = cal.evaluate_control_gates(_make_items(
            correct_scores=[(4.5, 15.5)] * 6, negative_scores=[(1, 6)] * 6,
        ))
        verdict = cal.overall_verdict(gates, {"floor_met": True}, missing=[])
        self.assertEqual(verdict["outcome"], "fail_control_validity")
        self.assertTrue(verdict["do_not_score_arms"])
        self.assertIn("DO NOT SCORE ARMS", verdict["statement"])

    def test_reliability_failure_states_do_not_score_arms(self):
        gates = cal.evaluate_control_gates(_make_items(
            correct_scores=[(5, 22)] * 6, negative_scores=[(1, 6)] * 6,
        ))
        verdict = cal.overall_verdict(
            gates, {"floor_met": False, "kappa": 0.2, "icc_2_1": 0.3, "n_workflows": 12},
            missing=[],
        )
        self.assertEqual(verdict["outcome"], "fail_reliability_floor")
        self.assertTrue(verdict["do_not_score_arms"])

    def test_missing_makes_run_invalid(self):
        gates = cal.evaluate_control_gates(_make_items(
            correct_scores=[(5, 22)] * 6, negative_scores=[(1, 6)] * 6,
        ))
        missing = [{"rater": "GLM", "error_category": "empty_response"}]
        verdict = cal.overall_verdict(gates, {"floor_met": True}, missing=missing)
        self.assertEqual(verdict["outcome"], "invalid_missing")
        self.assertTrue(verdict["do_not_score_arms"])
        self.assertIn("Re-execute", verdict["statement"])


class DeterminismTests(unittest.TestCase):
    """Seed determinism of the presentation orders."""

    def test_orders_deterministic_and_rater_separated(self):
        controls = sample.load_control_corpus(CONTROLS)
        first = cal.build_presentation_order(controls, 20261206)
        second = cal.build_presentation_order(controls, 20261206)
        self.assertEqual(first, second)
        self.assertNotEqual(first["DeepSeek"], first["GLM"])
        for rater, order in first.items():
            self.assertEqual(sorted(order), sorted(c["file"] for c in controls))

    def test_order_changes_with_seed(self):
        controls = sample.load_control_corpus(CONTROLS)
        self.assertNotEqual(
            cal.build_presentation_order(controls, 1),
            cal.build_presentation_order(controls, 2),
        )


class ProviderEnvTests(unittest.TestCase):
    """The env-file parser: accepted keys, no sourcing, no echo."""

    def _write(self, tmp, body):
        path = Path(tmp) / "ai-env.sh"
        path.write_text(body)
        return path

    def test_parses_csu_tier(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = self._write(tmp, (
                "# lab creds\n"
                "export CSU_API_BASE=https://proxy.example.invalid/v1\n"
                "export CSU_API_KEY='secret-key-value'\n"
                "unrelated=ignored\n"
            ))
            creds = cal.creds_from_provider_env(path)
            self.assertEqual(creds["provider"], "env-file")
            self.assertEqual(creds["api_key"], "secret-key-value")
            self.assertEqual(creds["api_url"], "https://proxy.example.invalid/v1")

    def test_precedence_prefers_oxo_flow_tier(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = self._write(tmp, (
                "OXO_FLOW_AI_API_KEY=k1\nOXO_FLOW_AI_API_URL=https://a.invalid/v1\n"
                "CSU_API_KEY=k2\nCSU_API_BASE=https://b.invalid/v1\n"
            ))
            creds = cal.creds_from_provider_env(path)
            self.assertEqual(creds["api_key"], "k1")

    def test_partial_earlier_tier_skipped_for_complete_later_tier(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = self._write(tmp, (
                "OXO_FLOW_AI_API_KEY=only-key\n"
                "CSU_API_KEY=k2\nCSU_API_BASE=https://b.invalid/v1\n"
            ))
            creds = cal.creds_from_provider_env(path)
            self.assertEqual(creds["api_key"], "k2")
            self.assertIn("OXO_FLOW_AI_API_KEY", creds["notes"])

    def test_fail_closed_without_complete_tier_and_no_value_in_error(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = self._write(tmp, "CSU_API_KEY=only-key\n")
            with self.assertRaises(cal.CalibrationError) as ctx:
                cal.creds_from_provider_env(path)
            message = str(ctx.exception)
            self.assertIn("no complete credential tier", message)
            self.assertNotIn("only-key", message)

    def test_ignores_comments_and_shell_syntax_without_sourcing(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = self._write(tmp, (
                "# export CSU_API_KEY=commented-out\n"
                "export CSU_API_BASE=\"https://c.invalid/v1\"\n"
                "export CSU_API_KEY=\"k3\"\n"
                "rm -rf / # not executed by the parser\n"
            ))
            creds = cal.creds_from_provider_env(path)
            self.assertEqual(creds["api_key"], "k3")
            self.assertEqual(creds["api_url"], "https://c.invalid/v1")


class RunTests(_NoPace):
    """End-to-end runs through the real orchestration (no network)."""

    def _correct_workflow_texts(self):
        controls = sample.load_control_corpus(CONTROLS)
        return {
            control["workflow_text"] for control in controls
            if control["group"] == "correct"
        }

    def test_dry_run_makes_no_provider_call_and_writes_skeleton(self):
        calls = []

        def spy_call(*args, **kwargs):
            calls.append((args, kwargs))
            raise AssertionError("dry run must not call the provider")

        evidence = cal.run_calibration(
            protocol_path=PROTOCOL,
            controls_path=CONTROLS,
            call=spy_call,
            dry_run=True,
        )
        self.assertEqual(evidence["run_mode"], "dry_run")
        self.assertEqual(evidence["verdict"]["outcome"], "not_executed_dry_run")
        self.assertTrue(evidence["verdict"]["do_not_score_arms"])
        self.assertEqual(evidence["call_plan"]["nominal_calls"], 24)
        self.assertEqual(evidence["call_plan"]["max_calls_ceiling"], 96)
        self.assertEqual(calls, [])
        self.assertIn("no_arm_comparison", evidence)
        self.assertTrue(evidence["no_arm_comparison"]["value"])

    def test_evidence_records_started_at_and_load_time_hash(self):
        evidence = cal.run_calibration(
            protocol_path=PROTOCOL, controls_path=CONTROLS, dry_run=True,
        )
        self.assertEqual(
            evidence["protocol"]["sha256"], cal.run_eval.sha256_file(PROTOCOL)
        )
        self.assertTrue(evidence["protocol"]["sha256_captured_at_load"])
        self.assertLessEqual(
            evidence["started_at_utc"], evidence["recorded_at_utc"]
        )

    def test_protocol_mutation_mid_run_fails_closed(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            shutil.copytree(HERE / "rubric_calibration", root / "rubric_calibration")
            protocol_path = root / "protocol.json"
            shutil.copy2(PROTOCOL, protocol_path)
            controls = root / "rubric_calibration" / "control_corpus.json"

            def mutating_call(creds, *, model, system, user, max_tokens,
                              timeout, temperature=None):
                protocol_path.write_text(protocol_path.read_text() + "\n")
                return _score(), {"input": 1, "output": 1}, None

            with self.assertRaises(cal.CalibrationError) as ctx:
                cal.run_calibration(
                    protocol_path=protocol_path,
                    controls_path=controls,
                    call=mutating_call,
                    creds={"api_key": "dummy"},
                )
            self.assertIn("changed during the run", str(ctx.exception))

    def test_live_run_with_scripted_ratings_produces_gates_and_verdict(self):
        correct_texts = self._correct_workflow_texts()

        def responder(creds, *, model, system, user, max_tokens, timeout, temperature=None):
            # The synthetic rater answers high iff the rated workflow text is
            # one of the correct-control texts (the prompt carries the
            # workflow text verbatim after "Workflow: ", closed by the
            # template's trailing period).
            workflow = user.split("Workflow: ", 1)[1]
            if workflow.endswith("."):
                workflow = workflow[:-1]
            if workflow in correct_texts:
                return _score(), {"input": 10, "output": 5,
                                  "reported_model": f"reported-{model}"}, None
            return _score(c1=1, c2=1, c3=1, c4=1, c5=1, rationale="broken"), {
                "input": 10, "output": 5,
                "reported_model": f"reported-{model}",
            }, None

        evidence = cal.run_calibration(
            protocol_path=PROTOCOL,
            controls_path=CONTROLS,
            call=responder,
            creds={"api_key": "dummy"},
        )
        self.assertEqual(evidence["run_mode"], "live")
        verdict = evidence["verdict"]
        # Perfect rater agreement + clean separation => the full pass path.
        self.assertEqual(verdict["outcome"], "pass")
        self.assertFalse(verdict["do_not_score_arms"])
        # The gates separate: every control passes its own group's bounds.
        gates = evidence["control_gates"]
        self.assertEqual(gates["validity_check"], "passed")
        self.assertEqual(
            {item["verdict"] for item in gates["items"]}, {"pass"}
        )
        self.assertTrue(evidence["no_arm_comparison"]["value"])
        self.assertEqual(evidence["selection_effects"]["n_candidates"], 12)
        self.assertEqual(len(evidence["ratings"]), 24)
        for rating in evidence["ratings"]:
            self.assertIn("criterion_1", rating)
            self.assertIn("prompt_sha256", rating)

    def test_live_run_missing_rating_is_invalid_missing(self):
        def responder(creds, *, model, system, user, max_tokens, timeout, temperature=None):
            if model == "GLM":
                return None, {}, "empty_response"  # provider returns nothing
            return _score(), {"input": 1, "output": 1}, None

        evidence = cal.run_calibration(
            protocol_path=PROTOCOL,
            controls_path=CONTROLS,
            call=responder,
            creds={"api_key": "dummy"},
        )
        self.assertEqual(evidence["verdict"]["outcome"], "invalid_missing")
        self.assertTrue(evidence["verdict"]["do_not_score_arms"])
        self.assertEqual(evidence["missingness"]["missing_records"], 12)
        self.assertEqual(
            evidence["missingness"]["missing_by_rater"], {"DeepSeek": 0, "GLM": 12}
        )

    def test_sanitization_of_ratings(self):
        def responder(creds, *, model, system, user, max_tokens, timeout, temperature=None):
            rationale = "see https://secret.invalid/path and /Users/alice/secret.txt"
            return _score(rationale=rationale), {"input": 1, "output": 1}, None

        evidence = cal.run_calibration(
            protocol_path=PROTOCOL,
            controls_path=CONTROLS,
            call=responder,
            creds={"api_key": "dummy-key-value-123"},
        )
        for rating in evidence["ratings"]:
            self.assertNotIn("secret.invalid", rating["rationale"])
            self.assertNotIn("/Users/alice", rating["rationale"])
        self.assertNotIn("dummy-key-value-123", json.dumps(evidence))


class MarkdownTests(_NoPace):
    """The Markdown renderer reflects the evidence, never invents a verdict."""

    def test_dry_run_markdown_states_no_provider_call(self):
        evidence = cal.run_calibration(
            protocol_path=PROTOCOL, controls_path=CONTROLS, dry_run=True,
        )
        text = cal.render_markdown(evidence)
        self.assertIn("DRY RUN", text)
        self.assertIn("no provider call", text.lower())
        self.assertIn("No arm comparison", text)

    def test_failed_run_markdown_states_do_not_score_arms(self):
        def responder(creds, *, model, system, user, max_tokens, timeout, temperature=None):
            return None, {}, "empty_response"

        evidence = cal.run_calibration(
            protocol_path=PROTOCOL,
            controls_path=CONTROLS,
            call=responder,
            creds={"api_key": "dummy"},
        )
        text = cal.render_markdown(evidence)
        self.assertIn("DO NOT SCORE ARMS", text)


if __name__ == "__main__":
    unittest.main()
