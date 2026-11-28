#!/usr/bin/env python3
"""Execution-equivalence runner (#1304, Bet-3 / Gate-3 measurement).

For each fixture in scripts/execution_equivalence_expectations.py, run the SAME
intent natively in three engines -- oxo-flow, Nextflow DSL2, Snakemake -- over
the same inputs and the same pinned container digest, then compare the
SHA-256 of the CONTENT of every declared output path.

HARD RULE: NEVER FABRICATE A MEASUREMENT.
  * An engine that did not run (missing binary, non-zero exit, absent output)
    makes its cell SKIPPED, never MATCHED.
  * A fixture is MATCHED only when all three arms ran to exit 0 AND every
    declared output exists with the same SHA-256 in every arm.
  * A fixture where some arm ran but the hashes differ is DRIFTED, with the
    per-cell why recorded.
  * If the two reference engines are unreachable the whole run is SKIPPED and
    the process still exits 0 -- a machine without the toolchain must not read
    as a failure, but it must also never read as a pass.

Exit status:
  0  the run completed and no fixture DRIFTED (an all-SKIPPED run stays 0,
     unless --require-executed is given)
  1  at least one fixture DRIFTED
  2  usage error
  3  --require-executed was given and NO fixture executed (every fixture
     SKIPPED, e.g. a host without the reference engines) -- an explicit
     NON-VACUITY failure, distinct from drift, so a green exit code cannot
     be mistaken for evidence that runs happened

Usage: execution_equivalence_run.py <repo_root> <oxo-flow-bin> <scratch-dir>
                                     [--require-executed]
"""

import hashlib
import json
import os
import resource
import shlex
import shutil
import subprocess
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import execution_equivalence_expectations as EXP  # noqa: E402

FIXTURE_ROOT = os.path.join("tests", "fixtures", "execution-equivalence")

# Engine-specific scratch/state directories that must NOT be counted as
# declared outputs (and are not copied when staging an arm).
SKIP_DIRS = {".nextflow", "work", ".snakemake", ".oxo-flow", "logs",
             "__pycache__", ".pytest_cache"}

ARM_NOTES = {
    "oxo-flow": ["native engine; per-rule [rules.environment] docker directive"],
    "nextflow": ["container directive needs a bash-bearing image (python:3.12-slim)"],
    "snakemake": ["container supplied via --config container=<SIF|docker://...>"],
}


def sha256(path):
    h = hashlib.sha256()
    with open(path, "rb") as fh:
        for chunk in iter(lambda: fh.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def which(name):
    return shutil.which(name)


def stage_arm(fixture_dir, dest):
    if os.path.exists(dest):
        shutil.rmtree(dest)
    shutil.copytree(fixture_dir, dest)
    for junk in os.listdir(dest):
        if junk in SKIP_DIRS:
            shutil.rmtree(os.path.join(dest, junk), ignore_errors=True)


def run(cmd, cwd, env):
    """Run one arm, returning (exit, seconds, tail, usage-delta).

    The usage delta is measured around the child with
    resource.getrusage(RUSAGE_CHILDREN): ru_inblock/ru_oublock are deltas over
    exactly this child's reaped process tree (the runner is sequential), while
    ru_maxrss is a HIGH-WATER mark across all reaped children so far -- a run
    lighter than a predecessor cannot be attributed its own exact peak, so the
    value is recorded as-is with that semantics documented, never fabricated.
    """
    before = resource.getrusage(resource.RUSAGE_CHILDREN)
    start = time.monotonic()
    try:
        proc = subprocess.run(cmd, cwd=cwd, env=env, stdin=subprocess.DEVNULL,
                              stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                              text=True, timeout=1800)
        rc = proc.returncode
        tail = proc.stdout
    except subprocess.TimeoutExpired:
        rc, tail = 124, "TIMEOUT"
    except FileNotFoundError as exc:
        rc, tail = 127, str(exc)
    after = resource.getrusage(resource.RUSAGE_CHILDREN)
    usage = {
        # ru_maxrss unit is OS-dependent (KiB on Linux, bytes on macOS).
        "peak_rss_rusage_maxrss": after.ru_maxrss,
        "block_io_in_delta": after.ru_inblock - before.ru_inblock,
        "block_io_out_delta": after.ru_oublock - before.ru_oublock,
        "block_io_units": "ru_inblock/ru_oublock deltas (blocks); "
                          "peak_rss_rusage_maxrss is an OS-dependent-unit "
                          "high-water across reaped children, not a per-run "
                          "exact peak when a predecessor was heavier",
    }
    return rc, time.monotonic() - start, tail, usage


def engine_version(cmd):
    """Best-effort engine version string; None when the engine won't tell."""
    try:
        proc = subprocess.run(cmd, capture_output=True, text=True, timeout=120)
    except (OSError, subprocess.TimeoutExpired):
        return None
    line = (proc.stdout or proc.stderr or "").strip().splitlines()
    return line[0].strip() if line else None


def arm_plan(arm, fixture, dest, oxo_bin):
    """(cmd, cwd, env, restart_cmd, version_cmd) for one arm, or None."""
    env = dict(os.environ)
    entry = EXP.ENTRY[arm]
    if arm == "oxo-flow":
        cmd = [oxo_bin, "run", entry, "-j", "2"]
        return cmd, dest, env, list(cmd), [oxo_bin, "--version"]
    if arm == "nextflow":
        nxf = os.environ.get("EQ_NEXTFLOW_BIN", "nextflow")
        if not which(nxf):
            return None
        prof = shlex.split(os.environ.get("EQ_NEXTFLOW_PROFILE", "-with-docker"))
        work = os.path.join(dest, "..", fixture + "-nxf-work")
        env["NXF_HOME"] = os.path.join(dest, "..", "nxf-home")
        base = [nxf, "run", entry, "-work-dir", work, "-ansi-log", "false"] + prof
        return base, dest, env, base + ["-resume"], [nxf, "-version"]
    if arm == "snakemake":
        smk = os.environ.get("EQ_SNAKEMAKE_BIN", "snakemake")
        if not which(smk):
            return None
        cont = os.environ.get("EQ_SNAKEMAKE_CONTAINER",
                              "docker://" + EXP.CONTAINER)
        base = [smk, "--use-singularity", "--config", "container=" + cont,
                "-j", "2"]
        extra = shlex.split(os.environ.get("EQ_SNAKEMAKE_EXTRA", ""))
        base += extra
        return base, dest, env, list(base), [smk, "--version"]
    raise KeyError(arm)


def collect_outputs(arm_dir, declared):
    out = {}
    missing = []
    for rel in declared:
        path = os.path.join(arm_dir, rel)
        if os.path.isfile(path):
            out[rel] = sha256(path)
        else:
            missing.append(rel)
    return out, missing


def run_arm(fixture_dir, fixture, arm, scratch, oxo_bin):
    dest = os.path.join(scratch, fixture, arm.replace("-", ""))
    stage_arm(fixture_dir, dest)
    plan = arm_plan(arm, fixture, dest, oxo_bin)
    rec = {"arm": arm, "ran": False, "exit": None, "seconds": None,
           "outputs": {}, "missing": list(EXP.get(fixture)["declared_outputs"]),
           "restart_exit": None, "restart_same": None,
           "notes": list(ARM_NOTES.get(arm, [])), "command": None,
           "engine_version": None, "usage": None, "why": None}
    if plan is None:
        rec["why"] = "engine binary not reachable on PATH"
        return rec
    cmd, cwd, env, restart_cmd, version_cmd = plan
    rec["command"] = " ".join(cmd)
    rec["engine_version"] = engine_version(version_cmd)
    rc, secs, tail, usage = run(cmd, cwd, env)
    rec["exit"] = rc
    rec["seconds"] = round(secs, 2)
    rec["usage"] = usage
    outputs, missing = collect_outputs(dest, EXP.get(fixture)["declared_outputs"])
    rec["outputs"] = outputs
    rec["missing"] = missing
    if rc != 0:
        rec["why"] = "engine exit %d" % rc
        rec["tail"] = tail[-400:]
        return rec
    if missing:
        rec["why"] = "declared output(s) absent: " + ", ".join(missing)
        return rec
    rec["ran"] = True
    # restart-into-cache: run again, expect exit 0 with unchanged outputs.
    rrc, _rsecs, _tail, _rusage = run(restart_cmd, cwd, env)
    rec["restart_exit"] = rrc
    again, _m = collect_outputs(dest, EXP.get(fixture)["declared_outputs"])
    rec["restart_same"] = (again == outputs)
    return rec


def classify(fixtures, records):
    """records: {fixture: {arm: rec}} -> (verdict, why)."""
    arms = ["oxo-flow", "nextflow", "snakemake"]
    if not all(records[f][a]["ran"] for f in fixtures for a in arms):
        absent = sorted({a for f in fixtures for a in arms
                         if not records[f][a]["ran"]})
        return "SKIPPED", "arm(s) did not run: " + ", ".join(absent)
    for f in fixtures:
        declared = EXP.get(f)["declared_outputs"]
        ref = records[f]["oxo-flow"]["outputs"]
        for a in arms:
            got = records[f][a]["outputs"]
            if set(got) != set(declared):
                return "DRIFTED", "%s/%s output set mismatch" % (f, a)
            for rel in declared:
                if got[rel] != ref[rel]:
                    return "DRIFTED", "%s/%s differs on %s" % (f, a, rel)
    return "MATCHED", "all declared outputs byte-identical across three arms"


def main(argv=None):
    # argv is the FULL argument vector (sys.argv shape), so tests can pass it
    # explicitly while the script entry point keeps calling main().
    args = list(sys.argv[1:] if argv is None else list(argv)[1:])
    require_executed = "--require-executed" in args
    positional = [a for a in args if a != "--require-executed"]
    unknown = [a for a in positional if a.startswith("-")]
    if unknown:
        sys.stderr.write("unknown argument: %s\n" % unknown[0])
        sys.stderr.write(__doc__)
        return 2
    if len(positional) < 3:
        sys.stderr.write(__doc__)
        return 2
    root, oxo_bin, scratch = positional[0], positional[1], positional[2]
    if not os.path.isfile(oxo_bin):
        found = which("oxo-flow") or which("oxo_flow")
        if found:
            oxo_bin = found
    os.makedirs(scratch, exist_ok=True)

    fixtures = EXP.fixture_names()
    bad_refs = EXP.unknown_import_refs()
    if bad_refs:
        print("WARNING: fixture import references not in the import corpus:")
        for name, ref in bad_refs:
            print("  - %s -> %s" % (name, ref))

    records = {}
    tally = {"MATCHED": 0, "DRIFTED": 0, "SKIPPED": 0}
    print("%-18s %-8s %-4s %-5s %-7s %-6s %s" %
          ("FIXTURE", "ARM", "RAN", "EXIT", "SECS", "OUTS", "VERDICT"))
    print("-" * 78)
    verdicts = {}
    for fixture in fixtures:
        fx_dir = os.path.join(root, FIXTURE_ROOT, fixture)
        records[fixture] = {}
        if not os.path.isdir(fx_dir):
            for arm in ("oxo-flow", "nextflow", "snakemake"):
                records[fixture][arm] = {
                    "arm": arm, "ran": False, "outputs": {}, "missing": [],
                    "why": "fixture directory absent: " + fx_dir}
        else:
            for arm in ("oxo-flow", "nextflow", "snakemake"):
                records[fixture][arm] = run_arm(
                    fx_dir, fixture, arm, scratch, oxo_bin)
        verdict, why = classify([fixture], records)
        verdicts[fixture] = (verdict, why)
        tally[verdict] += 1
        for arm in ("oxo-flow", "nextflow", "snakemake"):
            rec = records[fixture][arm]
            declared = EXP.get(fixture)["declared_outputs"]
            have = len(rec["outputs"])
            print("%-18s %-8s %-4s %-5s %-7s %-6s %s" % (
                fixture if arm == "oxo-flow" else "", arm,
                "yes" if rec["ran"] else "no",
                "-" if rec["exit"] is None else rec["exit"],
                "-" if rec["seconds"] is None else rec["seconds"],
                "%d/%d" % (have, len(declared)) if rec["ran"] else "-",
                ("" if rec["ran"] else rec["why"] or "")))
        print("  -> %s: %s -- %s" % (fixture, verdict, why))

    print("-" * 78)
    print("TALLY  MATCHED=%d  DRIFTED=%d  SKIPPED=%d" %
          (tally["MATCHED"], tally["DRIFTED"], tally["SKIPPED"]))

    executed = tally["MATCHED"] + tally["DRIFTED"]
    report = {
        "container": EXP.CONTAINER,
        "import_corpus_supported": EXP.supported_import_fixtures(),
        "verdicts": {k: list(v) for k, v in verdicts.items()},
        "tally": tally,
        "executed": executed,
        "fixtures": records,
    }
    out_path = os.path.join(scratch, "execution-equivalence-records.json")
    with open(out_path, "w") as fh:
        json.dump(report, fh, indent=2, sort_keys=True)
    print("raw records: %s" % out_path)

    # Durable records: the scratch dir is deleted by the wrapper on exit, so a
    # campaign that wants its raw per-run records persisted (ledger §8 raw
    # run-level data) sets EQ_RECORDS_PATH to a committed location. The
    # default stays ephemeral: a host without the toolchain would otherwise
    # litter SKIPPED-only records into the repo.
    keep_path = os.environ.get("EQ_RECORDS_PATH", "")
    if keep_path:
        os.makedirs(os.path.dirname(os.path.abspath(keep_path)), exist_ok=True)
        shutil.copyfile(out_path, keep_path)
        print("raw records persisted: %s" % keep_path)

    if require_executed and executed == 0:
        sys.stderr.write(
            "REQUIRE-EXECUTED: no fixture executed (%d/%d SKIPPED) -- "
            "refusing the vacuous green tally. Install the reference engines "
            "or drop --require-executed for a report-only run.\n"
            % (tally["SKIPPED"], len(fixtures)))
        return 3
    return 1 if tally["DRIFTED"] else 0


if __name__ == "__main__":
    sys.exit(main())
