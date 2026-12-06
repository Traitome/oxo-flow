"""Curated contract controls for the engine outcome surface (OPT-13, #1520).

The frontier judge layers (a)-(d) are text proxies over a generated
artifact; the v3 campaign measured their redundancy
(`docs/guide/src/reference/ai-eval.md`, "Cumulative judge layers"). The
outcome the product actually guarantees is narrower and deterministic: a
workflow **parses**, passes `validate` (structure plus the blocking BioType
TYPE-* check), and clears plan-time admission (E005 undefined
`{config.*}` references, E024 engine-reserved placeholders). This corpus
pins exactly that contract with one known-good fixture and one known-bad
fixture per concrete failure class:

    known-good      -> validate exit 0, dry-run exit 0
    syntax          -> validate reports PARSE
    types violation -> validate reports TYPE-001 (the blocking check the
                       Arm C contract-feedback closure feeds back)
    plan admission  -> validate reports E005 (the plan gate rejects the
                       workflow before the DAG builds)

`contract_controls.json` records the committed verdicts (`recorded_with` a
real engine binary). The separation test re-runs both surfaces when an
engine binary is available and fails on drift; without a binary the static
corpus tests still run and the dynamic half skips, mirroring
`test_negative_controls.py`. No AI/provider call is ever made.

The fixtures mirror the shapes used by the engine's own unit tests for the
shared contract-feedback closure (`contract_feedback_errors` in
`crates/oxo-flow-cli/src/commands/ai_template.rs`): the TYPE-001 fixture is
the canonical producer/consumer SAM-vs-BAM violation, and the plan fixture
is the undefined `{config.<key>}` class the plan-time gate hard-fails.
"""

import hashlib
import json
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

import run_eval

HERE = Path(__file__).resolve().parent
CONTROLS = HERE / "contract_controls"
MANIFEST = CONTROLS / "contract_controls.json"

GATE_TIMEOUT = 120
CLASSES = ("syntax", "types", "plan-admission")


def _load(path):
    return json.loads(path.read_text())


def _binary():
    try:
        return run_eval.find_binary()
    except SystemExit:
        return None


def _run_surface(binary, surface, wf, run_dir):
    """Run one engine surface on `wf` (addressed by basename, cwd=run_dir).

    Same convention as run_eval.run_gates. Returns (exit, codes); codes are
    the machine-readable error codes from the validate --json payload
    (empty when the surface is dry-run or the payload is not JSON).
    """
    proc = subprocess.run(
        [binary, surface, "--json", wf.name],
        cwd=run_dir, timeout=GATE_TIMEOUT, capture_output=True, text=True,
    )
    codes = []
    if surface == "validate":
        try:
            payload = json.loads(proc.stdout)
            codes = [entry.get("code") for entry in payload.get("errors", [])]
        except json.JSONDecodeError:
            codes = []
    return proc.returncode, codes


class CorpusShapeTests(unittest.TestCase):
    """Static corpus integrity (no engine binary required)."""

    def setUp(self):
        self.manifest = _load(MANIFEST)

    def test_every_control_has_exactly_one_fixture_file(self):
        files = sorted(path.name for path in CONTROLS.glob("*.oxoflow"))
        declared = sorted(control["file"] for control in self.manifest["controls"])
        self.assertEqual(files, declared)

    def test_known_good_and_every_failure_class_are_covered_once(self):
        classes = [control["class"] for control in self.manifest["controls"]]
        self.assertEqual(classes.count("known-good"), 1)
        for klass in CLASSES:
            self.assertEqual(classes.count(klass), 1, klass)

    def test_every_failure_class_declares_a_distinct_validate_code(self):
        codes = {
            control["class"]: control["expected"]["validate"]["codes"]
            for control in self.manifest["controls"]
            if control["class"] != "known-good"
        }
        self.assertEqual(set(codes), set(CLASSES))
        flat = [c for code_list in codes.values() for c in code_list]
        self.assertEqual(len(flat), len(set(flat)),
                         "each failure class must carry its own code")
        for klass, code_list in codes.items():
            self.assertTrue(code_list, klass)
            self.assertNotIn(None, code_list, klass)

    def test_known_good_passes_both_surfaces_in_the_committed_evidence(self):
        control = next(
            c for c in self.manifest["controls"] if c["class"] == "known-good"
        )
        self.assertEqual(control["expected"]["validate"]["exit"], 0)
        self.assertEqual(control["expected"]["validate"]["codes"], [])
        self.assertEqual(control["expected"]["dry-run"]["exit"], 0)

    def test_fixture_bytes_match_the_pinned_hashes(self):
        pinned = self.manifest["corpus_sha256"]
        on_disk = {path.name for path in CONTROLS.glob("*.oxoflow")}
        self.assertEqual(set(pinned), on_disk)
        for name, digest in pinned.items():
            actual = hashlib.sha256((CONTROLS / name).read_bytes()).hexdigest()
            self.assertEqual(actual, digest, name)

    def test_recorded_with_names_a_real_engine(self):
        recorded = self.manifest["recorded_with"]
        self.assertTrue(recorded["engine_version"])
        self.assertTrue(recorded["binary_sha256"].startswith("sha256:"))
        self.assertTrue(recorded["git_sha"])


class ContractSeparationTests(unittest.TestCase):
    """The judge separates known-good from known-bad controls.

    Binary-gated: skipped when no engine binary resolves (fresh checkouts,
    provider-free environments). With a binary this is the OPT-13
    acceptance assertion — good passes both surfaces, every bad control
    fails `validate` with ITS class code, and every verdict matches the
    committed evidence.
    """

    def setUp(self):
        self.manifest = _load(MANIFEST)

    def test_good_passes_and_every_bad_control_fails_with_its_own_code(self):
        binary = _binary()
        if binary is None:
            self.skipTest("no engine binary available; contract re-run skipped")
        with tempfile.TemporaryDirectory() as tmp:
            for control in self.manifest["controls"]:
                run_dir = Path(tmp) / Path(control["file"]).stem
                run_dir.mkdir()
                shutil.copy2(CONTROLS / control["file"], run_dir / "workflow.oxoflow")
                wf = run_dir / "workflow.oxoflow"
                v_exit, v_codes = _run_surface(binary, "validate", wf, run_dir)
                d_exit, _ = _run_surface(binary, "dry-run", wf, run_dir)
                expected = control["expected"]
                self.assertEqual(
                    (v_exit, v_codes), (expected["validate"]["exit"],
                                        expected["validate"]["codes"]),
                    f"{control['file']}: validate drifted from the committed "
                    f"evidence (expected exit {expected['validate']['exit']} "
                    f"codes {expected['validate']['codes']}, "
                    f"got exit {v_exit} codes {v_codes})",
                )
                self.assertEqual(
                    d_exit, expected["dry-run"]["exit"],
                    f"{control['file']}: dry-run drifted from the committed "
                    f"evidence",
                )
                if control["class"] == "known-good":
                    self.assertEqual(v_exit, 0)
                    self.assertEqual(d_exit, 0)
                else:
                    self.assertEqual(v_exit, 1, control["file"])
                    self.assertEqual(d_exit, 1, control["file"])
                    self.assertIn(
                        expected["validate"]["codes"][0], v_codes,
                        f"{control['file']} must fail with its own class code",
                    )

    def test_separation_holds_end_to_end(self):
        # The one-line acceptance statement: with the committed evidence as
        # the oracle, no known-bad control is accepted and the known-good
        # control is not rejected.
        binary = _binary()
        if binary is None:
            self.skipTest("no engine binary available; contract re-run skipped")
        with tempfile.TemporaryDirectory() as tmp:
            for control in self.manifest["controls"]:
                run_dir = Path(tmp) / Path(control["file"]).stem
                run_dir.mkdir()
                shutil.copy2(CONTROLS / control["file"], run_dir / "workflow.oxoflow")
                v_exit, _ = _run_surface(
                    binary, "validate", run_dir / "workflow.oxoflow", run_dir
                )
                if control["class"] == "known-good":
                    self.assertEqual(v_exit, 0)
                else:
                    self.assertEqual(v_exit, 1)


if __name__ == "__main__":
    unittest.main()
