#!/usr/bin/env python3
"""Unit tests for the criterion gate tooling (regression + negative controls).

Run: python3 -I -m unittest discover -s scripts/tests -p 'test_bench_*.py'
"""

from __future__ import annotations

import contextlib
import io
import json
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parent.parent
if str(SCRIPTS) not in sys.path:
    sys.path.insert(0, str(SCRIPTS))

import bench_env  # noqa: E402
import bench_inventory  # noqa: E402
import bench_regression  # noqa: E402


class InventoryTests(unittest.TestCase):
    def _crate(
        self,
        root: Path,
        package: str,
        cargo_targets: list[str],
        files: dict[str, str],
    ) -> None:
        crate_dir = root / "crates" / package
        bench_dir = crate_dir / "benches"
        bench_dir.mkdir(parents=True)
        blocks = "\n".join(
            f'[[bench]]\nname = "{name}"\nharness = false\n' for name in cargo_targets
        )
        (crate_dir / "Cargo.toml").write_text(
            f'[package]\nname = "{package}"\nversion = "0.0.0"\n\n{blocks}',
            encoding="utf-8",
        )
        for filename, source in files.items():
            (bench_dir / filename).write_text(source, encoding="utf-8")

    def _repo(
        self,
        cargo_targets: list[str],
        files: dict[str, str],
        package: str = "oxo-flow-core",
    ) -> Path:
        root = Path(self.tempdir.name)
        self._crate(root, package, cargo_targets, files)
        return root

    def setUp(self) -> None:
        self.tempdir = tempfile.TemporaryDirectory()
        self.addCleanup(self.tempdir.cleanup)

    def test_counts_functions_sites_and_literal_loop_expansion(self) -> None:
        alpha = """
        //! Benchmark: Alpha things.
        fn first(c: &mut Criterion) {
            c.bench_function("alpha/one", |b| b.iter(|| 1));
        }
        fn second(c: &mut Criterion) {
            c.bench_function("alpha/two", |b| b.iter(|| 2));
        }
        criterion_group!(benches, first, second);
        """
        beta = """
        //! Beta construction.
        fn build(c: &mut Criterion) {
            let mut group = c.benchmark_group("beta");
            for (name, value) in [("10", 1), ("20", 2), ("30", 3)] {
                group.bench_function(BenchmarkId::new("build", name), |b| {
                    b.iter(|| value)
                });
            }
            group.bench_function("beta/other", |b| b.iter(|| 0));
            group.finish();
        }
        criterion_group!(benches, build);
        """
        root = self._repo(
            ["alpha_bench", "beta_bench"],
            {"alpha_bench.rs": alpha, "beta_bench.rs": beta},
        )
        inventory = bench_inventory.collect_inventory(root)
        self.assertEqual([row.target for row in inventory.rows], ["alpha_bench", "beta_bench"])
        self.assertEqual([row.package for row in inventory.rows], ["oxo-flow-core"] * 2)
        self.assertEqual(inventory.rows[0].functions, 2)
        self.assertEqual(inventory.rows[0].sites, 2)
        self.assertEqual(inventory.rows[0].runtime_ids, 2)
        self.assertEqual(inventory.rows[0].scope, "Alpha things")
        self.assertEqual(inventory.rows[1].functions, 1)
        self.assertEqual(inventory.rows[1].sites, 2)
        self.assertEqual(inventory.rows[1].runtime_ids, 4)

    def test_unregistered_file_is_an_error(self) -> None:
        root = self._repo(
            ["alpha_bench"],
            {
                "alpha_bench.rs": "criterion_group!(benches, a);\nfn a() {}",
                "stray_bench.rs": "criterion_group!(benches, b);\nfn b() {}",
            },
        )
        with self.assertRaises(bench_inventory.InventoryError) as raised:
            bench_inventory.collect_inventory(root)
        self.assertIn("stray_bench.rs", str(raised.exception))

    def test_bench_target_without_harness_false_is_an_error(self) -> None:
        for index, extra in enumerate(("", "harness = true\n")):
            root = Path(self.tempdir.name) / f"case{index}"
            crate_dir = root / "crates" / "oxo-flow-core"
            bench_dir = crate_dir / "benches"
            bench_dir.mkdir(parents=True)
            (crate_dir / "Cargo.toml").write_text(
                f'[package]\nname = "oxo-flow-core"\n\n'
                f'[[bench]]\nname = "alpha_bench"\n{extra}',
                encoding="utf-8",
            )
            (bench_dir / "alpha_bench.rs").write_text(
                "criterion_group!(benches, a);\nfn a() {}", encoding="utf-8"
            )
            with self.assertRaises(bench_inventory.InventoryError) as raised:
                bench_inventory.collect_inventory(root)
            self.assertIn("harness = false", str(raised.exception))

    def test_missing_target_file_is_an_error(self) -> None:
        root = self._repo(["alpha_bench", "ghost_bench"], {"alpha_bench.rs": "criterion_group!(benches, a);\nfn a() {}"})
        with self.assertRaises(bench_inventory.InventoryError) as raised:
            bench_inventory.collect_inventory(root)
        self.assertIn("ghost_bench", str(raised.exception))

    def test_dynamic_loop_is_an_error(self) -> None:
        source = """
        fn a() {
            for name in some_list {
                c.bench_function(name, |b| b.iter(|| 1));
            }
        }
        criterion_group!(benches, a);
        """
        root = self._repo(["alpha_bench"], {"alpha_bench.rs": source})
        with self.assertRaises(bench_inventory.InventoryError) as raised:
            bench_inventory.collect_inventory(root)
        self.assertIn("cannot be derived", str(raised.exception))

    def test_list_targets_cli_prints_cargo_order(self) -> None:
        root = self._repo(
            ["alpha_bench", "beta_bench"],
            {
                "alpha_bench.rs": "criterion_group!(benches, a);\nfn a() {}",
                "beta_bench.rs": "criterion_group!(benches, b);\nfn b() {}",
            },
        )
        buffer = io.StringIO()
        with contextlib.redirect_stdout(buffer):
            code = bench_inventory.main(
                ["--list-targets", "--repo-root", str(root)]
            )
        self.assertEqual(code, 0)
        self.assertEqual(buffer.getvalue().split(), ["alpha_bench", "beta_bench"])

    def test_list_crates_cli_prints_bench_packages(self) -> None:
        root = Path(self.tempdir.name)
        self._crate(
            root,
            "oxo-flow-core",
            ["alpha_bench"],
            {"alpha_bench.rs": "criterion_group!(benches, a);\nfn a() {}"},
        )
        self._crate(
            root,
            "oxo-flow-web",
            ["beta_bench"],
            {"beta_bench.rs": "criterion_group!(benches, b);\nfn b() {}"},
        )
        buffer = io.StringIO()
        with contextlib.redirect_stdout(buffer):
            code = bench_inventory.main(["--list-crates", "--repo-root", str(root)])
        self.assertEqual(code, 0)
        self.assertEqual(
            buffer.getvalue().split(), ["oxo-flow-core", "oxo-flow-web"]
        )

    def test_second_crate_targets_are_inventoried(self) -> None:
        root = Path(self.tempdir.name)
        self._crate(
            root,
            "oxo-flow-core",
            ["alpha_bench"],
            {"alpha_bench.rs": "//! Alpha things.\ncriterion_group!(benches, a);\nfn a() {}"},
        )
        self._crate(
            root,
            "oxo-flow-web",
            ["beta_bench"],
            {"beta_bench.rs": "//! Beta things.\ncriterion_group!(benches, b);\nfn b() {}"},
        )
        inventory = bench_inventory.collect_inventory(root)
        self.assertEqual(
            [row.package for row in inventory.rows],
            ["oxo-flow-core", "oxo-flow-web"],
        )
        self.assertEqual([row.target for row in inventory.rows], ["alpha_bench", "beta_bench"])
        self.assertEqual(inventory.totals, (2, 2, 2, 0, 0))
        block = bench_inventory.render_block(inventory)
        self.assertIn("`oxo-flow-web` | `beta_bench.rs`", block)
        self.assertIn("2 bench crates", block)
        self.assertIn("2 binary targets", block)

    def test_unregistered_file_in_second_crate_is_an_error(self) -> None:
        root = Path(self.tempdir.name)
        self._crate(
            root,
            "oxo-flow-core",
            ["alpha_bench"],
            {"alpha_bench.rs": "criterion_group!(benches, a);\nfn a() {}"},
        )
        self._crate(
            root,
            "oxo-flow-web",
            ["beta_bench"],
            {
                "beta_bench.rs": "criterion_group!(benches, b);\nfn b() {}",
                "stray_bench.rs": "criterion_group!(benches, c);\nfn c() {}",
            },
        )
        with self.assertRaises(bench_inventory.InventoryError) as raised:
            bench_inventory.collect_inventory(root)
        self.assertIn("oxo-flow-web: benches/stray_bench.rs", str(raised.exception))

    def test_duplicate_target_names_across_crates_need_crate_filter(self) -> None:
        root = Path(self.tempdir.name)
        for package in ("oxo-flow-core", "oxo-flow-web"):
            self._crate(
                root,
                package,
                ["shared_bench"],
                {"shared_bench.rs": "criterion_group!(benches, a);\nfn a() {}"},
            )
        buffer = io.StringIO()
        with contextlib.redirect_stderr(buffer):
            code = bench_inventory.main(["--list-targets", "--repo-root", str(root)])
        self.assertEqual(code, 1)
        self.assertIn("--crate", buffer.getvalue())

        output = io.StringIO()
        with contextlib.redirect_stdout(output):
            code = bench_inventory.main(
                [
                    "--list-targets",
                    "--crate",
                    "oxo-flow-web",
                    "--repo-root",
                    str(root),
                ]
            )
        self.assertEqual(code, 0)
        self.assertEqual(output.getvalue().split(), ["shared_bench"])

    def test_unknown_crate_filter_is_an_error(self) -> None:
        root = self._repo(
            ["alpha_bench"],
            {"alpha_bench.rs": "criterion_group!(benches, a);\nfn a() {}"},
        )
        with contextlib.redirect_stderr(io.StringIO()):
            code = bench_inventory.main(
                [
                    "--list-targets",
                    "--crate",
                    "does-not-exist",
                    "--repo-root",
                    str(root),
                ]
            )
        self.assertEqual(code, 1)

    def test_check_detects_drift_and_write_regenerates(self) -> None:
        source = """
        //! Alpha things.
        fn a(c: &mut Criterion) { c.bench_function("alpha/one", |b| b.iter(|| 1)); }
        criterion_group!(benches, a);
        """
        root = self._repo(["alpha_bench"], {"alpha_bench.rs": source})
        doc = root / bench_inventory.DOC
        doc.write_text(
            "# Benchmarks\n\n"
            f"{bench_inventory.BEGIN_MARKER}\n"
            "stale inventory\n"
            f"{bench_inventory.END_MARKER}\n",
            encoding="utf-8",
        )
        diff = bench_inventory.check(root)
        self.assertIsNotNone(diff)
        self.assertIn("stale inventory", diff)
        with contextlib.redirect_stdout(io.StringIO()):
            bench_inventory.write(root)
        self.assertIsNone(bench_inventory.check(root))
        regenerated = doc.read_text(encoding="utf-8")
        self.assertIn("1 binary targets", regenerated)
        self.assertIn("Alpha things", regenerated)


class RegressionTests(unittest.TestCase):
    def setUp(self) -> None:
        self.tempdir = tempfile.TemporaryDirectory()
        self.addCleanup(self.tempdir.cleanup)
        self.root = Path(self.tempdir.name)
        self.policy = bench_regression.Policy(
            default_threshold_pct=10.0,
            overrides=(),
            ignore=(),
        )

    def _result(
        self,
        root: Path,
        bench_path: str,
        label: str,
        mean_ns: float,
        bench_id: str | None = None,
    ) -> None:
        directory = root / bench_path / label
        directory.mkdir(parents=True, exist_ok=True)
        (directory / "estimates.json").write_text(
            json.dumps(
                {
                    "mean": {"point_estimate": mean_ns},
                    "median": {"point_estimate": mean_ns},
                }
            ),
            encoding="utf-8",
        )
        (directory / "benchmark.json").write_text(
            json.dumps({"full_id": bench_id or bench_path.replace("_", "/")}),
            encoding="utf-8",
        )

    def _env(self, root: Path, fingerprint: str) -> None:
        (root / "bench-env.json").write_text(
            json.dumps({"fingerprint": fingerprint}), encoding="utf-8"
        )

    def _evaluate(self, **kwargs) -> bench_regression.Evaluation:
        return bench_regression.evaluate(
            baseline_root=kwargs.get("baseline_root", self.root),
            baseline_label="baseline",
            candidate_root=kwargs.get("candidate_root", self.root),
            candidate_label="candidate",
            policy=kwargs.get("policy", self.policy),
            policy_path="policy.json",
            report_only=kwargs.get("report_only", False),
            allow_env_mismatch=kwargs.get("allow_env_mismatch", False),
            fail_on_missing=kwargs.get("fail_on_missing", False),
        )

    def test_change_below_threshold_passes(self) -> None:
        self._result(self.root, "group_bench", "baseline", 1_000_000)
        self._result(self.root, "group_bench", "candidate", 1_050_000)
        evaluation = self._evaluate()
        self.assertEqual(evaluation.exit_code, 0)
        self.assertEqual(evaluation.rows[0].verdict, "PASS")
        self.assertAlmostEqual(evaluation.rows[0].change_pct, 5.0)

    def test_change_above_threshold_fails(self) -> None:
        self._result(self.root, "group_bench", "baseline", 1_000_000)
        self._result(self.root, "group_bench", "candidate", 1_200_000)
        evaluation = self._evaluate()
        self.assertEqual(evaluation.exit_code, 1)
        self.assertEqual(evaluation.rows[0].verdict, "REGRESSION")

    def test_override_uses_longest_matching_prefix(self) -> None:
        policy = bench_regression.Policy(
            default_threshold_pct=10.0,
            overrides=(
                bench_regression.Override("group", 30.0, "broad"),
                bench_regression.Override("group/strict", 5.0, "narrow"),
            ),
            ignore=(),
        )
        self.assertEqual(bench_regression.threshold_for(policy, "group/strict/case"), 5.0)
        self.assertEqual(bench_regression.threshold_for(policy, "group/other/case"), 30.0)

    def test_ignored_benchmark_never_fails(self) -> None:
        policy = bench_regression.Policy(
            default_threshold_pct=10.0,
            overrides=(),
            ignore=(bench_regression.Ignore("group", "known noisy"),),
        )
        self._result(self.root, "group_bench", "baseline", 1_000_000)
        self._result(self.root, "group_bench", "candidate", 5_000_000)
        evaluation = self._evaluate(policy=policy)
        self.assertEqual(evaluation.exit_code, 0)
        self.assertEqual(evaluation.rows[0].verdict, "IGNORED")
        self.assertIn("known noisy", evaluation.rows[0].detail)

    def test_missing_candidate_is_a_warning_by_default(self) -> None:
        self._result(self.root, "group_bench", "baseline", 1_000_000)
        self._result(self.root, "other_bench", "candidate", 1_000_000)
        evaluation = self._evaluate()
        self.assertEqual(evaluation.exit_code, 0)
        self.assertIn("group/bench", evaluation.missing_keys)

    def test_missing_candidate_can_fail_explicitly(self) -> None:
        self._result(self.root, "group_bench", "baseline", 1_000_000)
        self._result(self.root, "other_bench", "candidate", 1_000_000)
        evaluation = self._evaluate(fail_on_missing=True)
        self.assertEqual(evaluation.exit_code, 1)

    def test_environment_mismatch_refuses_to_gate(self) -> None:
        baseline = self.root / "baseline-root"
        candidate = self.root / "candidate-root"
        self._result(baseline, "group_bench", "baseline", 1_000_000)
        self._result(candidate, "group_bench", "candidate", 2_000_000)
        self._env(baseline, "sha256:aaa")
        self._env(candidate, "sha256:bbb")
        evaluation = self._evaluate(
            baseline_root=baseline, candidate_root=candidate
        )
        self.assertEqual(evaluation.env_status, "mismatch")
        self.assertEqual(evaluation.exit_code, 3)
        self.assertFalse(evaluation.gated)

    def test_environment_mismatch_can_be_report_only(self) -> None:
        baseline = self.root / "baseline-root"
        candidate = self.root / "candidate-root"
        self._result(baseline, "group_bench", "baseline", 1_000_000)
        self._result(candidate, "group_bench", "candidate", 2_000_000)
        self._env(baseline, "sha256:aaa")
        self._env(candidate, "sha256:bbb")
        evaluation = self._evaluate(
            baseline_root=baseline,
            candidate_root=candidate,
            allow_env_mismatch=True,
        )
        self.assertEqual(evaluation.exit_code, 0)
        self.assertFalse(evaluation.gated)

    def test_report_only_does_not_fail(self) -> None:
        self._result(self.root, "group_bench", "baseline", 1_000_000)
        self._result(self.root, "group_bench", "candidate", 2_000_000)
        evaluation = self._evaluate(report_only=True)
        self.assertEqual(evaluation.exit_code, 0)
        self.assertTrue(evaluation.failures)

    def test_require_env_refuses_without_identity(self) -> None:
        self._result(self.root, "group_bench", "baseline", 1_000_000)
        self._result(self.root, "group_bench", "candidate", 1_000_000)
        evaluation = bench_regression.evaluate(
            baseline_root=self.root,
            baseline_label="baseline",
            candidate_root=self.root,
            candidate_label="candidate",
            policy=self.policy,
            policy_path="policy.json",
            require_env=True,
        )
        self.assertEqual(evaluation.env_status, "unavailable")
        self.assertEqual(evaluation.exit_code, 3)
        self.assertFalse(evaluation.gated)

    def test_cli_exit_code_matches_policy(self) -> None:
        self._result(self.root, "group_bench", "baseline", 1_000_000)
        self._result(self.root, "group_bench", "candidate", 2_000_000)
        policy_path = self.root / "policy.json"
        policy_path.write_text(
            json.dumps(
                {
                    "schema": bench_regression.POLICY_SCHEMA,
                    "default_threshold_pct": 10.0,
                    "overrides": [],
                    "ignore": [],
                }
            ),
            encoding="utf-8",
        )
        buffer = io.StringIO()
        with contextlib.redirect_stdout(buffer):
            code = bench_regression.main(
                [
                    "--baseline-root",
                    str(self.root),
                    "--baseline-label",
                    "baseline",
                    "--candidate-root",
                    str(self.root),
                    "--candidate-label",
                    "candidate",
                    "--policy",
                    str(policy_path),
                ]
            )
        self.assertEqual(code, 1)
        self.assertIn("REGRESSION", buffer.getvalue())

    def test_report_only_does_not_suppress_identity_refusal(self) -> None:
        baseline = self.root / "baseline-root"
        candidate = self.root / "candidate-root"
        self._result(baseline, "group_bench", "baseline", 1_000_000)
        self._result(candidate, "group_bench", "candidate", 1_000_000)
        self._env(baseline, "sha256:aaa")
        self._env(candidate, "sha256:bbb")
        evaluation = self._evaluate(
            baseline_root=baseline,
            candidate_root=candidate,
            report_only=True,
        )
        self.assertEqual(evaluation.env_status, "mismatch")
        self.assertEqual(evaluation.exit_code, 3)

    def test_policy_loader_rejects_non_finite_thresholds(self) -> None:
        # Python's json parser accepts NaN/Infinity by default; a NaN
        # threshold would make every `change_pct > threshold` comparison
        # false and silently disable the gate.
        schema = bench_regression.POLICY_SCHEMA
        policies = [
            '{"schema": "'
            + schema
            + '", "default_threshold_pct": NaN, "overrides": [], "ignore": []}',
            '{"schema": "'
            + schema
            + '", "default_threshold_pct": 10.0, "overrides": '
            '[{"prefix": "x", "threshold_pct": Infinity, "reason": "r"}], '
            '"ignore": []}',
        ]
        policy_path = self.root / "policy.json"
        for payload in policies:
            policy_path.write_text(payload, encoding="utf-8")
            with self.assertRaises(bench_regression.RegressionError):
                bench_regression.load_policy(policy_path)

    def test_missing_baseline_results_is_an_input_error(self) -> None:
        self._result(self.root, "group_bench", "candidate", 1_000_000)
        with self.assertRaises(bench_regression.RegressionError):
            self._evaluate()

    def test_policy_loader_rejects_unexplained_and_unknown_fields(self) -> None:
        policy_path = self.root / "policy.json"
        policy_path.write_text(
            json.dumps(
                {
                    "schema": bench_regression.POLICY_SCHEMA,
                    "default_threshold_pct": 10.0,
                    "overrides": [{"prefix": "x", "threshold_pct": 5.0}],
                }
            ),
            encoding="utf-8",
        )
        with self.assertRaises(bench_regression.RegressionError):
            bench_regression.load_policy(policy_path)
        policy_path.write_text(
            json.dumps(
                {
                    "schema": bench_regression.POLICY_SCHEMA,
                    "default_threshold_pct": 10.0,
                    "unexpected": True,
                }
            ),
            encoding="utf-8",
        )
        with self.assertRaises(bench_regression.RegressionError):
            bench_regression.load_policy(policy_path)


class EnvTests(unittest.TestCase):
    def test_criterion_version_from_lock(self) -> None:
        lock = """
[[package]]
name = "other"
version = "1.0.0"

[[package]]
name = "criterion"
version = "0.8.2"
"""
        self.assertEqual(bench_env.criterion_version(lock), "0.8.2")

    def test_missing_criterion_is_unavailable(self) -> None:
        self.assertEqual(bench_env.criterion_version('name = "x"'), "unavailable")

    def test_fingerprint_is_stable_and_sensitive_to_measurement_fields(self) -> None:
        fields = {
            "system": "Linux",
            "release": "6.8",
            "machine": "x86_64",
            "cpu_model": "Example CPU",
            "cpu_count": "8",
            "rustc": "1.98.0",
        }
        first = bench_env.compute_fingerprint(fields)
        self.assertEqual(first, bench_env.compute_fingerprint(dict(fields)))
        changed = dict(fields)
        changed["cpu_model"] = "Different CPU"
        self.assertNotEqual(first, bench_env.compute_fingerprint(changed))
        changed = dict(fields)
        changed["rustc"] = "1.99.0"
        self.assertNotEqual(first, bench_env.compute_fingerprint(changed))


if __name__ == "__main__":
    unittest.main()
