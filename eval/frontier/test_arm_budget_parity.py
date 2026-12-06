"""Arm budget/temperature parity tests (issue #1520 OPT-12).

The v3 campaign ran Arm A under a hardcoded ``max_tokens=8192`` while the
engine arms (B/C) inherited the frozen ``OXO_FLOW_AI_MAX_TOKENS=16384``;
the asymmetry is disclosed post hoc in the v3 report's addendum and is
removed here for future campaigns. These tests pin the parity contract so
it cannot silently regress:

- Arm A's WIRE budget (what the chat call actually sends) must equal the
  frozen engine budget — asserted through ``run_generation`` with a mocked
  chat function, not against a retyped constant.
- The single source is ``statistical_report.FROZEN_BUDGET_ENV``: the same
  constant the analysis gate enforces on the recorded engine ``budget_env``.
- Each arm's temperature is a declared per-arm constant (Arm A pins 0.0,
  Arms B/C inherit the provider default), never an accident of a helper
  default.

No network: the provider call is mocked, exactly like
``test_run_eval_provider.py``.
"""

import tempfile
import unittest
from pathlib import Path
from unittest import mock

import run_eval
import statistical_report


# The pre-registered output budget, read from the frozen engine env — the
# same constant the analysis gate enforces (budget_env equality, fail-closed).
ENGINE_MAX_TOKENS = int(
    statistical_report.FROZEN_BUDGET_ENV["OXO_FLOW_AI_MAX_TOKENS"]
)


class ArmBudgetParityTests(unittest.TestCase):
    """Arm A's resolved budget must equal the engine arms' frozen budget."""

    CREDS = {
        "provider": "openai",
        "api_key": "resolved-key",
        "api_url": "http://proxy.example/v1",
        "model": "DeepSeek",
    }

    class Args:
        profile = "compact"
        attempts = 1
        max_retries = None
        timeout = 10
        arm_a_protocol = "openai"

    def _arm_a_wire_call(self) -> dict:
        """Run one mocked unconstrained generation; return the chat kwargs."""
        captured = {}

        def fake_chat(creds, model, system, user, **kwargs):
            captured.update(kwargs)
            return ("```toml\n[workflow]\nname = \"x\"\n```",
                    {"input": 1, "output": 2, "reported_model": "DeepSeek"},
                    None)

        with tempfile.TemporaryDirectory() as tmp:
            run_dir = Path(tmp)
            with mock.patch.object(run_eval, "openai_chat", fake_chat):
                run_eval.run_generation(
                    "unconstrained", "an intent", "GLM", run_dir,
                    dict(self.CREDS), "oxo-flow", self.Args(),
                )
        return captured

    def test_arm_a_wire_budget_equals_the_frozen_engine_budget(self):
        """Fails if Arm A's budget differs from the engine env budget.

        Regression pin for the v3 campaign's 8192-vs-16384 asymmetry: the
        assertion inspects the ACTUAL chat-call kwarg, so re-hardcoding a
        different number at the call site fails here even when the shared
        helper is untouched.
        """
        captured = self._arm_a_wire_call()
        self.assertEqual(captured.get("max_tokens"), ENGINE_MAX_TOKENS)

    def test_frozen_output_budget_is_the_single_source(self):
        """Arm A's budget derives from the frozen engine env.

        The value must flow from the same source the engine arms are
        verified against — never a second, retyped literal that can drift.
        """
        self.assertEqual(run_eval.frozen_output_budget(), ENGINE_MAX_TOKENS)

    def test_pre_registered_budget_is_16384(self):
        """The frozen number itself is pinned.

        Changing ``FROZEN_BUDGET_ENV`` is a pre-registration act; this
        assertion makes such a change deliberate and visible here.
        """
        self.assertEqual(ENGINE_MAX_TOKENS, 16384)
        self.assertEqual(run_eval.frozen_output_budget(), 16384)

    def test_engine_budget_env_is_recorded_and_pinned(self):
        """The budget the engine arms run under must be verifiable.

        ``run_eval`` records ``budget_env`` from these keys, and the frozen
        analysis constant pins the token budget — otherwise the analysis
        gate could not verify what Arms B/C actually ran.
        """
        self.assertIn("OXO_FLOW_AI_MAX_TOKENS", run_eval.BUDGET_ENV_VARS)
        self.assertIn("OXO_FLOW_AI_MAX_TOKENS",
                      statistical_report.FROZEN_BUDGET_ENV)

    def test_arm_a_temperature_is_the_declared_constant(self):
        """Arm A pins temperature 0 as a declared per-arm constant."""
        captured = self._arm_a_wire_call()
        self.assertEqual(captured.get("temperature"),
                         run_eval.ARM_A_TEMPERATURE)
        self.assertEqual(run_eval.ARM_A_TEMPERATURE, 0.0)

    def test_engine_arm_temperature_is_the_declared_provider_default(self):
        """Arms B/C declare that they send no temperature field.

        ``None`` means the engine CLI sets no temperature and the provider's
        server-side default applies — the disclosed asymmetry, kept explicit.
        """
        self.assertIsNone(run_eval.ARM_B_C_TEMPERATURE)
        self.assertIsNone(run_eval.ENGINE_ARM_SAMPLING["temperature"])
        self.assertEqual(
            run_eval.ENGINE_ARM_SAMPLING["max_tokens_env"],
            "OXO_FLOW_AI_MAX_TOKENS",
        )


if __name__ == "__main__":
    unittest.main()
