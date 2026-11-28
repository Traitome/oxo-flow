#!/usr/bin/env python3
"""Build and check the machine-readable summary of the 2026-11-29 as-run
execution-equivalence evidence (#1445 L2b-2b).

The evidence directory (docs/superpowers/audits/data/execution-equivalence-2026-11-29/)
commits what used to be ephemeral:

  identity.json                         captured on the measurement host (host,
                                        engines, container, commit/binary, and
                                        the as-run instrument hashes)
  records-report-only.json              runner records, report-only run
  records-strict-require-executed.json  runner records, gate run
  run-report-only.log / .rc             console transcript and true exit code
  run-strict-require-executed.log / .rc  console transcript and true exit code

This script derives `evidence.json` from those files plus the recorded as-run
instrument hashes and deterministic hashes of the fixtures in the tree, and
`--check` re-derives and compares it. HARD RULE: never fabricate a
measurement -- every input is
required and every executed arm must have run to exit 0 with the same
declared-output SHA-256 set in all three engines; anything else is an error,
not a silent pass.

Usage:
  execution_equivalence_evidence.py --write <repo_root> <evidence_dir>
  execution_equivalence_evidence.py --check <repo_root> <evidence_dir>
"""
import hashlib
import json
import os
import sys

SCHEMA = "oxo-flow.execution-equivalence-evidence/v1"
FIXTURE_ROOT = "tests/fixtures/execution-equivalence"
INSTRUMENT = {
    "wrapper": "scripts/execution-equivalence.sh",
    "runner": "scripts/execution_equivalence_run.py",
    "truth_table": "scripts/execution_equivalence_expectations.py",
}
FIXTURES = ["rnaseq_chain", "qc_stats", "expand_filter"]
ARMS = ["oxo-flow", "nextflow", "snakemake"]
RUNS = {
    "report_only": {
        "records": "records-report-only.json",
        "log": "run-report-only.log",
        "rc": "run-report-only.rc",
    },
    "strict_require_executed": {
        "records": "records-strict-require-executed.json",
        "log": "run-strict-require-executed.log",
        "rc": "run-strict-require-executed.rc",
        "flags": ["--strict", "--require-executed"],
    },
}
# Built without spelling the absolute prefixes literally, so this source file
# would also stay clean if it ever moved back under the scanned evidence tree.
FORBIDDEN_PATH_MARKERS = tuple("/" + part + "/" for part in ("home", "Users"))


def sha256_bytes(data):
    return hashlib.sha256(data).hexdigest()


def read_bytes(path):
    with open(path, "rb") as fh:
        return fh.read()


def read_text(path):
    with open(path, encoding="utf-8", errors="replace") as fh:
        return fh.read()


def sha256_file(path):
    return sha256_bytes(read_bytes(path))


def read_json(path):
    with open(path) as fh:
        return json.load(fh)


def fixture_manifest(root):
    """path\\0content over every fixture file, repo-relative sorted paths.

    This is the same algorithm the 2026-11-21 report used for
    `case_manifest_sha256` (18 files, hash 83a1b7e6...).
    """
    base = os.path.join(root, FIXTURE_ROOT)
    files = []
    for dirpath, _dirnames, filenames in os.walk(base):
        for name in filenames:
            files.append(os.path.relpath(os.path.join(dirpath, name), root))
    files.sort()
    digest = hashlib.sha256()
    per_file = {}
    for rel in files:
        data = read_bytes(os.path.join(root, rel))
        digest.update(rel.encode())
        digest.update(b"\0")
        digest.update(data)
        per_file[rel] = sha256_bytes(data)
    return digest.hexdigest(), per_file


def fixture_inputs(root):
    """Declared fixture inputs (identical bytes across the three fixtures)."""
    out = {}
    for fixture in FIXTURES:
        for sample in ("s1", "s2", "s3"):
            rel = "%s/%s/data/%s.fastq" % (FIXTURE_ROOT, fixture, sample)
            path = os.path.join(root, rel)
            if not os.path.isfile(path):
                raise SystemExit("missing fixture input: %s" % rel)
            out[rel] = sha256_file(path)
    return out


def load_records(evdir, run):
    path = os.path.join(evdir, RUNS[run]["records"])
    if not os.path.isfile(path):
        raise SystemExit("missing raw records: %s" % path)
    return path, read_json(path)


def read_rc(evdir, run):
    path = os.path.join(evdir, RUNS[run]["rc"])
    if not os.path.isfile(path):
        raise SystemExit("missing exit-code record: %s" % path)
    text = read_text(path).strip()
    try:
        return int(text)
    except ValueError:
        raise SystemExit("unparseable exit-code record: %s (%r)"
                         % (path, text))


def verify_records(records, label):
    """Every arm ran, restarted to identical outputs, and all arms agree.

    Raises SystemExit on any violation: evidence is only ever built from a
    genuinely executed MATCHED campaign.
    """
    tally = records.get("tally", {})
    if tally != {"MATCHED": len(FIXTURES), "DRIFTED": 0, "SKIPPED": 0}:
        raise SystemExit("%s: refusing non-MATCHED tally %r" % (label, tally))
    if records.get("executed") != len(FIXTURES):
        raise SystemExit("%s: executed=%r, expected %d"
                         % (label, records.get("executed"), len(FIXTURES)))
    for fixture in FIXTURES:
        arms = records["fixtures"][fixture]
        ref = None
        for arm in ARMS:
            rec = arms[arm]
            if not rec.get("ran"):
                raise SystemExit("%s: %s/%s did not run: %s"
                                 % (label, fixture, arm, rec.get("why")))
            if rec.get("exit") != 0:
                raise SystemExit("%s: %s/%s exit %r"
                                 % (label, fixture, arm, rec.get("exit")))
            if rec.get("restart_exit") != 0 or rec.get("restart_same") is not True:
                raise SystemExit("%s: %s/%s restart probe failed: %r/%r"
                                 % (label, fixture, arm,
                                    rec.get("restart_exit"),
                                    rec.get("restart_same")))
            if ref is None:
                ref = rec["outputs"]
            elif rec["outputs"] != ref:
                raise SystemExit("%s: %s/%s outputs differ"
                                 % (label, fixture, arm))
        verdict = records["verdicts"][fixture]
        if verdict[0] != "MATCHED":
            raise SystemExit("%s: %s verdict %r" % (label, fixture, verdict))


def recorded_instrument(identity):
    """The as-run instrument hashes captured in identity.json.

    They are recorded data, NOT recomputed from the current tree: the harness
    may legitimately evolve after a campaign (as it did between 2026-11-21 and
    2026-11-22), so comparing today's files against the as-run hashes would
    either fail for no reason or invite re-labelling a new instrument as the
    old one. The source commit binds them; the optional history check in
    eval/scripts/test_execution_evidence.py verifies them against that commit
    when the checkout has it.
    """
    recorded = identity.get("instrument") or {}
    instrument = {}
    for name, rel in INSTRUMENT.items():
        entry = recorded.get(name) or {}
        if entry.get("path") != rel:
            raise SystemExit("identity instrument %s path %r != %r"
                             % (name, entry.get("path"), rel))
        sha = entry.get("sha256", "")
        if len(sha) != 64 or any(c not in "0123456789abcdef" for c in sha):
            raise SystemExit("identity instrument %s has bad sha256 %r"
                             % (name, sha))
        instrument[name] = {"path": rel, "sha256": sha}
    unknown = sorted(set(recorded) - set(INSTRUMENT))
    if unknown:
        raise SystemExit("identity carries unknown instrument entries: %s"
                         % ", ".join(unknown))
    return instrument


def build(root, evdir):
    identity_path = os.path.join(evdir, "identity.json")
    if not os.path.isfile(identity_path):
        raise SystemExit("missing host identity: %s" % identity_path)
    identity_text = read_text(identity_path)
    for marker in FORBIDDEN_PATH_MARKERS:
        if marker in identity_text:
            raise SystemExit("identity.json: unsanitized host path marker %r"
                             % marker)
    identity = read_json(identity_path)
    if identity.get("source_tree_dirty") is not False:
        raise SystemExit("measurement tree was dirty; refusing to bind "
                         "evidence to a commit")
    commit = identity.get("oxo_flow_commit", "")
    if len(commit) != 40 or any(c not in "0123456789abcdef" for c in commit):
        raise SystemExit("bad source commit: %r" % commit)

    manifest_sha, fixture_files = fixture_manifest(root)
    inputs = fixture_inputs(root)

    instrument = recorded_instrument(identity)

    runs = {}
    tallies = {}
    verdicts = {}
    executed = set()
    for run, spec in RUNS.items():
        records_path, records = load_records(evdir, run)
        records_text = read_text(records_path)
        for marker in FORBIDDEN_PATH_MARKERS:
            if marker in records_text:
                raise SystemExit("%s: unsanitized host path marker %r"
                                 % (spec["records"], marker))
        verify_records(records, run)
        rc = read_rc(evdir, run)
        if rc != 0:
            raise SystemExit("%s: true exit code %d, expected 0" % (run, rc))
        log_path = os.path.join(evdir, spec["log"])
        if not os.path.isfile(log_path):
            raise SystemExit("missing transcript: %s" % log_path)
        text = read_text(log_path)
        for marker in FORBIDDEN_PATH_MARKERS:
            if marker in text:
                raise SystemExit("%s: unsanitized host path marker %r"
                                 % (spec["log"], marker))
        runs[run] = {
            "command": identity.get("commands", {}).get(run),
            "flags": spec.get("flags", []),
            "exit": rc,
            "records": spec["records"],
            "records_sha256": sha256_file(records_path),
            "transcript": spec["log"],
            "transcript_sha256": sha256_file(log_path),
        }
        tallies[run] = records["tally"]
        verdicts[run] = {k: list(v) for k, v in records["verdicts"].items()}
        executed.update(k for k, v in records["verdicts"].items()
                        if v[0] == "MATCHED")

    evidence = {
        "schema": SCHEMA,
        "campaign": "#1445 L2b-2b as-run re-measurement of the #1304 "
                    "execution-equivalence triplet",
        "measured_on": identity.get("measured_on"),
        "measured_at_utc": identity.get("measured_at_utc"),
        "source_commit": identity["oxo_flow_commit"],
        "source_tree_dirty": identity.get("source_tree_dirty"),
        "oxo_flow_version": identity["oxo_flow_version"],
        "binary_sha256": identity["oxo_flow_binary_sha256"],
        "instrument": instrument,
        "fixture_manifest_sha256": manifest_sha,
        "fixture_files": fixture_files,
        "input_sha256": inputs,
        "host": identity["host"],
        "engines": identity["engines"],
        "container": identity["container"],
        "runs": runs,
        "tally": tallies,
        "verdicts": verdicts,
        "executed_fixtures": sorted(executed),
    }
    return evidence


def check(root, evdir):
    path = os.path.join(evdir, "evidence.json")
    if not os.path.isfile(path):
        raise SystemExit("missing evidence.json: %s" % path)
    committed = read_json(path)
    recomputed = build(root, evdir)
    if committed != recomputed:
        keys = sorted(set(committed) | set(recomputed))
        diff = [k for k in keys if committed.get(k) != recomputed.get(k)]
        raise SystemExit("evidence drift on: %s" % ", ".join(diff))
    return True


def main(argv):
    if len(argv) != 4 or argv[1] not in ("--write", "--check"):
        sys.stderr.write(__doc__)
        return 2
    mode, root, evdir = argv[1], argv[2], argv[3]
    if mode == "--check":
        check(root, evdir)
        print("evidence check OK: %s" % os.path.join(evdir, "evidence.json"))
        return 0
    evidence = build(root, evdir)
    out = os.path.join(evdir, "evidence.json")
    with open(out, "w") as fh:
        json.dump(evidence, fh, indent=2, sort_keys=True)
        fh.write("\n")
    print("wrote %s" % out)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
