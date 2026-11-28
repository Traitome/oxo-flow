#!/usr/bin/env python3
"""bench_env.py - record the identity of a criterion benchmark host.

Criterion results are only comparable within one host/toolchain. This script
writes `bench-env.json` next to a result tree so `scripts/bench_regression.py`
can refuse to gate a baseline measured on a different machine (for example a
downloaded GitHub Actions artifact from another runner instance).

The fingerprint covers OS, CPU model, CPU count, and the pinned Rust
toolchain — never the repository path, user name, or host name. The JSON also
records the git commit/branch/describe (including `-dirty`) and criterion
version for attribution; those are reported but deliberately excluded from
the fingerprint (a commit or a dependency bump must not make two runs
incomparable by itself).

Usage:
    python3 scripts/bench_env.py --output bench-results/baseline/bench-env.json
    python3 scripts/bench_env.py --repo-root "$RUNNER_TEMP/baseline-src" \
        --output bench-results/baseline/bench-env.json
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import platform
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCHEMA = "oxo-flow.bench-env/v1"


def _run(command: list[str]) -> str:
    try:
        completed = subprocess.run(
            command,
            capture_output=True,
            check=False,
            text=True,
            timeout=15,
        )
    except (OSError, subprocess.TimeoutExpired):
        return "unavailable"
    output = (completed.stdout or completed.stderr or "").strip()
    return output if completed.returncode == 0 and output else "unavailable"


def _rustc_identity() -> dict[str, str]:
    verbose = _run(["rustc", "-vV"])
    if verbose == "unavailable":
        return {"version": "unavailable", "host": "unavailable"}
    version = "unavailable"
    host = "unavailable"
    for line in verbose.splitlines():
        if line.startswith("release:"):
            version = line.split(":", 1)[1].strip()
        elif line.startswith("host:"):
            host = line.split(":", 1)[1].strip()
    return {"version": version, "host": host}


def _cpu_model() -> str:
    if sys.platform == "darwin":
        value = _run(["sysctl", "-n", "machdep.cpu.brand_string"])
        if value != "unavailable":
            return value
    cpuinfo = Path("/proc/cpuinfo")
    if cpuinfo.is_file():
        try:
            for line in cpuinfo.read_text(encoding="utf-8", errors="replace").splitlines():
                if line.lower().startswith("model name"):
                    return line.split(":", 1)[1].strip()
        except OSError:
            pass
    processor = platform.processor()
    return processor if processor else "unavailable"


def criterion_version(lock_text: str) -> str:
    for block in re.split(r"\[\[package\]\]", lock_text):
        if re.search(r'^name = "criterion"$', block, re.M):
            match = re.search(r'^version = "([^"]+)"', block, re.M)
            if match:
                return match.group(1)
    return "unavailable"


def _git(repo_root: Path, arguments: list[str]) -> str:
    return _run(["git", "-C", str(repo_root), *arguments])


def compute_fingerprint(fields: dict[str, str]) -> str:
    """Hash only the measurement-relevant host/toolchain fields."""
    keys = ("system", "release", "machine", "cpu_model", "cpu_count", "rustc")
    canonical = "\n".join(f"{key}={fields.get(key, 'unavailable')}" for key in keys)
    return "sha256:" + hashlib.sha256(canonical.encode("utf-8")).hexdigest()


def collect(repo_root: Path = ROOT) -> dict:
    rustc = _rustc_identity()
    cpu_count = str(os.cpu_count() or "unavailable")
    lock_path = repo_root / "Cargo.lock"
    try:
        lock_text = lock_path.read_text(encoding="utf-8")
    except OSError:
        lock_text = ""
    fields = {
        "system": platform.system() or "unavailable",
        "release": platform.release() or "unavailable",
        "machine": platform.machine() or "unavailable",
        "cpu_model": _cpu_model(),
        "cpu_count": cpu_count,
        "rustc": rustc["version"],
    }
    return {
        "schema": SCHEMA,
        "fingerprint": compute_fingerprint(fields),
        "os": {
            "system": fields["system"],
            "release": fields["release"],
            "machine": fields["machine"],
        },
        "cpu": {"model": fields["cpu_model"], "count": cpu_count},
        "toolchain": {
            "rustc": rustc["version"],
            "rustc_host": rustc["host"],
            "cargo": _run(["cargo", "-V"]),
            "criterion": criterion_version(lock_text),
            "profile": "bench (inherits [profile.release])",
        },
        "git": {
            "commit": _git(repo_root, ["rev-parse", "HEAD"]),
            "branch": _git(repo_root, ["rev-parse", "--abbrev-ref", "HEAD"]),
            "describe": _git(
                repo_root, ["describe", "--always", "--dirty", "--tags"]
            ),
            "dirty": _git(repo_root, ["status", "--porcelain"]) != "unavailable",
        },
    }


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument(
        "--repo-root",
        type=Path,
        default=ROOT,
        help="repository whose Cargo.lock/git identity is recorded",
    )
    parser.add_argument(
        "--output",
        type=Path,
        help="write JSON here (default: standard output)",
    )
    args = parser.parse_args(argv)
    document = collect(args.repo_root)
    text = json.dumps(document, indent=2, sort_keys=True) + "\n"
    if args.output is None:
        sys.stdout.write(text)
        return 0
    try:
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(text, encoding="utf-8")
    except OSError as exc:
        sys.stderr.write(f"cannot write {args.output}: {exc}\n")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
