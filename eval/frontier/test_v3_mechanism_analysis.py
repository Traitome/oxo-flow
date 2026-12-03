#!/usr/bin/env python3
"""Provider-free unit tests for the v3 mechanism diagnosis helper."""

from __future__ import annotations

import json
import sys
import tempfile
import unittest
from pathlib import Path

_HERE = Path(__file__).resolve().parent
if str(_HERE) not in sys.path:
    sys.path.insert(0, str(_HERE))

import v3_mechanism_analysis as mech


class ArmAClassificationTests(unittest.TestCase):
    def test_each_arm_a_error_maps_to_its_terminal_cause(self):
        cases = {
            "HTTP Error 429: Too Many Requests": "transport_429",
            "HTTP Error 504: Gateway Timeout": "transport_504",
            "Remote end closed connection without response": "transport_closed",
            "<urlopen error [Errno 8] nodename nor servname provided>": "transport_dns",
            "generation timed out": "transport_timeout",
            "no TOML found in response": "content_no_toml",
            "something else": "other",
        }
        for error, expected in cases.items():
            with self.subTest(error=error):
                self.assertEqual(mech.classify_arm_a(error), expected)


class EngineClassificationTests(unittest.TestCase):
    def test_each_cli_error_line_maps_to_its_terminal_cause(self):
        cases = {
            "Error: AI generation failed: AI provider 'openai' failed: HTTP 504 from the AI gateway": "transport_504",
            "Error: AI generation failed: Rate limited by openai.": "rate_limited",
            "Error: AI generation failed: AI request failed after 3 attempts: error sending request for url (http://x)": "transport_send",
            "Error: AI generation failed: AI request failed after 3 attempts: HTTP 502 Bad Gateway returned an empty body": "transport_other",
            "Error: AI generation failed: Agent exceeded max rounds (10)": "max_rounds",
            "Error: something unexpected": "other",
        }
        for line, expected in cases.items():
            with self.subTest(line=line):
                self.assertEqual(mech.classify_engine(line, None), expected)

    def test_missing_log_falls_back_to_the_result_error(self):
        self.assertEqual(
            mech.classify_engine(None, "generation timed out"), "transport_timeout"
        )

    def test_the_last_error_line_is_the_terminal_cause(self):
        log = "\n".join([
            "Error: AI generation failed: HTTP 504 from the AI gateway",
            "retrying internally ...",
            "Error: AI generation failed: Rate limited by openai.",
        ])
        self.assertEqual(mech.classify_engine(log, None), "rate_limited")


class LayerTests(unittest.TestCase):
    def test_layer_d_requires_all_four_flags(self):
        row = {
            "all_gates_pass": True,
            "fidelity_pass": True,
            "method_guard_pass": True,
            "method_steps_pass": True,
        }
        self.assertTrue(mech.layer_d_pass(row))
        for missing in row:
            with self.subTest(missing=missing):
                self.assertFalse(mech.layer_d_pass({**row, missing: False}))


def _cell(provider, arm, intent, seed, generated, layer_d, cause):
    return {
        "provider": provider,
        "arm": arm,
        "intent_id": intent,
        "seed": seed,
        "generated": generated,
        "layer_d": layer_d,
        "cause": cause,
        "output_tokens": 0,
    }


class ExploratoryAnalysisTests(unittest.TestCase):
    def test_pairs_with_an_infrastructure_cell_are_dropped(self):
        cells = [
            _cell("DeepSeek", "arm_b", "i1", 1, True, True, "ok"),
            _cell("DeepSeek", "arm_c", "i1", 1, True, False, "ok"),
            _cell("DeepSeek", "arm_b", "i2", 1, False, False, "transport_504"),
            _cell("DeepSeek", "arm_c", "i2", 1, True, True, "ok"),
        ]
        result = mech.exploratory_no_infrastructure(cells, {"i1", "i2"})
        deepseek = result["per_provider"]["DeepSeek"]
        self.assertEqual(deepseek["pairs"], 1)
        self.assertEqual(deepseek["dropped_infrastructure"], 1)
        # B-only pass on the surviving pair.
        self.assertEqual(deepseek["b_only_pass"], 1)
        self.assertEqual(deepseek["c_only_pass"], 0)
        self.assertEqual(deepseek["c_only_pass"], 0)

    def test_vague_intents_never_enter_the_exploratory_analysis(self):
        cells = [
            _cell("GLM", "arm_b", "vague-x", 1, True, True, "ok"),
            _cell("GLM", "arm_c", "vague-x", 1, True, False, "ok"),
        ]
        result = mech.exploratory_no_infrastructure(cells, {"i1"})
        self.assertEqual(result["pooled"]["pairs"], 0)

    def test_b_and_c_only_counts_follow_the_printed_convention(self):
        cells = [
            _cell("Qwen", "arm_b", "i1", 1, True, False, "ok"),
            _cell("Qwen", "arm_c", "i1", 1, True, True, "ok"),
        ]
        result = mech.exploratory_no_infrastructure(cells, {"i1"})
        qwen = result["per_provider"]["Qwen"]
        self.assertEqual(qwen["b_only_pass"], 0)
        self.assertEqual(qwen["c_only_pass"], 1)
        # b = C-only, c = B-only for the (B, C) argument order.
        self.assertEqual(result["pooled"]["exact_p"], 1.0)


class BuildMechanismTests(unittest.TestCase):
    def _campaign(self, tmp: Path) -> Path:
        root = tmp / "campaign"
        cell = root / "DeepSeek__full-contract__i1__s1"
        cell.mkdir(parents=True, exist_ok=True)
        (cell / "result.json").write_text(json.dumps({
            "variant": "full-contract",
            "requested_model": "DeepSeek",
            "intent_id": "i1",
            "seed": 1,
            "generated": False,
            "error": "template exited 1",
            "all_gates_pass": False,
            "fidelity_pass": False,
            "method_guard_pass": False,
            "method_steps_pass": False,
            "output_tokens": 0,
        }))
        (cell / "cli.log").write_text(
            "Error: AI generation failed: HTTP 504 from http://proxy.example:38123/v1\n"
        )
        return root

    def _intents(self, tmp: Path) -> Path:
        path = tmp / "intents.json"
        path.write_text(json.dumps({"intents": [
            {"id": "i1", "vague": False},
            {"id": "v2", "vague": True},
        ]}))
        return path

    def test_build_mechanism_classifies_and_sanitizes(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            payload = mech.build_mechanism(
                self._campaign(tmp_path), self._intents(tmp_path)
            )
            encoded = json.dumps(payload, sort_keys=True)
            self.assertNotIn("proxy.example", encoded)
            self.assertNotIn("http://", encoded)
            self.assertNotIn("/Users/", encoded)
            self.assertNotIn(str(tmp_path), encoded)
            self.assertEqual(
                payload["totals"]["arm_c"]["causes"], {"transport_504": 1}
            )

    def test_build_mechanism_is_deterministic(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            first = mech.build_mechanism(
                self._campaign(tmp_path), self._intents(tmp_path)
            )
            second = mech.build_mechanism(
                self._campaign(tmp_path), self._intents(tmp_path)
            )
            self.assertEqual(
                json.dumps(first, sort_keys=True),
                json.dumps(second, sort_keys=True),
            )


if __name__ == "__main__":
    unittest.main()
