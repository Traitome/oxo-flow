#!/usr/bin/env python3
"""Analyze the #1445 L2a subtle-difference positive control.

The control workflow (scripts/cross-arch-provenance-subtle-control.oxoflow)
is run by the SAME arm harness as the frozen #1397 / #1166 campaign on two
native arms that share one multi-arch manifest-list digest. This script:

  * validates each arm's evidence (image digest, native host/container arch,
    checkpoint-recorded hashes == independently re-hashed outputs, a clean
    `provenance verify`, and an exact artifact set);
  * compares the per-artifact SHA-256 values across arms against the control
    manifest's expectations (expected-differ vs expected-identical);
  * optionally checks a repeat run per arm (within-arm determinism);
  * writes sanitized evidence (absolute paths and hostnames replaced) and a
    deterministic results JSON plus a unified diff of the divergent outputs.

A no-difference outcome and a control-inconsistent outcome (an
expected-identical companion differs) are both legitimate, reportable
results: the script records them, prints the label, and exits 0. Malformed or
inconsistent evidence (unreadable or mismatched checkpoints, a non-native
arm, an impossible identity, or a repeat run that disagrees within an arm)
exits 2. Nothing here enters the frozen governed corpus or its primary
endpoint.

Usage:
  python3 -I scripts/cross-arch-provenance-subtle-control-analyze.py \
      --arm-a <raw arm dir> --arm-b <raw arm dir> \
      [--repeat-a <raw dir>] [--repeat-b <raw dir>] \
      [--arm-a-recorded-dir <dir>] [--arm-b-recorded-dir <dir>] \
      [--repeat-a-recorded-dir <dir>] [--repeat-b-recorded-dir <dir>] \
      --evidence-out docs/superpowers/audits/data/crossarch-subtle-control-2026-11-29
"""

import argparse
import difflib
import hashlib
import json
import re
import sys
from pathlib import Path

SCRIPT_DIR = Path(__file__).resolve().parent
REPO_ROOT = SCRIPT_DIR.parent
DEFAULT_MANIFEST = SCRIPT_DIR / "cross-arch-provenance-subtle-control-corpus.json"
FORMAT = "oxo-flow.crossarch-subtle-control-results/v1"
PATH_MARKERS = ("/Users/", "/home/", "/private/", "file:///")
LIMITATIONS = [
    "One host pair and one pinned image digest; the control demonstrates "
    "detection only for the probed libm/tooling paths.",
    "The control is outside the frozen governed corpus and is not a "
    "population-precision measurement.",
    "A detected difference shows the harness can detect this particular "
    "subtle difference; it does not establish which architecture is correct.",
]


def sha256_file(path):
    with open(path, "rb") as handle:
        return hashlib.sha256(handle.read()).hexdigest()


def read_kv(path):
    out = {}
    with open(path, encoding="utf-8") as handle:
        for line in handle:
            match = re.match(r"^([a-z0-9._-]+):\s*(.*)$", line.rstrip("\n"))
            if match:
                out[match.group(1)] = match.group(2)
    return out


def read_sha256sum(path):
    out = {}
    with open(path, encoding="utf-8") as handle:
        for line in handle:
            parts = line.split()
            if len(parts) == 2:
                out[parts[1]] = parts[0]
    return out


def first_existing(*paths):
    for path in paths:
        if path.is_file():
            return path
    raise FileNotFoundError(paths[0])


def display_path(path, repo_root):
    """Repo-relative when inside the repo, else the bare basename."""
    try:
        return str(Path(path).resolve().relative_to(Path(repo_root).resolve()))
    except ValueError:
        return Path(path).name


def normalize_arch(value):
    return {
        "arm64": "aarch64",
        "aarch64": "aarch64",
        "x86_64": "x86_64",
        "amd64": "x86_64",
    }.get((value or "").lower(), value)


class InvalidEvidence(SystemExit):
    """Malformed or inconsistent evidence: print the reason and exit 2."""

    def __init__(self, message):
        print("invalid control evidence: %s" % message, file=sys.stderr)
        super().__init__(2)


def load_arm(arm_dir, stem, manifest, label, recorded_dir=None):
    """Load one arm's evidence.

    `recorded_dir` is the directory path the arm harness used on the host
    that produced the evidence. It defaults to `arm_dir`; override it when
    the evidence was copied from another host (the checkpoint records the
    remote absolute paths, which sanitization must replace).
    """
    input_dir = Path(recorded_dir if recorded_dir else arm_dir).absolute()
    arm_dir = Path(arm_dir).resolve()
    try:
        identity = read_kv(
            first_existing(
                arm_dir / "identity.txt", arm_dir / "identity.sanitized.txt"
            )
        )
        container = read_kv(
            first_existing(
                arm_dir / "container.txt", arm_dir / "container.sanitized.txt"
            )
        )
        with open(
            first_existing(
                arm_dir / ("%s.checkpoint.json" % stem),
                arm_dir / ("%s.checkpoint.sanitized.json" % stem),
            ),
            encoding="utf-8",
        ) as handle:
            checkpoint = json.load(handle)
        with open(
            first_existing(
                arm_dir / ("%s.verify.json" % stem),
                arm_dir / ("%s.verify.sanitized.json" % stem),
            ),
            encoding="utf-8",
        ) as handle:
            verify = json.load(handle)["verify"]
        independent = read_sha256sum(arm_dir / ("%s.artifacts.sha256" % stem))
    except (OSError, KeyError, ValueError) as exc:
        raise InvalidEvidence("%s evidence is unreadable: %s" % (label, exc))

    if not isinstance(checkpoint, dict) or not isinstance(
        checkpoint.get("checksums", {}), dict
    ):
        raise InvalidEvidence("%s checkpoint is malformed" % label)
    if not isinstance(verify, dict):
        raise InvalidEvidence("%s verify output is malformed" % label)

    recorded = {}
    for path, digest in checkpoint.get("checksums", {}).items():
        if not digest.startswith("sha256:"):
            raise InvalidEvidence("%s checkpoint checksum is not sha256: %r" % (label, digest))
        recorded["%s/%s" % (stem, path.lstrip("./"))] = digest[len("sha256:"):]

    expected_artifacts = set(manifest["artifacts"])
    if set(recorded) != expected_artifacts:
        raise InvalidEvidence(
            "%s checkpoint artifacts differ from the control manifest: "
            "only_recorded=%r only_manifest=%r"
            % (
                label,
                sorted(set(recorded) - expected_artifacts),
                sorted(expected_artifacts - set(recorded)),
            )
        )
    if recorded != independent:
        changed = sorted(
            key for key in set(recorded) & set(independent)
            if recorded[key] != independent[key]
        )
        raise InvalidEvidence(
            "%s checkpoint-vs-independent hashes differ: changed=%r "
            "only_recorded=%r only_independent=%r"
            % (
                label,
                changed,
                sorted(set(recorded) - set(independent)),
                sorted(set(independent) - set(recorded)),
            )
        )
    if verify.get("mismatched") != 0 or verify.get("missing") != 0:
        raise InvalidEvidence(
            "%s provenance verify mismatched=%r missing=%r"
            % (label, verify.get("mismatched"), verify.get("missing"))
        )
    if len(verify.get("entries", [])) != len(expected_artifacts):
        raise InvalidEvidence(
            "%s provenance verify has %d entries, expected %d"
            % (label, len(verify.get("entries", [])), len(expected_artifacts))
        )

    image = manifest["image"]
    if container.get("manifest-list-digest") != image["manifest_list_digest"]:
        raise InvalidEvidence(
            "%s manifest-list digest %r != frozen %r"
            % (label, container.get("manifest-list-digest"), image["manifest_list_digest"])
        )
    if container.get("image-src") != image["ref"]:
        raise InvalidEvidence(
            "%s image-src %r != frozen %r"
            % (label, container.get("image-src"), image["ref"])
        )
    if container.get("staged-tag") != image["staged_tag"]:
        raise InvalidEvidence(
            "%s staged-tag %r != frozen %r"
            % (label, container.get("staged-tag"), image["staged_tag"])
        )
    if identity.get("platform") != container.get("platform"):
        raise InvalidEvidence(
            "%s identity platform %r != container platform %r"
            % (label, identity.get("platform"), container.get("platform"))
        )
    host_arch = normalize_arch(identity.get("host-arch"))
    container_arch = container.get("container-arch")
    if not host_arch or host_arch != container_arch:
        raise InvalidEvidence(
            "%s host-arch %r normalizes to %r but container-arch is %r "
            "(native execution required)"
            % (label, identity.get("host-arch"), host_arch, container_arch)
        )
    if identity.get("engine-dirty") != "0":
        raise InvalidEvidence(
            "%s engine-dirty=%r; the control workflow tree must be clean"
            % (label, identity.get("engine-dirty"))
        )

    return {
        "dir": arm_dir,
        "input_dir": input_dir,
        "stem": stem,
        "identity": identity,
        "container": container,
        "checkpoint": checkpoint,
        "verify": verify,
        "artifacts": recorded,
        "host_arch": host_arch,
        "label": label,
    }


def read_output(arm, artifact):
    """Read one produced artifact from a raw arm or a sanitized evidence dir."""
    path = arm["dir"] / "work" / artifact
    if not path.exists():
        path = arm["dir"] / arm["stem"] / Path(artifact).name
    return path.read_text(encoding="utf-8", errors="replace")


def compare_runs(primary, repeat, manifest, label):
    """Return the repeat run's per-artifact hashes, or None without a repeat."""
    if repeat is None:
        return None
    differing = [
        name for name in manifest["artifacts"]
        if primary["artifacts"].get(name) != repeat["artifacts"].get(name)
    ]
    if differing:
        raise InvalidEvidence(
            "%s repeat run artifacts differ within the same arm: %r"
            % (label, sorted(differing))
        )
    return {
        name: repeat["artifacts"][name] for name in sorted(manifest["artifacts"])
    }


def sanitize_text(text, replacements, hostname, context):
    for old, new in replacements:
        if old:
            text = text.replace(old, new)
    if hostname:
        text = text.replace(hostname, "<redacted>")
    for marker in PATH_MARKERS:
        if marker in text:
            raise InvalidEvidence(
                "%s still contains the absolute-path marker %r after "
                "sanitization" % (context, marker)
            )
    return text


def arm_replacements(arm, repo_root, remote_repo):
    """Longest prefixes first so the work dir wins over its parent.

    Both the raw absolute path and its resolved form are included: macOS
    temp paths resolve /var to /private/var, and the engine records the path
    it was given, not the resolved one.
    """
    dirs = {str(arm["dir"]), str(arm["input_dir"])}
    pairs = []
    for directory in sorted(dirs, key=len, reverse=True):
        pairs.append((directory + "/work", "<WORK_DIR>"))
        pairs.append((directory, "<ARM_DIR>"))
    pairs.append((str(repo_root), "<REPO_ROOT>"))
    if remote_repo:
        pairs.append((str(remote_repo), "<REPO_ROOT>"))
    return sorted(pairs, key=lambda pair: len(pair[0]), reverse=True)


def write_sanitized_evidence(arm, evidence_out, name, stem, repo_root, remote_repo):
    out_dir = evidence_out / name
    out_dir.mkdir(parents=True, exist_ok=True)
    replacements = arm_replacements(arm, repo_root, remote_repo)
    hostname = arm["identity"].get("hostname", "")

    for filename, target in (
        ("identity.txt", "identity.sanitized.txt"),
        ("container.txt", "container.sanitized.txt"),
    ):
        text = (arm["dir"] / filename).read_text(encoding="utf-8")
        out_dir.joinpath(target).write_text(
            sanitize_text(text, replacements, hostname, target), encoding="utf-8"
        )
    for filename, target in (
        ("%s.checkpoint.json" % stem, "%s.checkpoint.sanitized.json" % stem),
        ("%s.verify.json" % stem, "%s.verify.sanitized.json" % stem),
    ):
        text = (arm["dir"] / filename).read_text(encoding="utf-8")
        out_dir.joinpath(target).write_text(
            sanitize_text(text, replacements, hostname, target), encoding="utf-8"
        )
    for filename in ("%s.artifacts.sha256" % stem, "%s.rows.tsv" % stem):
        text = (arm["dir"] / filename).read_text(encoding="utf-8")
        out_dir.joinpath(filename).write_text(
            sanitize_text(text, replacements, hostname, filename), encoding="utf-8"
        )
    # Mirror the work-dir layout (`<stem>/<artifact>`) so the committed
    # `<stem>.artifacts.sha256` verifies from the arm directory with
    # `shasum -a 256 -c`.
    artifacts_dir = out_dir / stem
    artifacts_dir.mkdir(exist_ok=True)
    for artifact in sorted(arm["artifacts"]):
        source = arm["dir"] / "work" / artifact
        text = source.read_text(encoding="utf-8", errors="replace")
        artifacts_dir.joinpath(Path(artifact).name).write_text(
            sanitize_text(text, replacements, hostname, artifact), encoding="utf-8"
        )


def build_results(manifest, manifest_path, arm_a, arm_b, repeat_a, repeat_b,
                  repo_root, remote_repo, harness_path=None):
    workflow_path = repo_root / manifest["workflow"]["file"]
    if not workflow_path.is_file():
        raise InvalidEvidence("control workflow is missing: %s" % workflow_path)
    workflow_hash = "sha256:" + sha256_file(workflow_path)
    for label, arm in (("arm_a", arm_a), ("arm_b", arm_b)):
        checkpoint = arm["checkpoint"]
        if workflow_path.name not in checkpoint.get("workflow_path", ""):
            raise InvalidEvidence(
                "%s did not execute the control workflow %s" % (label, workflow_path)
            )
        if checkpoint.get("workflow_content_hash") != workflow_hash:
            raise InvalidEvidence(
                "%s executed workflow content %r, expected %s"
                % (label, checkpoint.get("workflow_content_hash"), workflow_hash)
            )
        if checkpoint.get("workflow_git_dirty") is not False:
            raise InvalidEvidence(
                "%s workflow_git_dirty=%r; the control workflow must be clean"
                % (label, checkpoint.get("workflow_git_dirty"))
            )
    if arm_a["host_arch"] == arm_b["host_arch"]:
        raise InvalidEvidence(
            "both arms report host architecture %r; a native cross-architecture "
            "contrast needs two architectures" % arm_a["host_arch"]
        )

    rows = []
    for artifact, expectation in sorted(manifest["artifacts"].items()):
        ha = arm_a["artifacts"][artifact]
        hb = arm_b["artifacts"][artifact]
        identical = ha == hb
        if expectation == "expected-differ":
            outcome = (
                "differs (as designed)"
                if not identical
                else "identical (no subtle difference found)"
            )
        elif expectation == "expected-identical":
            outcome = (
                "identical (as designed)"
                if identical
                else "UNEXPECTED (expected-identical companion differs)"
            )
        else:
            raise InvalidEvidence("unknown artifact expectation %r" % expectation)
        rows.append(
            {
                "artifact": artifact,
                "expectation": expectation,
                "arm_a_sha256": ha,
                "arm_b_sha256": hb,
                "identical": identical,
                "outcome": outcome,
            }
        )

    expected_differ = [
        row for row in rows if row["expectation"] == "expected-differ"
    ]
    expected_identical = [
        row for row in rows if row["expectation"] == "expected-identical"
    ]
    detected = any(not row["identical"] for row in expected_differ)
    all_expected_differing_detected = all(
        not row["identical"] for row in expected_differ
    )
    companion_stable = all(row["identical"] for row in expected_identical)
    unexpected = [row["artifact"] for row in rows if row["outcome"].startswith("UNEXPECTED")]
    if unexpected:
        label = "control-inconsistent"
    elif not detected:
        label = "no-subtle-difference-detected"
    else:
        label = "subtle-difference-detected"

    diff_lines = []
    for row in expected_differ:
        if row["identical"]:
            continue
        try:
            a_lines = read_output(arm_a, row["artifact"]).splitlines()
            b_lines = read_output(arm_b, row["artifact"]).splitlines()
        except OSError as exc:
            raise InvalidEvidence(
                "cannot read a produced artifact for %s: %s"
                % (row["artifact"], exc)
            )
        diff_lines.extend(
            difflib.unified_diff(
                a_lines,
                b_lines,
                fromfile="arm-a/%s" % Path(row["artifact"]).name,
                tofile="arm-b/%s" % Path(row["artifact"]).name,
                lineterm="",
                n=2,
            )
        )
    diff_text = "\n".join(diff_lines) + ("\n" if diff_lines else "")

    repeat_a_hashes = compare_runs(arm_a, repeat_a, manifest, "arm_a")
    repeat_b_hashes = compare_runs(arm_b, repeat_b, manifest, "arm_b")

    def arm_summary(arm):
        identity = arm["identity"]
        container = arm["container"]
        return {
            "host_arch": arm["host_arch"],
            "container_arch": container.get("container-arch"),
            "platform": container.get("platform"),
            "cpu_model": identity.get("cpu-model"),
            "nproc": identity.get("nproc"),
            "docker_version": identity.get("docker-version"),
            "docker_server": identity.get("docker-server"),
            "kernel": identity.get("kernel"),
            "os_release": identity.get("os-release"),
            "oxo_flow": identity.get("oxo-flow"),
            "binary_sha256": identity.get("binary-sha256"),
            "engine_commit": identity.get("engine-commit"),
            "engine_dirty": identity.get("engine-dirty"),
            "date_utc": identity.get("date-utc"),
            "image_src": container.get("image-src"),
            "manifest_list_digest": container.get("manifest-list-digest"),
            "image_arch": container.get("image-arch"),
        }

    results = {
        "format": FORMAT,
        "issue": "epic #1445 L2a",
        "control": manifest["control"],
        "control_manifest": display_path(manifest_path, repo_root),
        "control_manifest_sha256": sha256_file(manifest_path),
        "control_workflow": manifest["workflow"]["file"],
        "control_workflow_sha256": sha256_file(workflow_path),
        "harness_script": (
            display_path(harness_path, repo_root)
            if harness_path is not None
            else None
        ),
        "harness_script_sha256": (
            sha256_file(harness_path) if harness_path is not None else None
        ),
        "outside_frozen_corpus": True,
        "primary_endpoint_affected": False,
        "arms": {
            "arm_a": arm_summary(arm_a),
            "arm_b": arm_summary(arm_b),
        },
        "repeat_consistency": {
            "arm_a_identical_to_run1": repeat_a is not None,
            "arm_b_identical_to_run1": repeat_b is not None,
            "arm_a_repeat_sha256": repeat_a_hashes,
            "arm_b_repeat_sha256": repeat_b_hashes,
        },
        "artifacts": rows,
        "outcome": {
            "result_label": label,
            "subtle_difference_detected": detected,
            "all_expected_differing_artifacts_differ": all_expected_differing_detected,
            "expected_identical_companion_identical": companion_stable,
            "unexpected_artifacts": unexpected,
            "divergent_artifacts": [
                row["artifact"] for row in expected_differ if not row["identical"]
            ],
        },
        "diff_file": "subtle-control.diff.txt",
        "limitations": LIMITATIONS,
    }
    return results, diff_text


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--arm-a", required=True)
    parser.add_argument("--arm-b", required=True)
    parser.add_argument(
        "--arm-a-recorded-dir",
        default=None,
        help="arm A's directory path as recorded in its checkpoint (default: --arm-a)",
    )
    parser.add_argument(
        "--arm-b-recorded-dir",
        default=None,
        help="arm B's directory path as recorded in its checkpoint (default: --arm-b)",
    )
    parser.add_argument("--repeat-a", default=None)
    parser.add_argument("--repeat-b", default=None)
    parser.add_argument(
        "--repeat-a-recorded-dir",
        default=None,
        help="arm A repeat's recorded path (default: --repeat-a)",
    )
    parser.add_argument(
        "--repeat-b-recorded-dir",
        default=None,
        help="arm B repeat's recorded path (default: --repeat-b)",
    )
    parser.add_argument("--control-manifest", default=str(DEFAULT_MANIFEST))
    parser.add_argument("--repo-root", default=str(REPO_ROOT))
    parser.add_argument("--remote-repo", default=None)
    parser.add_argument(
        "--harness",
        default=None,
        help="arm harness script actually executed (its SHA-256 is recorded)",
    )
    parser.add_argument(
        "--evidence-out",
        default="docs/superpowers/audits/data/crossarch-subtle-control-2026-11-29",
    )
    args = parser.parse_args(argv)

    manifest_path = Path(args.control_manifest)
    try:
        with open(manifest_path, encoding="utf-8") as handle:
            manifest = json.load(handle)
    except (OSError, ValueError) as exc:
        raise InvalidEvidence("control manifest is unreadable: %s" % exc)
    if manifest.get("format") != "oxo-flow.crossarch-subtle-control/v1":
        raise InvalidEvidence("unsupported control manifest format")
    try:
        stem = manifest["workflow"]["stem"]
        manifest["workflow"]["file"]
        manifest["image"]["ref"]
        manifest["image"]["manifest_list_digest"]
        manifest["image"]["staged_tag"]
        artifacts = manifest["artifacts"]
    except (KeyError, TypeError) as exc:
        raise InvalidEvidence("control manifest is missing required keys: %s" % exc)
    if not isinstance(artifacts, dict) or not artifacts:
        raise InvalidEvidence("control manifest declares no artifact expectations")
    repo_root = Path(args.repo_root).resolve()
    remote_repo = args.remote_repo

    arm_a = load_arm(
        args.arm_a, stem, manifest, "arm_a", recorded_dir=args.arm_a_recorded_dir
    )
    arm_b = load_arm(
        args.arm_b, stem, manifest, "arm_b", recorded_dir=args.arm_b_recorded_dir
    )
    repeat_a = (
        load_arm(
            args.repeat_a,
            stem,
            manifest,
            "arm_a_repeat",
            recorded_dir=args.repeat_a_recorded_dir,
        )
        if args.repeat_a
        else None
    )
    repeat_b = (
        load_arm(
            args.repeat_b,
            stem,
            manifest,
            "arm_b_repeat",
            recorded_dir=args.repeat_b_recorded_dir,
        )
        if args.repeat_b
        else None
    )

    results, diff_text = build_results(
        manifest,
        manifest_path,
        arm_a,
        arm_b,
        repeat_a,
        repeat_b,
        repo_root,
        remote_repo,
        harness_path=Path(args.harness) if args.harness else None,
    )

    evidence_out = Path(args.evidence_out)
    evidence_out.mkdir(parents=True, exist_ok=True)
    write_sanitized_evidence(
        arm_a,
        evidence_out,
        "arm-a-%s" % arm_a["host_arch"],
        stem,
        repo_root,
        remote_repo,
    )
    write_sanitized_evidence(
        arm_b,
        evidence_out,
        "arm-b-%s" % arm_b["host_arch"],
        stem,
        repo_root,
        remote_repo,
    )
    for repeat, prefix in ((repeat_a, "arm-a"), (repeat_b, "arm-b")):
        if repeat is not None:
            write_sanitized_evidence(
                repeat,
                evidence_out,
                "%s-%s-repeat" % (prefix, repeat["host_arch"]),
                stem,
                repo_root,
                remote_repo,
            )
    (evidence_out / "subtle-control.diff.txt").write_text(diff_text, encoding="utf-8")
    results_path = evidence_out / "subtle-control-results.json"
    results_path.write_text(
        json.dumps(results, indent=2, sort_keys=True) + "\n", encoding="utf-8"
    )
    print("result: %s" % results["outcome"]["result_label"])
    for row in results["artifacts"]:
        print("%s: %s" % (row["artifact"], row["outcome"]))
    print("wrote %s" % results_path)
    return 0


if __name__ == "__main__":
    sys.exit(main())
