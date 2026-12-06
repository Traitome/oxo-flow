"""Capture-time failure classification and integrity summary (issue #1520 OPT-11).

The v3 mechanism analysis had to reconstruct 215/432 engine-arm infrastructure
failures from gitignored ``cli.log`` artifacts because ``result.json`` recorded
only the opaque ``template exited 1``. These tests pin the systematic-plan §4.1
fix: every failed generation records a structured ``failure = {class, detail}``
object at capture time, additive to the legacy ``error`` message, plus the
§4.6 automatic integrity summary (failure-class counts, infrastructure rate
per arm/provider, arm imbalance, recorded budget).

Provider-free: every function under test is pure or runs against mocked
provider/CLI calls (the ``test_run_eval_provider.py`` / ``test_arm_budget_parity.py``
patterns). The engine-arm error fixtures below are the REAL v3 terminal
``Error:`` lines as pinned in ``test_v3_mechanism_analysis.py`` and the frozen
v3 mechanism JSON — the classifier must accept the recorded shapes unchanged.
Frozen v2/v3 evidence is never re-scored; these classes are for FUTURE captures.
"""

import json
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest import mock

import run_eval


# Real v3 engine-arm terminal `Error:` lines (shapes recorded from the v3
# campaign's cli.log artifacts; see the v3 mechanism analysis and its test).
V3_ENGINE_ERROR_LINES = {
    "Error: AI generation failed: AI provider 'openai' failed: "
    "HTTP 504 from the AI gateway": "http_504",
    "Error: AI generation failed: Rate limited by openai.": "rate_limited",
    "Error: AI generation failed: AI request failed after 3 attempts: "
    "error sending request for url (http://proxy.example/v1)": "send_error",
    "Error: AI generation failed: AI request failed after 3 attempts: "
    "HTTP 502 Bad Gateway returned an empty body": "http_502",
    "Error: AI generation failed: Agent exceeded max rounds (10)":
        "max_rounds_exhausted",
}

# Real v3 Arm A (direct urllib) error shapes.
V3_ARM_A_ERROR_LINES = {
    "HTTP Error 504: Gateway Timeout": "http_504",
    "HTTP Error 429: Too Many Requests": "http_429",
    "Remote end closed connection without response": "send_error",
    "<urlopen error [Errno 8] nodename nor servname provided>": "send_error",
    "generation timed out": "timeout",
}


class EngineTerminalLineTests(unittest.TestCase):
    """Engine-arm terminal ``Error:`` lines classify at capture time."""

    def test_real_v3_error_lines_map_to_their_classes(self):
        for line, expected in V3_ENGINE_ERROR_LINES.items():
            with self.subTest(line=line):
                failure = run_eval.classify_failure(cli_output=line, exit_code=1)
                self.assertEqual(failure["class"], expected)
                self.assertIn("Error:", failure["detail"])

    def test_an_unrecognized_nonzero_exit_is_a_genuine_cli_failure(self):
        # The "cli_nonzero" residual: the CLI failed without a recognizable
        # provider error — exactly the case the opaque v3 message hid.
        failure = run_eval.classify_failure(
            cli_output="compiling the rendered template ...\n"
                       "Error: something unexpected happened",
            exit_code=1,
        )
        self.assertEqual(failure["class"], "cli_nonzero")

    def test_the_last_error_line_is_the_terminal_cause(self):
        log = "\n".join([
            "Error: AI generation failed: HTTP 504 from the AI gateway",
            "retrying internally ...",
            "Error: AI generation failed: Rate limited by openai.",
        ])
        failure = run_eval.classify_failure(cli_output=log, exit_code=1)
        self.assertEqual(failure["class"], "rate_limited")

    def test_without_an_error_line_the_last_captured_line_is_evidence(self):
        failure = run_eval.classify_failure(
            cli_output="stdout noise\npanic: the engine crashed", exit_code=101)
        self.assertEqual(failure["class"], "cli_nonzero")
        self.assertEqual(failure["detail"], "panic: the engine crashed")

    def test_an_empty_stderr_cannot_mask_stdout_evidence(self):
        # The cli.log separator line is never terminal evidence: with an
        # empty stderr half the last STDOUT line is what classifies.
        failure = run_eval.classify_failure(
            cli_output="panic: the engine crashed\n"
                       + run_eval._CLI_LOG_STDERR_MARK + "\n",
            exit_code=101,
        )
        self.assertEqual(failure["class"], "cli_nonzero")
        self.assertEqual(failure["detail"], "panic: the engine crashed")


class ArmADirectErrorTests(unittest.TestCase):
    """Arm A's direct-call error strings classify like the engine's."""

    def test_real_v3_arm_a_error_lines_map_to_their_classes(self):
        for line, expected in V3_ARM_A_ERROR_LINES.items():
            with self.subTest(line=line):
                self.assertEqual(
                    run_eval.classify_failure(error=line)["class"], expected)

    def test_extraction_failures_are_product_not_infrastructure(self):
        for line in ("no TOML found in response", "no .oxoflow file produced"):
            with self.subTest(line=line):
                self.assertEqual(
                    run_eval.classify_failure(error=line)["class"],
                    "extraction_failed")

    def test_a_bare_429_without_rate_limit_phrasing_is_http_429(self):
        self.assertEqual(
            run_eval.classify_failure(error="HTTP status 429 returned")["class"],
            "http_429")

    def test_a_2xx_mention_is_never_a_failure_class(self):
        # Only 4xx/5xx are provider error statuses; a "http 201" mention
        # in an error line must not classify as (or inflate) infrastructure.
        failure = run_eval.classify_failure(
            error="the request returned http 201 but the body was unusable",
            exit_code=1)
        self.assertNotEqual(failure["class"], "http_201")
        self.assertEqual(failure["class"], "cli_nonzero")

    def test_infrastructure_predicate_accepts_only_4xx_5xx_http_classes(self):
        self.assertTrue(
            run_eval.is_infrastructure_failure_class("http_504"))
        self.assertTrue(
            run_eval.is_infrastructure_failure_class("http_429"))
        self.assertFalse(
            run_eval.is_infrastructure_failure_class("http_201"))
        self.assertFalse(
            run_eval.is_infrastructure_failure_class("http_302"))

    def test_harness_timeout_flag_outranks_the_text(self):
        failure = run_eval.classify_failure(error="generation timed out",
                                            timed_out=True)
        self.assertEqual(failure["class"], "timeout")

    def test_no_evidence_is_unknown(self):
        self.assertEqual(run_eval.classify_failure(),
                         {"class": "unknown", "detail": ""})


class SanitizationTests(unittest.TestCase):
    """``detail`` is committed evidence: endpoints stripped, length-bounded."""

    PROVIDER_URL = "error sending request for url (http://proxy.example:38123/v1)"

    def test_detail_never_carries_a_provider_endpoint(self):
        failure = run_eval.classify_failure(error=self.PROVIDER_URL)
        self.assertEqual(failure["class"], "send_error")
        self.assertNotIn("proxy.example", failure["detail"])
        self.assertIn("<provider-endpoint>", failure["detail"])

    def test_detail_is_bounded(self):
        failure = run_eval.classify_failure(error="x" * 5000)
        self.assertLessEqual(len(failure["detail"]), 240)

    def test_success_records_no_failure_object(self):
        # Only failed generations classify; the hook never invents one.
        self.assertEqual(run_eval.classify_failure(error=None), {
            "class": "unknown", "detail": "",
        })


class RunGenerationHookTests(unittest.TestCase):
    """``run_generation`` records ``failure`` on every failed path.

    Same mock patterns as ``test_run_eval_provider.py``: the Arm A chat call
    and the engine ``subprocess.run`` are replaced, no network, no binary.
    """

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

    def test_arm_a_transport_error_records_the_failure_object(self):
        def fake_chat(creds, model, system, user, **kwargs):
            return (None, {}, "HTTP Error 504: Gateway Timeout")

        with tempfile.TemporaryDirectory() as tmp:
            run_dir = Path(tmp)
            with mock.patch.object(run_eval, "openai_chat", fake_chat):
                meta = run_eval.run_generation(
                    "unconstrained", "an intent", "GLM", run_dir,
                    dict(self.CREDS), "oxo-flow", self.Args(),
                )
        self.assertIs(meta["generated"], False)
        self.assertEqual(meta["error"], "HTTP Error 504: Gateway Timeout")
        self.assertEqual(meta["failure"]["class"], "http_504")

    def test_arm_a_empty_response_is_an_extraction_failure(self):
        def fake_chat(creds, model, system, user, **kwargs):
            return ("no fences in this completion",
                    {"input": 5, "output": 6, "reported_model": "GLM"}, None)

        with tempfile.TemporaryDirectory() as tmp:
            run_dir = Path(tmp)
            with mock.patch.object(run_eval, "openai_chat", fake_chat):
                meta = run_eval.run_generation(
                    "unconstrained", "an intent", "GLM", run_dir,
                    dict(self.CREDS), "oxo-flow", self.Args(),
                )
        self.assertEqual(meta["error"], "no TOML found in response")
        self.assertEqual(meta["failure"]["class"], "extraction_failed")

    def test_engine_nonzero_exit_classifies_from_the_captured_log(self):
        class Completed:
            returncode = 1
            stdout = "starting the agent loop ...\n"
            stderr = ("Error: AI generation failed: AI provider 'openai' "
                      "failed: HTTP 504 from the AI gateway\n")

        def fake_run(cmd, cwd=None, env=None, timeout=None,
                     capture_output=False, text=False):
            return Completed()

        with tempfile.TemporaryDirectory() as tmp:
            run_dir = Path(tmp)
            with mock.patch.object(run_eval.subprocess, "run", fake_run):
                meta = run_eval.run_generation(
                    "syntax-only", "an intent", "GLM", run_dir,
                    dict(self.CREDS), "oxo-flow", self.Args(),
                )
            self.assertEqual(meta["error"], "template exited 1")
            self.assertEqual(meta["failure"]["class"], "http_504")
            # The legacy message fields survive unchanged (additive only),
            # and the captured log artifact lands beside the cell.
            self.assertFalse(meta["generated"])
            self.assertTrue((run_dir / "cli.log").is_file())

    def test_engine_harness_timeout_records_the_timeout_class(self):
        def fake_run(cmd, cwd=None, env=None, timeout=None,
                     capture_output=False, text=False):
            raise subprocess.TimeoutExpired(cmd="template", timeout=timeout)

        with tempfile.TemporaryDirectory() as tmp:
            run_dir = Path(tmp)
            with mock.patch.object(run_eval.subprocess, "run", fake_run):
                meta = run_eval.run_generation(
                    "syntax-only", "an intent", "GLM", run_dir,
                    dict(self.CREDS), "oxo-flow", self.Args(),
                )
        self.assertEqual(meta["error"], "generation timed out")
        self.assertEqual(meta["failure"]["class"], "timeout")

    def test_successful_generation_records_no_failure(self):
        def fake_chat(creds, model, system, user, **kwargs):
            return ("```toml\n[workflow]\nname = \"x\"\n```",
                    {"input": 1, "output": 2, "reported_model": "GLM"}, None)

        with tempfile.TemporaryDirectory() as tmp:
            run_dir = Path(tmp)
            with mock.patch.object(run_eval, "openai_chat", fake_chat):
                meta = run_eval.run_generation(
                    "unconstrained", "an intent", "GLM", run_dir,
                    dict(self.CREDS), "oxo-flow", self.Args(),
                )
        self.assertTrue(meta["generated"])
        self.assertIsNone(meta["failure"])


def _row(arm, model, *, generated=True, error=None, failure=None):
    """One cell row with the full shape aggregate_report renders."""
    row = {
        "intent_id": "i", "tier": "t1", "model": model, "variant": arm,
        "vague": False,
        "generated": generated,
        "input_tokens": 0 if not generated else 1,
        "output_tokens": 0 if not generated else 1,
        "est_cost_usd": 0.0,
        "wall_s": 1.0,
        "error": error,
        "gates": {
            "validate": {"pass": generated},
            "dry-run": {"pass": generated},
            "lint": {"pass": generated},
        },
        "all_gates_pass": generated,
        "fidelity_pass": generated,
        "method_guard_pass": True,
        "success": generated,
        "forbids": [],
        "missing_required_tools": [],
        "method_forbidden": [],
    }
    if failure is not None:
        row["failure"] = failure
    return row


class IntegritySummaryTests(unittest.TestCase):
    """The §4.6 integrity summary: class counts, rates, imbalance, budget."""

    def test_failure_classes_count_per_arm(self):
        runs = [
            _row("syntax-only", "DeepSeek",
                 generated=False, error="template exited 1",
                 failure={"class": "http_504", "detail": "d"}),
            _row("syntax-only", "DeepSeek",
                 generated=False, error="template exited 1",
                 failure={"class": "rate_limited", "detail": "d"}),
            _row("full-contract", "DeepSeek",
                 generated=False, error="template exited 1",
                 failure={"class": "max_rounds_exhausted", "detail": "d"}),
            _row("unconstrained", "GLM",
                 generated=False, error="HTTP Error 429: Too Many Requests",
                 failure={"class": "http_429", "detail": "d"}),
        ]
        summary = run_eval.integrity_summary(runs)
        self.assertEqual(summary["cells"], 4)
        self.assertEqual(summary["failure_classes"], {
            "full-contract": {"max_rounds_exhausted": 1},
            "syntax-only": {"http_504": 1, "rate_limited": 1},
            "unconstrained": {"http_429": 1},
        })
        self.assertEqual(summary["unclassified_failures"], 0)

    def test_infrastructure_classes_are_transport_only(self):
        for failure_class in ("http_504", "http_429", "http_502",
                              "rate_limited", "send_error", "timeout"):
            with self.subTest(failure_class=failure_class):
                self.assertTrue(
                    run_eval.is_infrastructure_failure_class(failure_class))
        for failure_class in ("max_rounds_exhausted", "extraction_failed",
                              "cli_nonzero", "unknown", None, ""):
            with self.subTest(failure_class=failure_class):
                self.assertFalse(
                    run_eval.is_infrastructure_failure_class(failure_class))

    def test_infrastructure_rate_uses_the_all_cells_denominator(self):
        runs = [_row("syntax-only", "DeepSeek",
                     generated=False, error="template exited 1",
                     failure={"class": "send_error", "detail": "d"})]
        runs += [_row("syntax-only", "DeepSeek") for _ in range(49)]
        rate = (run_eval.integrity_summary(runs)
                ["infrastructure_rate_by_model_arm"]["DeepSeek"]["syntax-only"])
        self.assertEqual(rate["cells"], 50)
        self.assertEqual(rate["infrastructure_failures"], 1)
        self.assertEqual(rate["rate"], 0.02)

    def test_rate_above_threshold_warns_and_below_does_not(self):
        def runs_with_failures(failures, total):
            rows = [_row("syntax-only", "DeepSeek",
                         generated=False, error="template exited 1",
                         failure={"class": "http_504", "detail": "d"})
                    for _ in range(failures)]
            rows += [_row("syntax-only", "DeepSeek")
                     for _ in range(total - failures)]
            return rows

        # 1/100 = 1% — inside the 2% plan threshold.
        below = run_eval.integrity_summary(runs_with_failures(1, 100))
        self.assertEqual(below["warnings"], [])
        # 3/100 = 3% — above it, with the plan §5 consequence named.
        above = run_eval.integrity_summary(runs_with_failures(3, 100))
        self.assertEqual(len(above["warnings"]), 1)
        self.assertIn("DeepSeek/syntax-only", above["warnings"][0])
        self.assertIn("restart fresh", above["warnings"][0])

    def test_arm_imbalance_per_model_warns_over_two_cells(self):
        runs = [_row("syntax-only", "GLM") for _ in range(5)]
        runs += [_row("full-contract", "GLM") for _ in range(2)]
        runs += [_row("unconstrained", "GLM")]
        summary = run_eval.integrity_summary(runs)
        entry = summary["arm_imbalance_by_model"]["GLM"]
        self.assertEqual(entry["cells_by_arm"],
                         {"full-contract": 2, "syntax-only": 5,
                          "unconstrained": 1})
        self.assertEqual(entry["imbalance"], 4)
        self.assertEqual(len(summary["warnings"]), 1)
        self.assertIn("imbalance 4 cells", summary["warnings"][0])

    def test_legacy_failed_rows_count_as_unclassified(self):
        # Frozen v1/v2/v3 rows carry no `failure` field; the summary says so
        # instead of guessing a class from the opaque message — and the
        # arm's infrastructure rate is UNKNOWN (never a fabricated 0):
        # those opaque failures may hide infrastructure.
        runs = [
            _row("syntax-only", "GLM", generated=False,
                 error="template exited 1"),
            _row("syntax-only", "GLM"),
        ]
        summary = run_eval.integrity_summary(runs)
        self.assertEqual(summary["failure_classes"],
                         {"syntax-only": {"unclassified": 1}})
        self.assertEqual(summary["unclassified_failures"], 1)
        stats = (summary["infrastructure_rate_by_model_arm"]
                 ["GLM"]["syntax-only"])
        self.assertEqual(stats["infrastructure_failures"], 0)
        self.assertIsNone(stats["rate"])
        self.assertEqual(summary["warnings"], [])

    def test_one_classified_failure_makes_the_rate_computable(self):
        # A single classified failure in the arm turns the unknown into a
        # real recorded rate (the classified part is evidence).
        runs = [
            _row("syntax-only", "GLM", generated=False,
                 error="template exited 1",
                 failure={"class": "cli_nonzero", "detail": "d"}),
            _row("syntax-only", "GLM", generated=False,
                 error="template exited 1"),
            _row("syntax-only", "GLM"),
            _row("syntax-only", "GLM"),
        ]
        stats = (run_eval.integrity_summary(runs)
                 ["infrastructure_rate_by_model_arm"]["GLM"]["syntax-only"])
        self.assertEqual(stats["cells"], 4)
        self.assertEqual(stats["infrastructure_failures"], 0)
        self.assertEqual(stats["rate"], 0.0)

    def test_budget_is_quoted_not_rederived(self):
        arm_sampling = {
            "unconstrained": {"max_tokens": 16384, "temperature": 0.0},
            "syntax-only": {"max_tokens_env": "OXO_FLOW_AI_MAX_TOKENS",
                            "temperature": None},
            "full-contract": {"max_tokens_env": "OXO_FLOW_AI_MAX_TOKENS",
                              "temperature": None},
        }
        budget_env = {"OXO_FLOW_AI_MAX_TOKENS": "16384"}
        summary = run_eval.integrity_summary(
            [_row("syntax-only", "GLM")],
            arm_sampling=arm_sampling, budget_env=budget_env)
        self.assertEqual(summary["budget"]["arm_sampling"], arm_sampling)
        self.assertEqual(summary["budget"]["budget_env"], budget_env)

    def test_summary_is_deterministic_for_a_dataset(self):
        runs = [
            _row("syntax-only", "GLM", generated=False,
                 error="template exited 1",
                 failure={"class": "http_504", "detail": "d"}),
            _row("unconstrained", "Qwen", generated=False,
                 error="rate limited", failure={"class": "rate_limited",
                                                "detail": "d"}),
        ]
        first = json.dumps(run_eval.integrity_summary(runs), indent=2)
        second = json.dumps(run_eval.integrity_summary(runs), indent=2)
        self.assertEqual(first, second)


class ReportIntegritySectionTests(unittest.TestCase):
    """The campaign report carries the section — and only for new captures.

    Byte-stability contract: a legacy row set (no ``failure`` field, no
    recorded budget blocks) renders exactly as before, so re-aggregating a
    frozen v1/v2/v3 dataset keeps its report identical.
    """

    LEGACY_ROWS = [
        _row("syntax-only", "GLM"),
        _row("unconstrained", "GLM"),
    ]

    def _render(self, rows, **kwargs):
        return run_eval.aggregate_report(
            rows, profile="compact", stamp="s", binary="b", **kwargs)

    def test_legacy_rows_render_no_integrity_section(self):
        report = self._render(self.LEGACY_ROWS)
        self.assertNotIn("Integrity summary", report)

    def test_rows_with_failure_data_carry_the_section(self):
        rows = self.LEGACY_ROWS + [
            _row("syntax-only", "DeepSeek", generated=False,
                 error="template exited 1",
                 failure={"class": "http_504", "detail": "gateway"}),
        ]
        report = self._render(rows)
        self.assertIn("## Integrity summary", report)
        self.assertIn("http_504", report)
        self.assertIn("Infrastructure failure rate per arm/provider", report)
        self.assertIn("Arm imbalance per model", report)
        # A 1/1 rate breaches the 2% plan threshold; the report says so.
        self.assertIn("WARNING: infrastructure failure rate", report)

    def test_below_threshold_failure_data_reports_no_breach(self):
        rows = [_row("syntax-only", "DeepSeek", generated=False,
                     error="template exited 1",
                     failure={"class": "http_504", "detail": "gateway"})]
        rows += [_row("syntax-only", "DeepSeek") for _ in range(99)]
        report = self._render(rows)
        self.assertIn("## Integrity summary", report)
        self.assertIn("No threshold breaches", report)

    def test_all_legacy_arm_renders_unknown_rate_never_zero(self):
        # An arm whose failures are all legacy (unclassified) may be
        # hiding infrastructure: the report says "unknown", never 0.0%.
        rows = [
            _row("syntax-only", "GLM", generated=False,
                 error="template exited 1"),  # legacy arm: rate unknown
            _row("syntax-only", "DeepSeek", generated=False,
                 error="template exited 1",
                 failure={"class": "rate_limited", "detail": "d"}),
            _row("syntax-only", "DeepSeek"),
            _row("syntax-only", "DeepSeek"),
        ]
        report = self._render(rows)
        self.assertIn("| GLM | syntax-only | 1 | 0 | unknown |", report)
        self.assertIn("| DeepSeek | syntax-only | 3 | 1 | 33.3% |", report)

    def test_frozen_v3_shape_budget_env_alone_never_triggers_the_section(self):
        """A v3-shaped dataset re-aggregates byte-identically.

        The frozen v3 harness records `budget_env` (the analysis gate
        reads it) but predates both `arm_sampling` (#1537) and the
        per-cell `failure` field (OPT-11). The section gate keys on the
        NEW-capture markers only: re-aggregating this payload must render
        exactly the same bytes as a payload without any budget blocks,
        so --report-only can never write a changed report into the
        frozen campaign dir.
        """
        v3_shape = {"budget_env": {"OXO_FLOW_AI_MAX_TOKENS": "16384",
                                   "OXO_FLOW_AI_TIMEOUT_SECS": "300"}}
        without = self._render(self.LEGACY_ROWS)
        with_budget = self._render(self.LEGACY_ROWS, budget_env=v3_shape)
        self.assertNotIn("Integrity summary", with_budget)
        self.assertEqual(without, with_budget)

    def test_arm_sampling_alone_triggers_the_section_and_quotes_the_budget(self):
        # A clean post-#1537 campaign must still EVIDENCE zero
        # infrastructure failures and quote its budget (the OPT-12/OPT-11
        # carry note) — arm_sampling is the new-capture marker.
        report = self._render(
            self.LEGACY_ROWS,
            arm_sampling={"unconstrained": {"max_tokens": 16384,
                                            "temperature": 0.0}},
            budget_env={"OXO_FLOW_AI_MAX_TOKENS": "16384"},
        )
        self.assertIn("## Integrity summary", report)
        self.assertIn("No generation failures recorded.", report)
        self.assertIn("max_tokens", report)
        self.assertIn("OXO_FLOW_AI_MAX_TOKENS", report)

    def test_rendered_section_is_deterministic(self):
        rows = self.LEGACY_ROWS + [
            _row("syntax-only", "DeepSeek", generated=False,
                 error="template exited 1",
                 failure={"class": "send_error", "detail": "d"}),
            _row("full-contract", "DeepSeek", generated=False,
                 error="template exited 1",
                 failure={"class": "rate_limited", "detail": "d"}),
        ]
        kwargs = {"arm_sampling": {"unconstrained": {"max_tokens": 16384}},
                  "budget_env": {"OXO_FLOW_AI_MAX_TOKENS": "16384"}}
        self.assertEqual(self._render(rows, **kwargs),
                         self._render(rows, **kwargs))


class BinaryIdentityTests(unittest.TestCase):
    """§4.5: the binary is hashed and stamped at LAUNCH, not campaign end."""

    def test_identity_carries_hash_and_mtime(self):
        with tempfile.TemporaryDirectory() as tmp:
            binary = Path(tmp) / "oxo-flow"
            binary.write_bytes(b"binary-bytes")
            identity = run_eval.binary_identity(binary)
            self.assertEqual(identity["sha256"], run_eval.sha256_file(binary))
            self.assertTrue(identity["sha256"].startswith("sha256:"))
            self.assertEqual(identity["mtime_ns"],
                             binary.stat().st_mtime_ns)

    def test_missing_binary_yields_nones_not_an_exception(self):
        identity = run_eval.binary_identity(Path("/nonexistent/oxo-flow"))
        self.assertIsNone(identity["sha256"])
        self.assertIsNone(identity["mtime_ns"])


if __name__ == "__main__":
    unittest.main()
