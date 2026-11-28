#!/usr/bin/env python3
"""Unit tests for the #1445 L2a subtle-difference positive control.

Runs under `make eval-tests` (stdlib unittest discovery). The analyzer is
loaded by path because its filename is a script, not an importable module.

The synthetic arms cover: the expected detected outcome, an honest
no-difference outcome, an unexpected companion difference (control
inconsistent), a recorded-vs-independent hash mismatch, a non-native arm,
and sanitization of absolute paths and hostnames. The real committed
evidence is also re-analyzed when present.
"""

import contextlib
import hashlib
import importlib.util
import io
import json
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
ANALYZE_PATH = REPO / "scripts/cross-arch-provenance-subtle-control-analyze.py"
MANIFEST_PATH = REPO / "scripts/cross-arch-provenance-subtle-control-corpus.json"
EVIDENCE = REPO / "docs/superpowers/audits/data/crossarch-subtle-control-2026-11-29"

_spec = importlib.util.spec_from_file_location("subtle_control_analyze", ANALYZE_PATH)
analyze = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(analyze)

STEM = "crossarch-subtle-control"


def sha(text):
    return hashlib.sha256(text.encode()).hexdigest()


def make_arm(
    root,
    name,
    arch,
    platform,
    hashes,
    hostname="test-host",
    engine_dirty=0,
    container_arch=None,
):
    arm_dir = root / name
    arm_dir.mkdir()
    arm_dir.joinpath("identity.txt").write_text(
        "hostname:        %s\n"
        "host-uname:      Linux %s 6.8.0 test\n"
        "host-arch:       %s\n"
        "nproc:           4\n"
        "cpu-model:       Test CPU\n"
        "os-release:      Linux\n"
        "kernel:          6.8.0\n"
        "docker-version:  Docker version 29.7.2\n"
        "docker-server:   29.7.2 %s Linux\n"
        "oxo-flow:        oxo-flow 0.32.0\n"
        "binary-sha256:   %s\n"
        "engine-commit:   %s\n"
        "engine-dirty:    %d\n"
        "platform:        %s\n"
        "passthru:        DOCKER_DEFAULT_PLATFORM\n"
        "date-utc:        2026-11-29T00:00:00Z\n"
        % (hostname, hostname, arch, arch, "b" * 64, "c" * 40, engine_dirty, platform),
        encoding="utf-8",
    )
    manifest = json.loads(MANIFEST_PATH.read_text(encoding="utf-8"))
    image = manifest["image"]
    arm_dir.joinpath("container.txt").write_text(
        "image-src:            %s\n"
        "manifest-list-digest: %s\n"
        "staged-tag:           %s\n"
        "platform:             %s\n"
        "image-id:             sha256:%s\n"
        "image-arch:           %s\n"
        "container-arch:       %s\n"
        % (
            image["ref"],
            image["manifest_list_digest"],
            image["staged_tag"],
            platform,
            "d" * 64,
            "arm64" if (container_arch or arch) == "aarch64" else "amd64",
            container_arch or arch,
        ),
        encoding="utf-8",
    )
    workflow = REPO / "scripts" / "cross-arch-provenance-subtle-control.oxoflow"
    checkpoint = {
        "checksums": {a.split("/", 1)[1]: "sha256:" + h for a, h in hashes.items()},
        "workflow_path": str(workflow),
        "workflow_content_hash": "sha256:" + sha(workflow.read_text(encoding="utf-8")),
        "workflow_git_dirty": False,
        "workdir": str(arm_dir / "work" / STEM),
        "completed_rules": ["probe"],
        "failed_rules": [],
    }
    arm_dir.joinpath("%s.checkpoint.json" % STEM).write_text(
        json.dumps(checkpoint, indent=2), encoding="utf-8"
    )
    arm_dir.joinpath("%s.verify.json" % STEM).write_text(
        json.dumps(
            {
                "verify": {
                    "mismatched": 0,
                    "missing": 0,
                    "entries": [
                        {"file": artifact, "status": "matched"}
                        for artifact in sorted(hashes)
                    ],
                }
            }
        ),
        encoding="utf-8",
    )
    arm_dir.joinpath("%s.artifacts.sha256" % STEM).write_text(
        "".join("%s  %s\n" % (h, a) for a, h in sorted(hashes.items())),
        encoding="utf-8",
    )
    arm_dir.joinpath("%s.rows.tsv" % STEM).write_text(
        "file\tstatus\n", encoding="utf-8"
    )
    work = arm_dir / "work" / STEM
    work.mkdir(parents=True)
    for artifact in hashes:
        work.joinpath(Path(artifact).name).write_text(
            "value %s\n" % hashes[artifact], encoding="utf-8"
        )
    return arm_dir


def expected_hashes(differ):
    manifest = json.loads(MANIFEST_PATH.read_text(encoding="utf-8"))
    hashes = {a: sha("common-" + a) for a in manifest["artifacts"]}
    if differ:
        for artifact, expectation in manifest["artifacts"].items():
            if expectation == "expected-differ":
                hashes[artifact] = sha("different-" + artifact)
    return hashes


class SubtleControlTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        self.manifest = json.loads(MANIFEST_PATH.read_text(encoding="utf-8"))

    def tearDown(self):
        self.tmp.cleanup()

    def load_pair(self, arm_a_hashes, arm_b_hashes, **kwargs):
        arm_a_dir = make_arm(
            self.root, "arm-a", "aarch64", "linux/arm64", arm_a_hashes,
            hostname="host-a", **kwargs
        )
        arm_b_dir = make_arm(
            self.root, "arm-b", "x86_64", "linux/amd64", arm_b_hashes,
            hostname="host-b", **kwargs
        )
        arm_a = analyze.load_arm(arm_a_dir, STEM, self.manifest, "arm_a")
        arm_b = analyze.load_arm(arm_b_dir, STEM, self.manifest, "arm_b")
        return arm_a, arm_b

    def build(self, arm_a, arm_b, repeat_a=None, repeat_b=None):
        return analyze.build_results(
            self.manifest,
            MANIFEST_PATH,
            arm_a,
            arm_b,
            repeat_a,
            repeat_b,
            REPO,
            None,
        )

    def test_expected_differ_artifacts_are_detected(self):
        arm_a, arm_b = self.load_pair(expected_hashes(False), expected_hashes(True))
        results, diff = self.build(arm_a, arm_b)
        self.assertEqual(
            results["outcome"]["result_label"], "subtle-difference-detected"
        )
        self.assertTrue(results["outcome"]["subtle_difference_detected"])
        self.assertTrue(
            results["outcome"]["all_expected_differing_artifacts_differ"]
        )
        self.assertTrue(
            results["outcome"]["expected_identical_companion_identical"]
        )
        self.assertEqual(results["outcome"]["unexpected_artifacts"], [])
        self.assertIn("cbrt_values.txt", diff)
        self.assertEqual(
            results["repeat_consistency"],
            {
                "arm_a_identical_to_run1": False,
                "arm_b_identical_to_run1": False,
                "arm_a_repeat_sha256": None,
                "arm_b_repeat_sha256": None,
            },
        )

    def test_repeat_hashes_are_recorded(self):
        arm_a, arm_b = self.load_pair(expected_hashes(False), expected_hashes(True))
        repeat_a_dir = make_arm(
            self.root, "repeat-a", "aarch64", "linux/arm64", expected_hashes(False)
        )
        repeat_b_dir = make_arm(
            self.root, "repeat-b", "x86_64", "linux/amd64", expected_hashes(True)
        )
        repeat_a = analyze.load_arm(repeat_a_dir, STEM, self.manifest, "arm_a_repeat")
        repeat_b = analyze.load_arm(repeat_b_dir, STEM, self.manifest, "arm_b_repeat")
        results, _ = self.build(arm_a, arm_b, repeat_a=repeat_a, repeat_b=repeat_b)
        self.assertTrue(results["repeat_consistency"]["arm_a_identical_to_run1"])
        self.assertTrue(results["repeat_consistency"]["arm_b_identical_to_run1"])
        for side, repeat in (("a", repeat_a), ("b", repeat_b)):
            self.assertEqual(
                results["repeat_consistency"]["arm_%s_repeat_sha256" % side],
                {
                    artifact: repeat["artifacts"][artifact]
                    for artifact in sorted(self.manifest["artifacts"])
                },
            )

    def test_invalid_evidence_exits_with_code_2(self):
        with contextlib.redirect_stderr(io.StringIO()):
            with self.assertRaises(analyze.InvalidEvidence) as context:
                raise analyze.InvalidEvidence("synthetic")
        self.assertEqual(context.exception.code, 2)

    def test_missing_evidence_directory_exits_2(self):
        with contextlib.redirect_stderr(io.StringIO()):
            with self.assertRaises(analyze.InvalidEvidence) as context:
                analyze.load_arm(
                    self.root / "missing", STEM, self.manifest, "arm_a"
                )
        self.assertEqual(context.exception.code, 2)

    def test_no_difference_is_an_honest_result_with_limitations(self):
        hashes = expected_hashes(False)
        arm_a, arm_b = self.load_pair(hashes, hashes)
        results, _ = self.build(arm_a, arm_b)
        self.assertEqual(
            results["outcome"]["result_label"], "no-subtle-difference-detected"
        )
        self.assertFalse(results["outcome"]["subtle_difference_detected"])
        self.assertTrue(results["limitations"])

    def test_unexpected_companion_difference_is_control_inconsistent(self):
        arm_a_hashes = expected_hashes(False)
        arm_b_hashes = dict(arm_a_hashes)
        arm_b_hashes["crossarch-subtle-control/integer_stable.txt"] = sha(
            "changed-companion"
        )
        arm_a, arm_b = self.load_pair(arm_a_hashes, arm_b_hashes)
        results, _ = self.build(arm_a, arm_b)
        self.assertEqual(results["outcome"]["result_label"], "control-inconsistent")
        self.assertIn(
            "crossarch-subtle-control/integer_stable.txt",
            results["outcome"]["unexpected_artifacts"],
        )

    def test_recorded_vs_independent_mismatch_fails_closed(self):
        hashes = expected_hashes(True)
        arm_dir = make_arm(self.root, "arm-a", "aarch64", "linux/arm64", hashes)
        artifacts_path = arm_dir / ("%s.artifacts.sha256" % STEM)
        artifacts_path.write_text(
            "0" * 64 + "  crossarch-subtle-control/libm_table.txt\n", encoding="utf-8"
        )
        with self.assertRaises(analyze.InvalidEvidence):
            analyze.load_arm(arm_dir, STEM, self.manifest, "arm_a")

    def test_non_native_arm_fails_closed(self):
        hashes = expected_hashes(True)
        arm_dir = make_arm(
            self.root,
            "arm-a",
            "x86_64",
            "linux/arm64",
            hashes,
            container_arch="aarch64",
        )
        with self.assertRaises(analyze.InvalidEvidence):
            analyze.load_arm(arm_dir, STEM, self.manifest, "arm_a")

    def test_repeat_mismatch_fails_closed(self):
        arm_a, arm_b = self.load_pair(expected_hashes(False), expected_hashes(True))
        repeat_hashes = expected_hashes(False)
        repeat_hashes["crossarch-subtle-control/cbrt_values.txt"] = sha("repeat")
        repeat_dir = make_arm(
            self.root, "repeat-a", "aarch64", "linux/arm64", repeat_hashes
        )
        repeat_a = analyze.load_arm(repeat_dir, STEM, self.manifest, "arm_a_repeat")
        with self.assertRaises(analyze.InvalidEvidence):
            self.build(arm_a, arm_b, repeat_a=repeat_a)

    def test_sanitizer_removes_absolute_paths_and_hostnames(self):
        arm_a, _ = self.load_pair(expected_hashes(False), expected_hashes(True))
        evidence = self.root / "evidence"
        analyze.write_sanitized_evidence(
            arm_a, evidence, "arm-a-aarch64", STEM, REPO, None
        )
        for path in (evidence / "arm-a-aarch64").rglob("*"):
            if path.is_file():
                text = path.read_text(encoding="utf-8")
                self.assertNotIn("/Users/", text, str(path))
                self.assertNotIn("host-a", text, str(path))
        checkpoint = (
            evidence / "arm-a-aarch64" / (STEM + ".checkpoint.sanitized.json")
        ).read_text(encoding="utf-8")
        self.assertIn("<REPO_ROOT>", checkpoint)
        self.assertIn("<WORK_DIR>", checkpoint)

    def test_harness_script_hash_is_recorded_repo_relative(self):
        arm_a, arm_b = self.load_pair(expected_hashes(False), expected_hashes(True))
        results, _ = analyze.build_results(
            self.manifest,
            MANIFEST_PATH,
            arm_a,
            arm_b,
            None,
            None,
            REPO,
            None,
            harness_path=REPO / "scripts" / "cross-arch-provenance-arm.sh",
        )
        self.assertEqual(
            results["harness_script"], "scripts/cross-arch-provenance-arm.sh"
        )
        self.assertEqual(
            results["harness_script_sha256"],
            hashlib.sha256(
                (REPO / "scripts" / "cross-arch-provenance-arm.sh").read_bytes()
            ).hexdigest(),
        )

    def test_committed_evidence_reanalyzes_to_the_same_outcome(self):
        results_path = EVIDENCE / "subtle-control-results.json"
        if not results_path.exists():
            self.skipTest("committed control evidence not present")
        committed = json.loads(results_path.read_text(encoding="utf-8"))
        arm_a = analyze.load_arm(
            EVIDENCE / ("arm-a-%s" % committed["arms"]["arm_a"]["host_arch"]),
            STEM,
            self.manifest,
            "arm_a",
        )
        arm_b = analyze.load_arm(
            EVIDENCE / ("arm-b-%s" % committed["arms"]["arm_b"]["host_arch"]),
            STEM,
            self.manifest,
            "arm_b",
        )
        repeat_a_dir = EVIDENCE / (
            "arm-a-%s-repeat" % committed["arms"]["arm_a"]["host_arch"]
        )
        repeat_b_dir = EVIDENCE / (
            "arm-b-%s-repeat" % committed["arms"]["arm_b"]["host_arch"]
        )
        repeat_a = (
            analyze.load_arm(repeat_a_dir, STEM, self.manifest, "arm_a_repeat")
            if repeat_a_dir.exists()
            else None
        )
        repeat_b = (
            analyze.load_arm(repeat_b_dir, STEM, self.manifest, "arm_b_repeat")
            if repeat_b_dir.exists()
            else None
        )
        results, _ = self.build(
            arm_a, arm_b, repeat_a=repeat_a, repeat_b=repeat_b
        )
        self.assertEqual(
            results["outcome"]["result_label"], committed["outcome"]["result_label"]
        )
        self.assertEqual(
            [row["arm_a_sha256"] for row in results["artifacts"]],
            [row["arm_a_sha256"] for row in committed["artifacts"]],
        )
        self.assertEqual(
            [row["arm_b_sha256"] for row in results["artifacts"]],
            [row["arm_b_sha256"] for row in committed["artifacts"]],
        )
        self.assertEqual(
            results["repeat_consistency"], committed["repeat_consistency"]
        )
        # The repeat hashes are committed and independently recomputed here,
        # so "repeats reproduce run 1" does not rest on a runtime boolean.
        for side in ("a", "b"):
            repeat_hashes = committed["repeat_consistency"][
                "arm_%s_repeat_sha256" % side
            ]
            self.assertIsNotNone(repeat_hashes)
            for row in committed["artifacts"]:
                self.assertEqual(
                    repeat_hashes[row["artifact"]],
                    row["arm_%s_sha256" % side],
                )


if __name__ == "__main__":
    unittest.main()
