#!/usr/bin/env python3
"""Capture the measurement-host identity for the 2026-11-29 as-run evidence.

Writes identity.json into the evidence directory. Host paths are sanitized:
the engine wrappers and scratch live under /tmp, the host is named by its
campaign alias, and no IP address, hostname, or account path is recorded.
The source commit and binary SHA-256 bind the measurement to the tree.

Usage:
  execution_equivalence_identity.py <repo_root> <evidence_dir> \\
      <nextflow_bin> <snakemake_bin> <snakemake_container>
"""
import datetime
import hashlib
import importlib.util
import json
import os
import platform
import subprocess
import sys


def run(argv):
    p = subprocess.run(argv, capture_output=True, text=True)
    return (p.stdout or "") + (p.stderr or "")


def first_line(text):
    lines = [ln.strip() for ln in (text or "").splitlines() if ln.strip()]
    return lines[0] if lines else None


def sha256_file(path):
    h = hashlib.sha256()
    with open(path, "rb") as fh:
        for chunk in iter(lambda: fh.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def cpu_model():
    try:
        with open("/proc/cpuinfo") as fh:
            for line in fh:
                if line.startswith("model name"):
                    return line.split(":", 1)[1].strip()
    except OSError:
        pass
    return platform.processor() or None


def mem_total_kib():
    try:
        with open("/proc/meminfo") as fh:
            for line in fh:
                if line.startswith("MemTotal:"):
                    return int(line.split()[1])
    except OSError:
        pass
    return None


def os_pretty_name():
    try:
        with open("/etc/os-release") as fh:
            for line in fh:
                if line.startswith("PRETTY_NAME="):
                    return line.split("=", 1)[1].strip().strip('"')
    except OSError:
        pass
    return platform.platform()


# The exact instrument that produced the measurement. Its hashes are captured
# here at run time and later read back by execution_equivalence_evidence.py:
# the harness may legitimately evolve, so a future tree must never be compared
# against these values as if it were the as-run instrument.
INSTRUMENT = {
    "wrapper": "scripts/execution-equivalence.sh",
    "runner": "scripts/execution_equivalence_run.py",
    "truth_table": "scripts/execution_equivalence_expectations.py",
}


def pinned_container(repo):
    path = os.path.join(repo, "scripts", "execution_equivalence_expectations.py")
    spec = importlib.util.spec_from_file_location("eq_expect", path)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod.CONTAINER


def instrument_hashes(repo):
    out = {}
    for name, rel in INSTRUMENT.items():
        path = os.path.join(repo, rel)
        if not os.path.isfile(path):
            raise SystemExit("missing instrument file: %s" % rel)
        out[name] = {"path": rel, "sha256": sha256_file(path)}
    return out


def main(argv):
    if len(argv) != 6:
        sys.stderr.write(__doc__)
        return 2
    repo, evdir, nxf, smk, container = argv[1:6]
    out = os.path.join(evdir, "identity.json")
    if os.path.exists(out):
        raise SystemExit("refusing to overwrite existing identity.json")

    binary = os.path.join(repo, "target", "debug", "oxo-flow")
    if not os.path.isfile(binary):
        raise SystemExit("missing oxo-flow binary: %s" % binary)
    status = run(["git", "-C", repo, "status", "--porcelain"]).strip()
    nxf_out = run([nxf, "-version"])
    nxf_version = next((ln.strip() for ln in nxf_out.splitlines()
                        if "version" in ln.lower()), first_line(nxf_out))
    pinned = pinned_container(repo)
    image_id = first_line(run([
        "docker", "image", "inspect", pinned,
        "--format", "{{.Id}}"]))

    # The campaign date is the operator's local date (the host clock may still
    # be on the previous UTC day); the exact UTC timestamp is recorded too.
    measured_on = (os.environ.get("EQ_CAMPAIGN_DATE")
                   or datetime.datetime.now(datetime.timezone.utc)
                   .strftime("%Y-%m-%d"))
    identity = {
        "measured_on": measured_on,
        "measured_at_utc": datetime.datetime.now(datetime.timezone.utc)
        .strftime("%Y-%m-%dT%H:%M:%SZ"),
        "oxo_flow_commit": run(["git", "-C", repo, "rev-parse", "HEAD"]).strip(),
        "source_tree_dirty": bool(status),
        "oxo_flow_version": first_line(run([binary, "--version"])),
        "oxo_flow_binary_sha256": sha256_file(binary),
        "instrument": instrument_hashes(repo),
        "host": {
            "alias": "tx-ubuntu",
            "kernel": platform.system() + " " + platform.release(),
            "arch": platform.machine(),
            "os": os_pretty_name(),
            "cpu_count": os.cpu_count(),
            "cpu_model": cpu_model(),
            "mem_total_kib": mem_total_kib(),
        },
        "engines": {
            "nextflow": nxf_version,
            "snakemake": first_line(run([smk, "--version"])),
            "java": first_line(run(["java", "-version"])),
            "docker": first_line(run(["docker", "--version"])),
            "apptainer": first_line(run(["apptainer", "--version"])),
            "python": platform.python_version(),
        },
        "container": {
            "pinned_spec": pinned,
            "docker_image_id": image_id,
            "snakemake_sif_path": container,
            "snakemake_sif_sha256": sha256_file(container),
        },
        "commands": {
            "report_only": (
                "EQ_NEXTFLOW_BIN=%s EQ_SNAKEMAKE_BIN=%s "
                "EQ_SNAKEMAKE_CONTAINER=%s "
                "EQ_SNAKEMAKE_EXTRA=\"--singularity-args '-B /tmp'\" "
                "EQ_RECORDS_PATH=%s/records-report-only.json "
                "scripts/execution-equivalence.sh --bin %s/target/debug/oxo-flow"
                % (nxf, smk, container, evdir, repo)),
            "strict_require_executed": (
                "EQ_NEXTFLOW_BIN=%s EQ_SNAKEMAKE_BIN=%s "
                "EQ_SNAKEMAKE_CONTAINER=%s "
                "EQ_SNAKEMAKE_EXTRA=\"--singularity-args '-B /tmp'\" "
                "EQ_RECORDS_PATH=%s/records-strict-require-executed.json "
                "scripts/execution-equivalence.sh --strict --require-executed "
                "--bin %s/target/debug/oxo-flow"
                % (nxf, smk, container, evdir, repo)),
        },
    }
    with open(out, "w") as fh:
        json.dump(identity, fh, indent=2, sort_keys=True)
        fh.write("\n")
    print("wrote %s" % out)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
