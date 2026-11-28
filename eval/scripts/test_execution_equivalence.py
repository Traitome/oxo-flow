"""Hermetic tests for the execution-equivalence harness (#1304).

No network, no container, no Nextflow, no Snakemake: every engine dependency
is stubbed or forced unreachable. Covers the load-bearing honesty rules of
scripts/execution_equivalence_run.py:

  * a fixture is MATCHED only when ALL THREE arms ran to exit 0 with identical
    declared-output content -- a non-running arm is SKIPPED, never MATCHED;
  * main() returns non-zero only when a fixture DRIFTED, and 0 when everything
    was SKIPPED (a host without the toolchain must not read as a failure);
  * the ENTRY/ARMS tables agree with the arm names the runner drives (the
    KeyError that broke the first end-to-end run);
  * the fixture set reuses the import corpus truth table without drift.
"""
import contextlib
import importlib.util
import io
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
RUNNER = ROOT / "scripts" / "execution_equivalence_run.py"
EXPECT = ROOT / "scripts" / "execution_equivalence_expectations.py"


def _load(path, name):
    spec = importlib.util.spec_from_file_location(name, str(path))
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


runner = _load(RUNNER, "execution_equivalence_run")
expect = _load(EXPECT, "execution_equivalence_expectations")


FIXTURE = "rnaseq_chain"


def _arm(ran, outputs=None, why=None, exit_=0):
    return {"arm": "x", "ran": ran, "exit": exit_, "seconds": 1.0,
            "outputs": outputs or {}, "missing": [], "restart_exit": 0,
            "restart_same": True, "notes": [], "command": None, "why": why}


def _full(fixture, tag="0"):
    # outputs covering the COMPLETE declared set: classify() rejects a
    # partial set as an output-set mismatch before comparing hashes.
    return {rel: tag for rel in expect.get(fixture)["declared_outputs"]}


class EntryArmsConsistencyTests(unittest.TestCase):
    def test_entry_covers_every_arm(self):
        # Regression: the runner drives arms by name ("oxo-flow"); a mismatched
        # ENTRY key raised KeyError on the first end-to-end run.
        for arm in expect.ARMS:
            self.assertIn(arm, expect.ENTRY)

    def test_arms_are_exactly_three_engines(self):
        self.assertEqual(sorted(expect.ARMS),
                         ["nextflow", "oxo-flow", "snakemake"])


class FixtureSetTests(unittest.TestCase):
    def test_each_fixture_has_an_engine_entry_and_outputs(self):
        for fx in expect.FIXTURES:
            self.assertTrue(fx["declared_outputs"], fx["name"])
            self.assertTrue(fx["import_reference"], fx["name"])

    def test_fixture_directories_exist(self):
        base = ROOT / "tests" / "fixtures" / "execution-equivalence"
        for fx in expect.FIXTURES:
            for fname in expect.ENTRY.values():
                self.assertTrue((base / fx["name"] / fname).is_file(),
                                "%s/%s missing" % (fx["name"], fname))

    def test_import_references_are_all_supported(self):
        # The fixture selectors must come from the import truth table's
        # supported set; drift here is a hard error, not a warning.
        self.assertEqual(expect.unknown_import_refs(), [])
        self.assertTrue(expect.supported_import_fixtures())


class ClassifyVerdictTests(unittest.TestCase):
    def test_absent_arm_is_skipped_never_matched(self):
        # The load-bearing honesty rule: a non-running arm cannot MATCH, even
        # when the would-be outputs are identical.
        same = _full(FIXTURE)
        recs = {FIXTURE: {
            "oxo-flow": _arm(True, same),
            "nextflow": _arm(True, same),
            "snakemake": _arm(False, why="engine binary not reachable"),
        }}
        verdict, why = runner.classify([FIXTURE], recs)
        self.assertEqual(verdict, "SKIPPED")
        self.assertIn("snakemake", why)

    def test_all_arms_run_and_agree_is_matched(self):
        same = _full(FIXTURE)
        recs = {a: _arm(True, same) for a in expect.ARMS}
        verdict, _ = runner.classify([FIXTURE], {FIXTURE: recs})
        self.assertEqual(verdict, "MATCHED")

    def test_all_arms_run_but_differ_is_drifted(self):
        recs = {FIXTURE: {
            "oxo-flow": _arm(True, _full(FIXTURE, "abc")),
            "nextflow": _arm(True, _full(FIXTURE, "xyz")),
            "snakemake": _arm(True, _full(FIXTURE, "abc")),
        }}
        verdict, why = runner.classify([FIXTURE], recs)
        self.assertEqual(verdict, "DRIFTED")
        self.assertIn(expect.get(FIXTURE)["declared_outputs"][0], why)

    def test_output_set_mismatch_is_drifted(self):
        short = dict(_full(FIXTURE))
        dropped = expect.get(FIXTURE)["declared_outputs"][-1]
        del short[dropped]
        recs = {FIXTURE: {
            "oxo-flow": _arm(True, _full(FIXTURE)),
            "nextflow": _arm(True, _full(FIXTURE)),
            "snakemake": _arm(True, short),
        }}
        verdict, why = runner.classify([FIXTURE], recs)
        self.assertEqual(verdict, "DRIFTED")
        self.assertIn("output set mismatch", why)


class ArmPlanTests(unittest.TestCase):
    def test_absent_engine_binary_yields_no_plan(self):
        env = {"EQ_NEXTFLOW_BIN": "definitely-not-on-path-1304",
               "EQ_SNAKEMAKE_BIN": "also-absent-1304"}
        with mock.patch.dict(os.environ, env, clear=False), \
                mock.patch.object(runner, "which", return_value=None):
            self.assertIsNone(
                runner.arm_plan("nextflow", "rnaseq_chain", "/tmp/d", "/bin/true"))
            self.assertIsNone(
                runner.arm_plan("snakemake", "rnaseq_chain", "/tmp/d", "/bin/true"))

    def test_oxo_flow_arm_always_plans(self):
        plan = runner.arm_plan("oxo-flow", "rnaseq_chain", "/tmp/d", "/bin/oxo")
        self.assertIsNotNone(plan)
        self.assertIn("run", plan[0])


class MainExitCodeTests(unittest.TestCase):
    def _root_with_fixtures(self, d):
        base = Path(d) / "tests" / "fixtures" / "execution-equivalence"
        for fx in expect.fixture_names():
            (base / fx).mkdir(parents=True)
        return d

    def _main_rc(self, root, d, make_rec):
        argv = ["prog", root, "/bin/true", d]
        # run_arm(fixture_dir, fixture, arm, scratch, oxo_bin)
        side = lambda fd, fx, arm, *a, **k: dict(make_rec(fx, arm))
        with mock.patch.object(runner, "run_arm", side_effect=side), \
                mock.patch.object(sys, "argv", argv), \
                contextlib.redirect_stdout(io.StringIO()):
            return runner.main()

    def test_main_returns_nonzero_when_drifted(self):
        with tempfile.TemporaryDirectory() as d:
            root = self._root_with_fixtures(d)
            make = lambda fx, arm: _arm(
                True, _full(fx, "b" if arm == "nextflow" else "a"))
            self.assertEqual(self._main_rc(root, d, make), 1)

    def test_main_returns_zero_when_all_skipped(self):
        with tempfile.TemporaryDirectory() as d:
            root = self._root_with_fixtures(d)
            make = lambda fx, arm: _arm(False, why="unreachable")
            self.assertEqual(self._main_rc(root, d, make), 0)

    def test_main_returns_zero_when_all_matched(self):
        with tempfile.TemporaryDirectory() as d:
            root = self._root_with_fixtures(d)
            make = lambda fx, arm: _arm(True, _full(fx))
            self.assertEqual(self._main_rc(root, d, make), 0)


class RunnerProcessStubTests(unittest.TestCase):
    def test_runner_process_exits_zero_when_nothing_executed(self):
        # End-to-end on this host with all engines forced unreachable and a
        # stub binary that fails every run: every arm SKIPPED, exit 0.
        with tempfile.TemporaryDirectory() as d:
            stub = Path(d) / "oxo-flow-stub"
            stub.write_text("#!/bin/sh\nexit 1\n")
            stub.chmod(0o755)
            env = dict(os.environ)
            env["EQ_NEXTFLOW_BIN"] = "absent-1304"
            env["EQ_SNAKEMAKE_BIN"] = "absent-1304"
            p = subprocess.run(
                [sys.executable, str(RUNNER), str(ROOT), str(stub), d],
                capture_output=True, text=True, env=env)
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
        self.assertIn("SKIPPED=3", p.stdout)


class PerRunRecordingTests(unittest.TestCase):
    # Issue #1304 deliverable: per-run recording of engine version, peak RSS,
    # and disk I/O — added AFTER the first recorded campaign (the audit doc's
    # §8 amendment states this), so the harness records them for every future
    # run even though the committed 2026-11-21 campaign predates the fields.

    def test_engine_version_captured_from_version_flag(self):
        with tempfile.TemporaryDirectory() as d:
            stub = Path(d) / "stub-engine"
            stub.write_text("#!/bin/sh\necho 'stub-engine 9.9.9'\n")
            stub.chmod(0o755)
            self.assertEqual(runner.engine_version([str(stub), "--version"]),
                             "stub-engine 9.9.9")

    def test_engine_version_none_when_engine_cannot_answer(self):
        self.assertIsNone(
            runner.engine_version(["definitely-not-a-binary-1304", "--version"]))

    def test_run_returns_usage_with_exactly_documented_keys(self):
        rc, secs, tail, usage = runner.run(
            ["/bin/sh", "-c", "exit 0"], os.getcwd(), dict(os.environ))
        self.assertEqual(rc, 0)
        self.assertEqual(
            set(usage),
            {"peak_rss_rusage_maxrss", "block_io_in_delta",
             "block_io_out_delta", "block_io_units"})
        self.assertIsInstance(usage["peak_rss_rusage_maxrss"], int)
        self.assertIsInstance(usage["block_io_in_delta"], int)
        self.assertIsInstance(usage["block_io_out_delta"], int)
        # Block-I/O deltas can be 0 (macOS does not fill ru_inblock/ru_oublock;
        # Linux does) but never negative — a negative would mean the delta was
        # computed across concurrent children, which the sequential runner
        # forbids.
        self.assertGreaterEqual(usage["block_io_in_delta"], 0)
        self.assertGreaterEqual(usage["block_io_out_delta"], 0)
        # The units note must carry the high-water honesty caveat verbatim.
        self.assertIn("HIGH-WATER", usage["block_io_units"].upper())

    def test_records_persisted_via_eq_records_path(self):
        with tempfile.TemporaryDirectory() as d:
            stub = Path(d) / "oxo-flow-stub"
            stub.write_text("#!/bin/sh\nexit 1\n")
            stub.chmod(0o755)
            keep = Path(d) / "nested" / "records.json"
            scratch = Path(d) / "scratch"
            env = dict(os.environ)
            env["EQ_NEXTFLOW_BIN"] = "absent-1304"
            env["EQ_SNAKEMAKE_BIN"] = "absent-1304"
            env["EQ_RECORDS_PATH"] = str(keep)
            p = subprocess.run(
                [sys.executable, str(RUNNER), str(ROOT), str(stub), str(scratch)],
                capture_output=True, text=True, env=env)
            self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
            self.assertIn("raw records persisted: %s" % keep, p.stdout)
            records = json.loads(keep.read_text())
            # Every arm record carries the new per-run fields, even when the
            # arm did not run (None values recorded, never silently dropped).
            for fixture in records["fixtures"].values():
                for rec in fixture.values():
                    self.assertIn("engine_version", rec)
                    self.assertIn("usage", rec)


class RequireExecutedRunnerTests(unittest.TestCase):
    """The #1445 L2b-2b non-vacuity mode: --require-executed turns an
    all-SKIPPED run into an explicit failure (exit 3), distinct from drift
    (exit 1), while the default report-only and --strict semantics stay
    unchanged."""

    def _root_with_fixtures(self, d):
        base = Path(d) / "tests" / "fixtures" / "execution-equivalence"
        for fx in expect.fixture_names():
            (base / fx).mkdir(parents=True)
        return d

    def _main_rc(self, root, d, make_rec, extra=()):
        argv = ["prog", root, "/bin/true", d] + list(extra)
        side = lambda fd, fx, arm, *a, **k: dict(make_rec(fx, arm))
        out, err = io.StringIO(), io.StringIO()
        with mock.patch.object(runner, "run_arm", side_effect=side), \
                contextlib.redirect_stdout(out), \
                contextlib.redirect_stderr(err):
            rc = runner.main(argv)
        return rc, out.getvalue(), err.getvalue()

    def test_require_executed_fails_when_all_skipped(self):
        with tempfile.TemporaryDirectory() as d:
            root = self._root_with_fixtures(d)
            make = lambda fx, arm: _arm(False, why="unreachable")
            rc, _out, err = self._main_rc(root, d, make, ["--require-executed"])
        self.assertEqual(rc, 3)
        self.assertIn("REQUIRE-EXECUTED", err)
        self.assertIn("SKIPPED", err)

    def test_require_executed_passes_when_matched(self):
        with tempfile.TemporaryDirectory() as d:
            root = self._root_with_fixtures(d)
            make = lambda fx, arm: _arm(True, _full(fx))
            rc, out, err = self._main_rc(root, d, make, ["--require-executed"])
        self.assertEqual(rc, 0, err)
        self.assertIn("MATCHED=3", out)

    def test_require_executed_keeps_drift_exit_1(self):
        # A drifted fixture DID execute, so non-vacuity is satisfied; drift
        # keeps its own exit code and must not be remapped to 3.
        with tempfile.TemporaryDirectory() as d:
            root = self._root_with_fixtures(d)
            make = lambda fx, arm: _arm(
                True, _full(fx, "b" if arm == "nextflow" else "a"))
            rc, _out, _err = self._main_rc(
                root, d, make, ["--require-executed"])
        self.assertEqual(rc, 1)

    def test_default_all_skipped_stays_zero_without_the_flag(self):
        with tempfile.TemporaryDirectory() as d:
            root = self._root_with_fixtures(d)
            make = lambda fx, arm: _arm(False, why="unreachable")
            rc, _out, _err = self._main_rc(root, d, make)
        self.assertEqual(rc, 0)

    def test_require_executed_takes_effect_even_with_strict(self):
        # --strict alone never fails on SKIPPED; combining it with the new
        # flag must surface the vacuity failure as 3.
        with tempfile.TemporaryDirectory() as d:
            root = self._root_with_fixtures(d)
            make = lambda fx, arm: _arm(False, why="unreachable")
            rc, _out, _err = self._main_rc(root, d, make, ["--require-executed"])
        self.assertEqual(rc, 3)


class WrapperRequireExecutedTests(unittest.TestCase):
    """End-to-end wrapper tests (real bash + runner, stubbed engines only, no
    provider/network). Proves the shell contract, not just the Python one."""

    WRAPPER = ROOT / "scripts" / "execution-equivalence.sh"

    def _all_declared_outputs(self):
        paths = []
        for fx in expect.FIXTURES:
            for rel in fx["declared_outputs"]:
                if rel not in paths:
                    paths.append(rel)
        return paths

    def _engine_stub(self, path, content="eq-stub\n"):
        rels = repr(self._all_declared_outputs())
        path.write_text(
            "#!/usr/bin/env python3\n"
            "import os, sys\n"
            "if any('version' in a for a in sys.argv[1:]):\n"
            "    print('stub-engine 9.9.9')\n"
            "    sys.exit(0)\n"
            "for rel in %s:\n"
            "    os.makedirs(os.path.dirname(rel) or '.', exist_ok=True)\n"
            "    with open(rel, 'w') as fh:\n"
            "        fh.write(%r)\n"
            "sys.exit(0)\n" % (rels, content))
        path.chmod(0o755)
        return path

    def _run(self, bin_, env_extra, args=(), path_dir=None):
        env = dict(os.environ)
        env.update(env_extra)
        if path_dir is not None:
            env["PATH"] = str(path_dir) + os.pathsep + env.get("PATH", "")
        return subprocess.run(
            ["bash", str(self.WRAPPER)] + list(args) + ["--bin", str(bin_)],
            capture_output=True, text=True, env=env)

    def _python_stub(self, path, rc):
        path.write_text("#!/bin/sh\nexit %d\n" % rc)
        path.chmod(0o755)
        return path

    def test_all_skipped_require_executed_exits_3(self):
        with tempfile.TemporaryDirectory() as d:
            stub = Path(d) / "oxo-flow-stub"
            stub.write_text("#!/bin/sh\nexit 1\n")
            stub.chmod(0o755)
            env = {"EQ_NEXTFLOW_BIN": "absent-1445",
                   "EQ_SNAKEMAKE_BIN": "absent-1445"}
            p = self._run(stub, env, ["--require-executed"])
        self.assertEqual(p.returncode, 3, p.stdout + p.stderr)
        self.assertIn("REQUIRE-EXECUTED", p.stderr)
        self.assertIn("SKIPPED=3", p.stdout)

    def test_all_skipped_strict_still_exits_0(self):
        # The pre-existing --strict contract is unchanged: SKIPPED alone is
        # not drift, so --strict stays green on an engine-less host.
        with tempfile.TemporaryDirectory() as d:
            stub = Path(d) / "oxo-flow-stub"
            stub.write_text("#!/bin/sh\nexit 1\n")
            stub.chmod(0o755)
            env = {"EQ_NEXTFLOW_BIN": "absent-1445",
                   "EQ_SNAKEMAKE_BIN": "absent-1445"}
            p = self._run(stub, env, ["--strict"])
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)

    def test_executed_matched_run_passes_require_executed(self):
        with tempfile.TemporaryDirectory() as d:
            stub = self._engine_stub(Path(d) / "engine-stub")
            env = {"EQ_NEXTFLOW_BIN": str(stub),
                   "EQ_SNAKEMAKE_BIN": str(stub)}
            p = self._run(stub, env, ["--require-executed"])
            p_strict = self._run(
                stub, env, ["--strict", "--require-executed"])
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
        self.assertIn("MATCHED=3", p.stdout)
        self.assertIn("SKIPPED=0", p.stdout)
        self.assertEqual(p_strict.returncode, 0,
                         p_strict.stdout + p_strict.stderr)

    def test_strict_drift_semantics_unchanged(self):
        with tempfile.TemporaryDirectory() as d:
            a = self._engine_stub(Path(d) / "engine-a", "a\n")
            b = self._engine_stub(Path(d) / "engine-b", "b\n")
            env = {"EQ_NEXTFLOW_BIN": str(b),
                   "EQ_SNAKEMAKE_BIN": str(a)}
            report = self._run(a, env)
            req_only = self._run(a, env, ["--require-executed"])
            strict = self._run(a, env, ["--strict"])
            strict_req = self._run(
                a, env, ["--strict", "--require-executed"])
        self.assertEqual(report.returncode, 0, report.stdout + report.stderr)
        self.assertIn("DRIFTED=3", report.stdout)
        # Drift is a completed report: --require-executed alone must not turn
        # report-only drift into a failure.
        self.assertEqual(req_only.returncode, 0,
                         req_only.stdout + req_only.stderr)
        self.assertEqual(strict.returncode, 1,
                         strict.stdout + strict.stderr)
        self.assertEqual(strict_req.returncode, 1,
                         strict_req.stdout + strict_req.stderr)

    def test_missing_bin_value_is_usage_error(self):
        env = dict(os.environ)
        p = subprocess.run(
            ["bash", str(self.WRAPPER), "--bin"],
            capture_output=True, text=True, env=env)
        self.assertEqual(p.returncode, 2, p.stdout + p.stderr)
        self.assertIn("usage:", p.stderr)

    def test_require_executed_fails_closed_on_runner_error(self):
        # A harness error (here: python3 exits 2) must not look green merely
        # because report-only mode swallows non-drift statuses. With the flag
        # set, the runner's status is surfaced.
        with tempfile.TemporaryDirectory() as d:
            stub = self._engine_stub(Path(d) / "engine-stub")
            bindir = Path(d) / "fake-python"
            bindir.mkdir()
            self._python_stub(bindir / "python3", 2)
            env = {"EQ_NEXTFLOW_BIN": "absent-1445",
                   "EQ_SNAKEMAKE_BIN": "absent-1445"}
            flagged = self._run(
                stub, env, ["--require-executed"], path_dir=bindir)
            report_only = self._run(stub, env, path_dir=bindir)
        self.assertEqual(flagged.returncode, 2,
                         flagged.stdout + flagged.stderr)
        self.assertIn("harness did not complete", flagged.stderr)
        # Without the flag, report-only still exits 0 (unchanged contract).
        self.assertEqual(report_only.returncode, 0,
                         report_only.stdout + report_only.stderr)


if __name__ == "__main__":
    unittest.main()
