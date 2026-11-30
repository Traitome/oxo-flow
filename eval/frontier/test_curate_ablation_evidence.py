#!/usr/bin/env python3
"""Tests for the v2 ablation-evidence curator (deterministic, leak-free)."""

from __future__ import annotations

import hashlib
import json
import tempfile
import unittest
from pathlib import Path
from unittest import mock

import curate_ablation_evidence as curator

ROOT = Path(__file__).resolve().parents[2]


class CurateAblationEvidenceTest(unittest.TestCase):
    def _cell(self, results: Path, variant: str, intent: str, seed: int,
              *, toggle: bool) -> tuple[Path, Path]:
        cell = results / f"DeepSeek__{variant}__{intent}__s{seed}"
        cell.mkdir(parents=True)
        workflow = cell / "workflow.oxoflow"
        workflow.write_text(f"[workflow]\nname = \"{intent}\"\n")
        argv = [
            str(ROOT / "target/debug/oxo-flow"),
            "template",
            "--ai",
            intent,
            "-o",
            str(cell) + "/",
            "--no-color",
        ]
        if toggle:
            argv.append("--ai-contract-feedback")
        (cell / "argv.json").write_text(json.dumps({
            "argv": argv,
            "provider": "openai",
            "requested_model": "DeepSeek",
            "contract_feedback": toggle,
        }))
        return cell, workflow

    def _fixture(self, root: Path) -> Path:
        results = root / "results"
        _, full_workflow = self._cell(
            results, "full-contract", "intent-x", 1, toggle=True)
        _, syntax_workflow = self._cell(
            results, "syntax-only", "intent-x", 1, toggle=False)
        # Deliberately reverse-sorted input order: the curator must sort.
        results_payload = {
            "binary": str(ROOT / "target/debug/oxo-flow"),
            "intents_file": "intents-v2.json",
            "intents_sha256": "sha256:" + "a" * 64,
            "harness_sha256": "sha256:" + "b" * 64,
            "binary_sha256": "sha256:" + "c" * 64,
            "runs": [
                {
                    "variant": "unconstrained",
                    "intent_id": "intent-y",
                    "seed": 2,
                    "tier": "hard",
                    "domain": "variant",
                    "vague": False,
                    "generated": False,
                    "success": False,
                    "all_gates_pass": False,
                    "fidelity_pass": False,
                    "method_guard_pass": None,
                    "gates": {"validate": {"exit": 1, "pass": False}},
                    "input_tokens": 0,
                    "output_tokens": 0,
                    "est_cost_usd": 0.0,
                    "wall_s": 5.0,
                    "error": "Remote end closed connection without response http://biotree.top:38123/x sk-deadbeefcafebabe",
                    "provider": "openai",
                    "requested_model": "DeepSeek",
                    "reported_model": None,
                    "protocol": "openai",
                    "generation_path": "direct",
                    "contract_feedback": None,
                    "profile": "compact",
                    "workflow_file": None,
                    "started_at": "2026-11-29T00:00:00+00:00",
                    "finished_at": "2026-11-29T00:00:05+00:00",
                },
                {
                    "variant": "syntax-only",
                    "intent_id": "intent-x",
                    "seed": 1,
                    "tier": "easy",
                    "domain": "qc",
                    "vague": False,
                    "generated": True,
                    "success": True,
                    "all_gates_pass": True,
                    "fidelity_pass": True,
                    "method_guard_pass": None,
                    "gates": {"validate": {"exit": 0, "pass": True}},
                    "input_tokens": 10,
                    "output_tokens": 20,
                    "est_cost_usd": 0.01,
                    "wall_s": 5.0,
                    "error": None,
                    "provider": "openai",
                    "requested_model": "DeepSeek",
                    "reported_model": "DeepSeek",
                    "protocol": "engine",
                    "generation_path": "engine",
                    "contract_feedback": False,
                    "profile": "compact",
                    "workflow_file": str(syntax_workflow),
                    "started_at": "2026-11-29T00:00:00+00:00",
                    "finished_at": "2026-11-29T00:00:05+00:00",
                },
                {
                    "variant": "full-contract",
                    "intent_id": "intent-x",
                    "seed": 1,
                    "tier": "easy",
                    "domain": "qc",
                    "vague": False,
                    "generated": True,
                    "success": True,
                    "all_gates_pass": True,
                    "fidelity_pass": True,
                    "method_guard_pass": None,
                    "gates": {"validate": {"exit": 0, "pass": True}},
                    "input_tokens": 30,
                    "output_tokens": 40,
                    "est_cost_usd": 0.02,
                    "wall_s": 6.0,
                    "error": None,
                    "provider": "openai",
                    "requested_model": "DeepSeek",
                    "reported_model": "DeepSeek",
                    "protocol": "engine",
                    "generation_path": "engine",
                    "contract_feedback": True,
                    "profile": "compact",
                    "workflow_file": str(full_workflow),
                    "started_at": "2026-11-29T00:00:00+00:00",
                    "finished_at": "2026-11-29T00:00:06+00:00",
                },
            ],
        }
        (results / "results.json").write_text(json.dumps(results_payload))
        return results

    def test_curation_is_deterministic_and_leak_free(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            results = self._fixture(root)
            out_json = root / "out" / "manifest.json"
            out_cells = root / "out" / "cells.json"
            runs, cells = curator.curate(results, out_json, out_cells)
            self.assertEqual((runs, cells), (3, 3))
            text = out_json.read_text() + out_cells.read_text()
            for marker in ("/Users/", "/home/", "biotree", "sk-", "api_key"):
                self.assertNotIn(marker, text)
            manifest = json.loads(out_json.read_text())
            self.assertEqual(manifest["binary"], "target/debug/oxo-flow")
            cell_rows = json.loads(out_cells.read_text())
            self.assertEqual(
                [row["variant"] for row in cell_rows],
                ["full-contract", "syntax-only", "unconstrained"],
            )
            full = cell_rows[0]
            self.assertTrue(full["layer_c"])
            self.assertTrue(full["contract_feedback"])
            self.assertIn("--ai-contract-feedback", full["argv"])
            self.assertEqual(
                full["workflow_sha256"],
                hashlib.sha256((results / "DeepSeek__full-contract__intent-x__s1"
                                / "workflow.oxoflow").read_bytes()).hexdigest(),
            )
            syntax = cell_rows[1]
            self.assertFalse(syntax["contract_feedback"])
            self.assertNotIn("--ai-contract-feedback", syntax["argv"])
            failed = cell_rows[2]
            self.assertFalse(failed["layer_c"])
            self.assertIsNone(failed["workflow_sha256"])
            self.assertIn("Remote end closed", failed["error"])
            self.assertNotIn("biotree", failed["error"])
            first = (out_json.read_bytes(), out_cells.read_bytes())
            curator.curate(results, out_json, out_cells)
            self.assertEqual(first, (out_json.read_bytes(), out_cells.read_bytes()))

    def test_assert_clean_rejects_an_unsanitized_payload(self) -> None:
        with self.assertRaises(SystemExit):
            curator._assert_clean({"x": "/Users/secret"}, "x")

    def test_curate_refuses_a_leak_if_sanitization_is_bypassed(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            results = self._fixture(root)
            with mock.patch.object(curator, "_sanitize_string", lambda value: value):
                with self.assertRaises(SystemExit):
                    curator.curate(results, root / "out" / "m.json",
                                   root / "out" / "c.json")


if __name__ == "__main__":
    unittest.main()
