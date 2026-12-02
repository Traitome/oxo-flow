"""Provider-free tests for the frozen rater protocol (#1445 L4).

The protocol module is split from the harness so these tests pin the prompt
bytes, the strict JSON contract, the one-retry policy, and the sanitizers
independently of orchestration.
"""

import json
import unittest

import rubric_protocol as rp
import rubric_sample as rsm
import rubric_sensitivity as rs
import rubric_stats as rst
from rubric_test_support import (
    CREDS,
    FakeChat,
    SHORT_CREDS,
    VALID_RESPONSE,
    WORKFLOW_TEXT,
)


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
        self.assertEqual(rp.MAX_TOKENS, 8192)
        self.assertEqual(rp.TIMEOUT_S, 300)
        self.assertEqual(rp.TEMPERATURE, 0.0)
        self.assertEqual(rp.TRANSPORT_ATTEMPTS, 3)
        self.assertEqual(rp.CONTENT_ATTEMPTS, 2)
        self.assertEqual(rp.RETRY_BACKOFF_S, (2.0, 8.0))
        self.assertEqual(rp.RATER_CALL_DELAY_S, 1.0)
        self.assertEqual(rsm.ALIASES, ("DeepSeek", "GLM", "Qwen"))
        self.assertEqual(rsm.CONTROL_RATERS, ("DeepSeek", "GLM"))
        self.assertEqual(rs.FORMAT, "oxo-flow.rubric-sensitivity/v1")


class PromptTests(unittest.TestCase):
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


    def test_prompt_rejects_empty_texts(self):
        with self.assertRaises(rp.RubricError):
            rp.build_rater_prompt("", WORKFLOW_TEXT)
        with self.assertRaises(rp.RubricError):
            rp.build_rater_prompt("intent", "   ")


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
    def setUp(self):
        # Record the backoff/pacing waits instead of sleeping (provider-free).
        self._orig_sleep = rp._sleep
        self.sleeps: list[float] = []
        rp._sleep = self.sleeps.append

    def tearDown(self):
        rp._sleep = self._orig_sleep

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
        self.assertEqual(self.sleeps, [])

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
        # Content retries never sleep: the backoff belongs to transport only.
        self.assertEqual(self.sleeps, [])

    def test_transport_error_is_retried_then_recorded(self):
        chat = FakeChat(responses=[
            (None, {}, "connection refused"),
            (VALID_RESPONSE, {}, None),
        ])
        outcome = rp.rate_with_retry(chat, CREDS, "Qwen", "prompt")
        self.assertIsNotNone(outcome["score"])
        self.assertEqual(outcome["attempts"][0]["error"], "transport_error")
        self.assertEqual(self.sleeps, [2.0])

        failing = FakeChat(responses=[
            (None, {}, "connection refused"),
            (None, {}, "connection refused"),
            (None, {}, "connection refused"),
        ])
        missing = rp.rate_with_retry(failing, CREDS, "Qwen", "prompt")
        self.assertIsNone(missing["score"])
        self.assertEqual(missing["error"], "transport_error")
        self.assertEqual(len(missing["attempts"]), 3)
        self.assertEqual(self.sleeps, [2.0, 2.0, 8.0])

    def test_transport_budget_recovers_on_the_third_attempt(self):
        # Arrange: two 429-class transport failures, then a valid answer.
        chat = FakeChat(responses=[
            (None, {}, "HTTP Error 429: Too Many Requests"),
            (None, {}, "HTTP Error 429: Too Many Requests"),
            (VALID_RESPONSE, {"input": 2, "output": 1}, None),
        ])
        # Act
        outcome = rp.rate_with_retry(chat, CREDS, "DeepSeek", "prompt")
        # Assert
        self.assertIsNotNone(outcome["score"])
        self.assertEqual(len(outcome["attempts"]), 3)
        self.assertEqual(
            [attempt["error"] for attempt in outcome["attempts"]],
            ["transport_error", "transport_error", None],
        )
        self.assertEqual(self.sleeps, [2.0, 8.0])

    def test_content_budget_is_independent_of_the_transport_budget(self):
        # Arrange: transport, then two invalid contents -> content budget
        # exhausted (2), so the third transport attempt is never spent.
        chat = FakeChat(responses=[
            (None, {}, "HTTP Error 502: Bad Gateway"),
            ("not json", {}, None),
            ("not json", {}, None),
        ])
        # Act
        outcome = rp.rate_with_retry(chat, CREDS, "GLM", "prompt")
        # Assert
        self.assertIsNone(outcome["score"])
        self.assertEqual(outcome["error"], "invalid_json")
        self.assertEqual(len(outcome["attempts"]), 3)
        self.assertEqual(len(chat.calls), 3)

    def test_pacing_sleeps_the_fixed_delay(self):
        rp.pace()
        self.assertEqual(self.sleeps, [rp.RATER_CALL_DELAY_S])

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
        self.assertEqual(chat.calls[0]["max_tokens"], 8192)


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


class SanitizationHardeningTests(unittest.TestCase):
    def test_single_segment_absolute_paths_are_redacted(self):
        # Arrange: /root and /data are one-component absolute paths.
        payload = {"text": "reads /root and /data and /etc/passwd"}
        # Act
        clean = rp.sanitize_payload(payload, CREDS)
        # Assert
        self.assertNotIn("/root", clean["text"])
        self.assertNotIn("/data", clean["text"])
        self.assertNotIn("/etc", clean["text"])
        self.assertIn("<redacted-path>", clean["text"])

    def test_port_bearing_urls_are_redacted_by_scheme_pattern(self):
        payload = {
            "text": "endpoint http://example.com:8080/v1 and "
                    "https://api.example.org/x"
        }
        creds = {
            "api_key": "long-enough-key",
            "api_url": "https://elsewhere.example/v1",
        }
        # Act
        clean = rp.sanitize_payload(payload, creds)
        # Assert
        self.assertNotIn("http://", clean["text"])
        self.assertNotIn("https://", clean["text"])
        self.assertNotIn("example.com", clean["text"])
        self.assertIn("<redacted-url>", clean["text"])

    def test_short_api_key_is_not_globally_replaced_and_warns(self):
        # A 3-character key must not rewrite every occurrence of "abc".
        payload = {"text": "abc stays but /root is redacted"}
        # Act
        clean = rp.sanitize_payload(payload, SHORT_CREDS)
        warnings = rp.sanitization_warnings(SHORT_CREDS)
        # Assert
        self.assertIn("abc stays", clean["text"])
        self.assertNotIn("/root", clean["text"])
        self.assertEqual(len(warnings), 1)
        self.assertIn("shorter than 8", warnings[0])
        self.assertEqual(rp.sanitization_warnings(CREDS), [])

    def test_long_api_key_is_verbatim_redacted(self):
        # Act
        clean = rp.sanitize_payload({"text": "token dummy-key here"}, CREDS)
        # Assert
        self.assertNotIn("dummy-key", clean["text"])
        self.assertIn("<redacted-credential>", clean["text"])
        self.assertEqual(rp.sanitization_warnings(CREDS), [])

    def test_api_url_is_handled_by_the_url_pattern_not_verbatim(self):
        # The endpoint is never subject to the short-key threshold.
        creds = {
            "api_key": "long-enough-key",
            "api_url": "http://example.com:8080/v1",
        }
        # Act
        clean = rp.sanitize_payload({"text": creds["api_url"]}, creds)
        # Assert
        self.assertEqual(clean["text"], "<redacted-url>")
        self.assertEqual(rp.sanitization_warnings(creds), [])

    def test_non_url_api_url_is_reported_as_a_warning(self):
        # A non-scheme endpoint is not covered by the URL pattern.
        creds = {"api_key": "long-enough-key", "api_url": "localhost:8080"}
        # Act
        warnings = rp.sanitization_warnings(creds)
        # Assert
        self.assertEqual(len(warnings), 1)
        self.assertIn("api_url", warnings[0])
        self.assertIn("scheme://", warnings[0])


