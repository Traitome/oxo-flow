"""Provider-free end-to-end tests for the rubric sensitivity harness (#1445 L4).

Exercises orchestration with a scripted provider-free chat callable: the
sample manifest, cross-alias wire assignment, control scoring, the reliability
floor branches, and byte-deterministic sanitized evidence.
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
from rubric_test_support import (
    CREDS,
    FakeChat,
    VALID_RESPONSE,
    WORKFLOW_TEXT,
    SHORT_CREDS,
    _control_item,
    _populate_all,
    _write_cell,
)


def setUpModule():
    # The tests script the provider; the production 1 s inter-call pacing
    # would only make the suite slow (~190 calls per run_rubric).
    global _ORIGINAL_PACING
    _ORIGINAL_PACING = rp.RATER_CALL_DELAY_S
    rp.RATER_CALL_DELAY_S = 0.0


def tearDownModule():
    rp.RATER_CALL_DELAY_S = _ORIGINAL_PACING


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


NEGATIVE_CONTROL_RESPONSE = json.dumps({
    "criterion_1": 1, "criterion_2": 1, "criterion_3": 1,
    "criterion_4": 1, "criterion_5": 1,
    "rationale": "wrong method for the assay",
})
POSITIVE_CONTROL_RESPONSE = json.dumps({
    "criterion_1": 5, "criterion_2": 5, "criterion_3": 5,
    "criterion_4": 4, "criterion_5": 4,
    "rationale": "correct method for the assay",
})
LOW_SAMPLE_RESPONSE = json.dumps({
    "criterion_1": 2, "criterion_2": 2, "criterion_3": 2,
    "criterion_4": 2, "criterion_5": 2,
    "rationale": "material gaps",
})


def _usage(model):
    return {"input": 1, "output": 1, "reported_model": model}


def _control_aware_responder(controls, sample_responder):
    """Score the real controls by group, everything else by sample_responder."""
    control_texts = [(c["workflow_text"], c["group"]) for c in controls]

    def responder(model, user):
        for text, group in control_texts:
            if text in user:
                payload = (
                    NEGATIVE_CONTROL_RESPONSE if group == "negative"
                    else POSITIVE_CONTROL_RESPONSE
                )
                return payload, _usage(model), None
        return sample_responder(model, user)

    return responder


class AnalysisBranchTests(unittest.TestCase):
    def _run(self, responder):
        rows = rsm.load_intents(rsm.INTENTS_V3)
        selected = rsm.select_sample(rsm.specified_intents(rows))
        with tempfile.TemporaryDirectory() as tmp:
            results_dir = Path(tmp) / "governed-v3-test"
            results_dir.mkdir()
            _populate_all(results_dir, [row["id"] for row in selected])
            return rs.run_rubric(
                results_dir=results_dir, creds=CREDS,
                call=FakeChat(responder=responder),
            )

    def test_analysis_runs_when_controls_pass_and_floor_met(self):
        controls = rsm.load_control_corpus()
        responder = _control_aware_responder(
            controls,
            lambda model, user: (VALID_RESPONSE, _usage(model), None),
        )
        # Act
        evidence = self._run(responder)
        # Assert
        self.assertEqual(evidence["controls"]["validity_check"], "passed")
        self.assertTrue(evidence["reliability"]["floor_met"])
        self.assertIsNotNone(evidence["analysis"])
        self.assertIsNone(evidence["analysis_skipped_reason"])
        self.assertEqual(
            evidence["analysis"]["per_arm"]["unconstrained"]["n"], 30
        )
        self.assertEqual(
            evidence["analysis"]["paired"]["A_vs_B"]["n_pairs"], 10
        )
        self.assertEqual(evidence["protocol"]["bootstrap_seed"], 20261202)
        self.assertEqual(
            evidence["reliability"]["bootstrap"]["seed"], 20261202
        )

    def test_analysis_is_skipped_when_the_reliability_floor_fails(self):
        controls = rsm.load_control_corpus()

        def sample_responder(model, user):
            payload = VALID_RESPONSE if model == "GLM" else LOW_SAMPLE_RESPONSE
            return payload, _usage(model), None

        # Act
        evidence = self._run(
            _control_aware_responder(controls, sample_responder)
        )
        # Assert
        self.assertEqual(evidence["controls"]["validity_check"], "passed")
        self.assertFalse(evidence["reliability"]["floor_met"])
        self.assertLess(evidence["reliability"]["kappa"], 0.6)
        self.assertLess(evidence["reliability"]["icc_2_1"], 0.7)
        self.assertIsNone(evidence["analysis"])
        self.assertIn(
            "reliability_floor_not_met",
            evidence["analysis_skipped_reason"],
        )
        self.assertNotIn(
            "control_separation_failed",
            evidence["analysis_skipped_reason"],
        )


GENERATOR_CODE = {"DeepSeek": "d", "GLM": "g", "Qwen": "q"}
ARM_CODE = {"unconstrained": "a", "syntax-only": "b", "full-contract": "c"}


class WireCrossAliasTests(unittest.TestCase):
    def test_every_wire_call_uses_the_assigned_cross_alias_rater(self):
        # Arrange: a unique neutral marker per cell (no alias/arm token).
        rows = rsm.load_intents(rsm.INTENTS_V3)
        selected = rsm.select_sample(rsm.specified_intents(rows))
        controls = rsm.load_control_corpus()
        cells = {}
        with tempfile.TemporaryDirectory() as tmp:
            results_dir = Path(tmp) / "governed-v3-test"
            results_dir.mkdir()
            for row in selected:
                for arm in rsm.ARMS:
                    for alias in rsm.ALIASES:
                        text = (
                            f'[workflow]\nname = "wf-{row["id"]}-'
                            f'{ARM_CODE[arm]}-{GENERATOR_CODE[alias]}"\n'
                        )
                        _write_cell(
                            results_dir, alias, arm, row["id"],
                            generated=True, workflow=text,
                        )
                        cells[text] = alias
            chat = FakeChat()
            # Act
            rs.run_rubric(results_dir=results_dir, creds=CREDS, call=chat)
        # Assert: 90 workflows x 2 raters + 5 controls x 2 raters.
        sample_calls = [
            call for call in chat.calls
            if any(text in call["user"] for text in cells)
        ]
        control_calls = [call for call in chat.calls if call not in sample_calls]
        self.assertEqual(len(sample_calls), 180)
        self.assertEqual(len(control_calls), 10)
        by_workflow = {}
        for call in sample_calls:
            matches = [text for text in cells if text in call["user"]]
            self.assertEqual(len(matches), 1)
            text = matches[0]
            generator = cells[text]
            self.assertIn(call["model"], rsm.raters_for(generator))
            self.assertNotEqual(call["model"], generator)
            by_workflow.setdefault(text, set()).add(call["model"])
        for text, generator in cells.items():
            self.assertEqual(by_workflow[text], set(rsm.raters_for(generator)))
        control_by_text = {}
        for call in control_calls:
            matches = [
                control["workflow_text"] for control in controls
                if control["workflow_text"] in call["user"]
            ]
            self.assertEqual(len(matches), 1)
            self.assertIn(call["model"], rsm.CONTROL_RATERS)
            control_by_text.setdefault(matches[0], set()).add(call["model"])
        self.assertEqual(len(control_by_text), 5)
        for models in control_by_text.values():
            self.assertEqual(models, set(rsm.CONTROL_RATERS))


class ControlScoringTests(unittest.TestCase):
    def test_all_controls_are_scored_with_the_frozen_prompt_by_two_fixed_raters(self):
        # Arrange
        controls = rsm.load_control_corpus()
        chat = FakeChat()
        # Act
        result = rs.score_controls(controls, chat, CREDS)
        # Assert
        self.assertEqual(len(result["items"]), 5)
        self.assertEqual(len(chat.calls), 10)
        for control in controls:
            expected = rp.build_rater_prompt(
                control["intent_text"], control["workflow_text"]
            )
            calls = [
                call for call in chat.calls
                if control["workflow_text"] in call["user"]
            ]
            self.assertEqual(len(calls), 2)
            self.assertEqual(
                {call["model"] for call in calls}, set(rsm.CONTROL_RATERS)
            )
            for call in calls:
                self.assertEqual(call["user"], expected)
                self.assertEqual(
                    rp.sha256_text(call["user"]), rp.sha256_text(expected)
                )
                self.assertEqual(call["system"], rp.SYSTEM_PROMPT)

    def test_missing_control_rater_fails_the_validity_check(self):
        def responder(model, user):
            if model == "GLM":
                return (None, {}, "synthetic outage")
            return (VALID_RESPONSE, _usage(model), None)

        # Act
        result = rs.score_controls(
            rsm.load_control_corpus(), FakeChat(responder=responder), CREDS
        )
        # Assert
        self.assertEqual(result["validity_check"], "failed")
        self.assertIn("missing_control_rating", result["failure_reasons"])


class SanitizationEvidenceTests(unittest.TestCase):
    def test_short_api_key_records_a_sanitization_warning_in_the_evidence(self):
        rows = rsm.load_intents(rsm.INTENTS_V3)
        selected = rsm.select_sample(rsm.specified_intents(rows))
        with tempfile.TemporaryDirectory() as tmp:
            results_dir = Path(tmp) / "governed-v3-test"
            results_dir.mkdir()
            _write_cell(
                results_dir, "DeepSeek", "unconstrained", selected[0]["id"],
                generated=True, workflow=WORKFLOW_TEXT,
            )
            # Act
            evidence = rs.run_rubric(
                results_dir=results_dir, creds=SHORT_CREDS, call=FakeChat()
            )
        # Assert
        self.assertEqual(len(evidence["sanitization_warnings"]), 1)
        self.assertIn(
            "shorter than 8", evidence["sanitization_warnings"][0]
        )
        self.assertEqual(evidence["protocol"]["bootstrap_seed"], 20261202)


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
