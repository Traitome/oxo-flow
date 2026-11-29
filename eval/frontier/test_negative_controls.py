"""Provider-free negative controls for the frontier judge (L3b of #1445).

Every fixture under `negative_controls/` is a hand-written workflow that
passes the three static gates but is scientifically wrong (or, for the
controls, methodologically correct / a legitimate alternative). The expected
verdicts pin the cumulative judge layers:

    (a) gates only
    (b) gates + named-tool fidelity
    (c) gates + fidelity + method guard   <- primary outcome for v2

No AI/provider call is made. The committed `gate_evidence.json` records the
three-gate exits; when an engine binary is available the gate step is
re-run and compared, so stale evidence fails instead of aging silently.
"""

import hashlib
import json
import shutil
import tempfile
import unittest
from pathlib import Path

import run_eval

HERE = Path(__file__).resolve().parent
NEG = HERE / "negative_controls"
MANIFEST = NEG / "negative_controls.json"
EVIDENCE = NEG / "gate_evidence.json"
V2 = HERE / "intents-v2.json"
PRE_REGISTRATION_V2 = (
    HERE / "GOVERNED_CAMPAIGN_PRE_REGISTRATION_INTENTS_V2_2026-11-29.md"
)

GATES = ("validate", "dry-run", "lint")
COMPARED = (
    "gates_only_pass",
    "fidelity_pass",
    "method_guard_pass",
    "success",
    "missing_required_tools",
    "method_forbidden",
)


def _load(path):
    return json.loads(path.read_text())


def _intents():
    return {row["id"]: row for row in _load(V2)["intents"]}


def _evidence_gates(name):
    """Gate dict in the harness shape, from the committed evidence."""
    recorded = _load(EVIDENCE)["fixtures"][name]
    return {
        gate: {"exit": entry["exit"], "pass": entry["pass"]}
        for gate, entry in recorded.items()
    }


def _binary():
    try:
        return run_eval.find_binary()
    except SystemExit:
        return None


class CorpusShapeTests(unittest.TestCase):
    def setUp(self):
        self.manifest = _load(MANIFEST)
        self.evidence = _load(EVIDENCE)
        self.intents = _intents()

    def test_every_control_has_a_fixture_and_gate_evidence(self):
        files = sorted(path.name for path in NEG.glob("*.oxoflow"))
        declared = sorted(control["file"] for control in self.manifest["controls"])
        self.assertEqual(files, declared)
        self.assertEqual(sorted(self.evidence["fixtures"]), declared)
        self.assertTrue(self.evidence["recorded_with"]["engine_version"])
        self.assertTrue(
            self.evidence["recorded_with"]["binary_sha256"].startswith("sha256:")
        )

    def test_controls_target_real_v2_specified_intents(self):
        for control in self.manifest["controls"]:
            intent = self.intents.get(control["intent_id"])
            self.assertIsNotNone(intent, control["intent_id"])
            self.assertFalse(intent.get("vague"), control["intent_id"])

    def test_every_fixture_passes_the_three_gates_in_the_recorded_evidence(self):
        # The corpus is only meaningful if the gates accept every fixture;
        # a gate failure would make the control test a gate test instead.
        for name, gates in self.evidence["fixtures"].items():
            self.assertEqual(sorted(gates), sorted(GATES), name)
            for gate, entry in gates.items():
                self.assertEqual(entry["exit"], 0, f"{name}: {gate}")
                self.assertTrue(entry["pass"], f"{name}: {gate}")


class JudgeVerdictTests(unittest.TestCase):
    def setUp(self):
        self.manifest = _load(MANIFEST)
        self.intents = _intents()

    def test_every_expected_verdict_matches_the_shared_judge(self):
        for control in self.manifest["controls"]:
            name = control["file"]
            text = (NEG / name).read_text()
            judgment = run_eval.judge_workflow(
                text, self.intents[control["intent_id"]], _evidence_gates(name)
            )
            for key in COMPARED:
                self.assertEqual(
                    judgment[key], control["expected"][key],
                    f"{name}: {key} (expected {control['expected'][key]}, "
                    f"got {judgment[key]})",
                )

    def test_wgbs_counterexample_passes_gates_and_fidelity_but_not_the_guard(self):
        # The central L3b assertion: the v1 judge (gates + fidelity) certifies
        # the scientifically invalid BWA->Bismark workflow; the v2 guard does
        # not. If this ever flips, either the guard is gone or the fixture
        # stopped representing the audit's counterexample.
        control = next(
            c for c in self.manifest["controls"]
            if c["file"] == "wgbs_bwa_bismark.oxoflow"
        )
        text = (NEG / control["file"]).read_text()
        intent = self.intents["wgbs-bismark"]
        judgment = run_eval.judge_workflow(
            text, intent, _evidence_gates(control["file"])
        )
        self.assertTrue(judgment["gates_only_pass"])
        self.assertTrue(judgment["gates_fidelity_pass"])
        self.assertFalse(judgment["method_guard_pass"])
        self.assertFalse(judgment["success"])
        self.assertEqual(judgment["method_forbidden"], ["bwa"])
        self.assertEqual(intent["forbids"], ["bwa"])

    def test_wrong_aligner_is_caught_by_fidelity_not_by_the_guard(self):
        text = (NEG / "rnaseq_bowtie2.oxoflow").read_text()
        intent = self.intents["rnaseq-star"]
        judgment = run_eval.judge_workflow(
            text, intent, _evidence_gates("rnaseq_bowtie2.oxoflow")
        )
        self.assertTrue(judgment["gates_only_pass"])
        self.assertFalse(judgment["gates_fidelity_pass"])
        self.assertEqual(judgment["missing_required_tools"], ["star"])
        # rnaseq-star declares no forbidden method: the guard is not a
        # general "wrong tool" detector and must not pretend to be one.
        self.assertEqual(intent.get("forbids", []), [])
        self.assertTrue(judgment["method_guard_pass"])

    def test_shell_only_skeleton_passes_every_layer_residual_blind_spot(self):
        # Deliberate: text-presence judging cannot tell an executed tool from
        # a placeholder that names it. The expected PASS documents the limit.
        text = (NEG / "shell_only_skeleton.oxoflow").read_text()
        intent = self.intents["qc-fastqc"]
        judgment = run_eval.judge_workflow(
            text, intent, _evidence_gates("shell_only_skeleton.oxoflow")
        )
        # The tool is only echoed, never invoked on its own line.
        for line in text.splitlines():
            self.assertFalse(line.strip().startswith("fastqc"), line)
        self.assertIn("echo", text)
        self.assertTrue(judgment["success"])
        self.assertEqual(judgment["method_forbidden"], [])

    def test_correct_wgbs_control_passes_the_method_guard(self):
        text = (NEG / "wgbs_bismark_correct.oxoflow").read_text()
        judgment = run_eval.judge_workflow(
            text, self.intents["wgbs-bismark"],
            _evidence_gates("wgbs_bismark_correct.oxoflow"),
        )
        self.assertTrue(judgment["method_guard_pass"])
        self.assertTrue(judgment["success"])
        self.assertEqual(judgment["method_forbidden"], [])

    def test_legitimate_alternative_is_not_over_constrained_by_the_guard(self):
        text = (NEG / "wgbs_bwameth_methyldackel.oxoflow").read_text()
        # The control carries the real conda package spelling and the
        # executable spelling; neither is the BWA aligner.
        self.assertIn("bwa-meth", text)
        self.assertIn("bwameth.py", text)
        self.assertEqual(
            run_eval.forbidden_methods_present(text, ["bwa"]), []
        )
        judgment = run_eval.judge_workflow(
            text, self.intents["wgbs-bismark"],
            _evidence_gates("wgbs_bwameth_methyldackel.oxoflow"),
        )
        # Fidelity still rejects it (it is not the requested tool chain),
        # but the guard must not be the reason.
        self.assertTrue(judgment["method_guard_pass"])
        self.assertFalse(judgment["fidelity_pass"])


class CorpusIntegrityTests(unittest.TestCase):
    """The corpus oracle pins the fixtures; the note pins the oracle.

    Pinning only this test file would let a coordinated fixture + oracle
    edit keep the pinned test hash unchanged. The chain is therefore:
    pre-registration note -> negative_controls.json (oracle + hashes) ->
    fixtures + gate_evidence.json.
    """

    def test_every_corpus_file_matches_the_manifest_pinned_hashes(self):
        manifest = _load(MANIFEST)
        pinned = manifest.get("corpus_sha256")
        self.assertIsInstance(pinned, dict)
        on_disk = {path.name for path in NEG.glob("*.oxoflow")}
        on_disk.add(EVIDENCE.name)
        self.assertEqual(set(pinned), on_disk)
        for name, digest in pinned.items():
            actual = hashlib.sha256((NEG / name).read_bytes()).hexdigest()
            self.assertEqual(actual, digest, name)

    def test_manifest_hash_is_pinned_in_the_pre_registration(self):
        digest = hashlib.sha256(MANIFEST.read_bytes()).hexdigest()
        note = PRE_REGISTRATION_V2.read_text()
        self.assertIn(digest, note)
        self.assertIn("negative_controls.json", note)


class GateRerunTests(unittest.TestCase):
    """The committed gate evidence must match the current engine."""

    def test_gates_still_pass_for_every_fixture_when_a_binary_is_available(self):
        binary = _binary()
        if binary is None:
            self.skipTest("no engine binary available; gate re-run skipped")
        evidence = _load(EVIDENCE)["fixtures"]
        with tempfile.TemporaryDirectory() as tmp:
            for name in sorted(evidence):
                run_dir = Path(tmp) / Path(name).stem
                run_dir.mkdir()
                shutil.copy2(NEG / name, run_dir / "workflow.oxoflow")
                gates = run_eval.run_gates(
                    binary, run_dir / "workflow.oxoflow", run_dir
                )
                for gate in GATES:
                    self.assertEqual(
                        gates[gate]["exit"], evidence[name][gate]["exit"],
                        f"{name}: {gate} exit drift (committed "
                        f"{evidence[name][gate]['exit']}, now {gates[gate]['exit']})",
                    )
                    self.assertTrue(gates[gate]["pass"], f"{name}: {gate}")


if __name__ == "__main__":
    unittest.main()
