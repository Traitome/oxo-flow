#!/usr/bin/env python3
"""bench-execution — real-execution scaling harness for oxo-flow.

Criterion covers DAG/parse/scheduling/diagnostics/API serialization but no
`run` or checkpoint persistence (issue #1520 OPT-01). This harness drives the
RELEASE `oxo-flow` binary over a frozen matrix of synthetic workflows and
records, per cell:

  * wall / user / sys time and peak RSS — `os.wait4` rusage of the CLI child
    (user/sys fold in the waited-for rule shells; peak RSS is the child-tree
    high-water mark),
  * the executed-rule count from the engine's JSON event stream. Non-vacuity
    guard: a fresh cell must execute EVERY rule; a cached no-op run is
    rejected (exit 3), never timed,
  * the final `checkpoint.json` size and the total bytes/files under the
    workdir's `.oxo-flow/` directory (final footprint, not write volume —
    true write-volume needs DTrace/eBPF, see README honest limits),
  * the N-large/N-small per-rule ratio for every shape family (reported,
    not hidden — the N=1000 superlinear observation is what this harness
    exists to instrument), and
  * a NEGATIVE CONTROL: an all-skipped re-run of a completed cell, asserted
    to execute zero rules (exit 4 otherwise) so a cached no-op can never
    masquerade as a measurement.

Every result document pins the binary SHA-256, git commit, host, and tool
versions. Cell workdirs live under a temporary root and are cleaned between
cells unless --keep is passed.

Usage:
    # Generate one workflow of the matrix (committed generation contract,
    # no giant committed TOMLs):
    python3 benches/execution/suite.py generate --shape chain --rules 100

    # Full frozen matrix against the release binary (writes one JSON doc):
    cargo build --release -p oxo-flow-cli
    python3 benches/execution/suite.py run \
        --oxo-flow target/release/oxo-flow \
        --output benches/execution/results/execution-latest.json

    # Evaluate the committed thresholds (structural assertions + the
    # OPT-02/03/04 hooks). Exit 0 pass / 1 failed assertion / 2 malformed:
    python3 benches/execution/suite.py check \
        --results benches/execution/results/execution-latest.json
    # With a same-host baseline for regression comparison:
    python3 benches/execution/suite.py check \
        --results candidate.json --baseline baseline.json

    # Opt-in cells (tempsweep — the OPT-10 end-of-run sweep fixtures) are
    # NOT in the default frozen matrix; run them explicitly:
    python3 benches/execution/suite.py run --opt-in \
        --oxo-flow target/release/oxo-flow --output tempsweep.json

Exit codes (`run`): 0 measured; 3 non-vacuity guard rejected a fresh cell;
4 negative-control shape violated; 2 usage/timeout/environment error.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import platform
import shutil
import subprocess
import sys
import tempfile
import time
from dataclasses import dataclass
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parent.parent.parent
sys.path.insert(0, str(REPO_ROOT))

from benches.macro.suite import _toml_escape, generate_hello  # noqa: E402  (reuse, never retype)

SCHEMA = "oxo-flow.bench-execution/v1"
THRESHOLDS_SCHEMA = "oxo-flow.bench-execution-thresholds/v1"

# Issue #1520 OPT-02 measures stderr tails against a 64 KiB-per-rule
# workload; the engine default cap is 64 KiB per stream. Pinning it here
# keeps the noisy cells honest on hosts that export a different value.
OUTPUT_TAIL_BYTES = "65536"

# Per-cell wall-clock ceiling. A cell that exceeds it is recorded as a
# timed-out failure (results are still written) and fails the run.
DEFAULT_TIMEOUT_SEC = 3600

# Non-vacuity / negative-control guard exit codes (mirrors
# benches/comparative's "a cached no-op is rejected, never timed" policy).
EXIT_NONVACUITY = 3
EXIT_NEGATIVE_CONTROL = 4
EXIT_USAGE = 2


# ---------------------------------------------------------------------------
# Frozen matrix
# ---------------------------------------------------------------------------


# OPT-10 fixture (issue #1520): every output_pattern producer writes this
# many chunk files, so its deferred consumer template instantiates exactly
# this many concrete instances (the executed-rule expectation is
# deterministic: N + 2P).
TEMP_SWEEP_CHUNKS = 3


def tempsweep_producer_count(rule_count: int) -> int:
    """P, the output_pattern producer count for an N-rule tempsweep cell:
    N // 10 (100 producers at the issue's P=100/N=1000 measurement point),
    floored at 1 so tiny smoke cells still exercise the sweep."""
    return max(1, rule_count // 10)


def tempsweep_expected_executed(rule_count: int) -> int:
    """Executed `rule_started` events for a completed tempsweep cell:
    P producers + (N - 2P) fillers + P×CHUNKS instantiated consumer
    instances = N + 2P (consumer TEMPLATES stay deferred and never run)."""
    producers = tempsweep_producer_count(rule_count)
    return rule_count + 2 * producers


@dataclass(frozen=True)
class Cell:
    """One matrix cell: a generated workflow plus an invocation shape.

    `opt_in` cells are NOT part of the default frozen matrix (they are too
    slow to add to every CI run); `--cells name[,name]` or `--opt-in`
    selects them. `expected_executed` overrides the non-vacuity expectation
    for shapes whose executed count differs from the declared rule count
    (tempsweep instantiates output_pattern consumer instances mid-run)."""

    name: str
    shape: str
    rules: int
    jobs: int
    negative_control: bool = False
    note: str = ""
    opt_in: bool = False
    expected_executed: int | None = None


MATRIX: list[Cell] = [
    # Serial dependent chain (quiet): the primary scaling cells.
    Cell("chain-quiet-N100", "chain", 100, 1),
    Cell("chain-quiet-N1000", "chain", 1000, 1, negative_control=True),
    # Independent fan-out (no dependencies) across -j.
    Cell("fanout-N100-j1", "fanout", 100, 1),
    Cell("fanout-N100-j4", "fanout", 100, 4),
    Cell("fanout-N100-j8", "fanout", 100, 8),
    Cell("fanout-N1000-j1", "fanout", 1000, 1),
    Cell("fanout-N1000-j4", "fanout", 1000, 4),
    Cell("fanout-N1000-j8", "fanout", 1000, 8),
    # Noisy variant: 64 KiB stderr per rule — the OPT-02 workload. N=100/200
    # are the issue's own [synthetic] baseline shapes (OPT-02: "N=100
    # 27.63 s vs 3.47 s; N=200 105.00 s vs 8.46 s"). N=1000 was added by the
    # OPT-02 PR (sidecar tails): with inline 64 KiB tails the checkpoint
    # alone projected to ~64–128 MB and the cell dominated the matrix, so it
    # was deliberately withheld until the sidecar fix landed — it is now
    # the cell the OPT-02 acceptance assertion pins.
    Cell(
        "chain-noisy-N100",
        "noisy",
        100,
        1,
        note="64 KiB stderr per rule; issue #1520 OPT-02 workload",
    ),
    Cell(
        "chain-noisy-N200",
        "noisy",
        200,
        1,
        note="64 KiB stderr per rule; issue #1520 OPT-02 workload",
    ),
    Cell(
        "chain-noisy-N1000",
        "noisy",
        1000,
        1,
        note="64 KiB stderr per rule; OPT-02 acceptance cell (sidecar tails)",
    ),
    # 8 MiB-intermediate variant: every rule writes an 8 MiB file. Bounded
    # to N in {100, 200} (~0.8 GB / ~1.6 GB of scratch) per the issue's
    # disk-bound note — at N=1000 the scratch tree alone would be ~8 GB.
    # Cells run in isolated workdirs that are removed after measurement.
    Cell(
        "chain-bigfile-N100",
        "bigfile",
        100,
        1,
        note="8 MiB output per rule; N bounded per the issue's disk note",
    ),
    Cell(
        "chain-bigfile-N200",
        "bigfile",
        200,
        1,
        note="8 MiB output per rule; N bounded per the issue's disk note",
    ),
    # OPT-10 cells (issue #1520): P temporary output_pattern producers over
    # an N-rule workflow (P = N // 10), timing the end-of-run temporary
    # sweep's O(P × N × I) consumer discovery. OPT-IN — the serial N=1000
    # cell costs a full ~1.2k-rule run per measurement, so it must not
    # lengthen every CI matrix run; select with --cells or --opt-in.
    # Executed rules are N + 2P (the P deferred consumer templates
    # instantiate CHUNKS concrete instances each).
    Cell(
        "tempsweep-N200",
        "tempsweep",
        200,
        1,
        negative_control=True,
        opt_in=True,
        expected_executed=tempsweep_expected_executed(200),
        note="OPT-10: 20 output_pattern producers / 20 consumer templates / "
        "160 fillers; end-of-run sweep phase",
    ),
    Cell(
        "tempsweep-N1000",
        "tempsweep",
        1000,
        1,
        negative_control=True,
        opt_in=True,
        expected_executed=tempsweep_expected_executed(1000),
        note="OPT-10 measurement cell: 100 output_pattern producers / 100 "
        "consumer templates / 800 fillers (issue #1520 OPT-10)",
    ),
]


# ---------------------------------------------------------------------------
# Workflow generation (committed contract — no giant committed TOMLs)
# ---------------------------------------------------------------------------

# 127-char line + newline = 128 bytes; 512 lines = exactly 65536 bytes of
# stderr per rule. POSIX awk only, so macOS and Linux produce the same bytes.
NOISY_STDERR_SHELL = (
    "awk 'BEGIN{s=sprintf(\"%127s\",\"\");gsub(/ /,\"x\",s);"
    "for(i=0;i<512;i++)print s}' >&2"
)
BIGFILE_BYTES = 8 * 1024 * 1024


def generate_fanout(rule_count: int) -> str:
    """N independent rules (no dependencies, no input seed)."""
    lines = ["[workflow]", f'name = "fanout-{rule_count}"', 'version = "1.0.0"', ""]
    for i in range(rule_count):
        name = f"fan_{i:05d}"
        out = f"{name}.out"
        lines.append("[[rules]]")
        lines.append(f'name = "{name}"')
        lines.append(f'output = ["{out}"]')
        lines.append(f'shell = "echo {i} > {out}"')
        lines.append("")
        lines.append("[rules.resources]")
        lines.append("threads = 1")
        lines.append("")
    return "\n".join(lines)


def generate_noisy_chain(rule_count: int) -> str:
    """Dependent chain whose every rule writes exactly 64 KiB to stderr."""
    lines = ["[workflow]", f'name = "noisy-chain-{rule_count}"', 'version = "1.0.0"', ""]
    for i in range(rule_count):
        inp = "input.txt" if i == 0 else f"step_{i - 1}_output.txt"
        out = f"step_{i}_output.txt"
        shell = f"echo {i} > {{output[0]}}; {NOISY_STDERR_SHELL}"
        lines.append("[[rules]]")
        lines.append(f'name = "step_{i}"')
        lines.append(f'input = ["{inp}"]')
        lines.append(f'output = ["{out}"]')
        lines.append(f'shell = "{_toml_escape(shell)}"')
        lines.append("")
        lines.append("[rules.resources]")
        lines.append("threads = 1")
        lines.append("")
    return "\n".join(lines)


def generate_bigfile_chain(rule_count: int) -> str:
    """Dependent chain whose every rule copies an 8 MiB intermediate.

    The harness seeds `input.txt` with 8 MiB of zeros; every rule cats its
    8 MiB input to its 8 MiB output, so the intermediates flow through the
    chain like a real pipeline (read + write + per-completion hashing).
    `dd`-generated files were rejected by the engine's shell data-destruction
    validator, and plain `cat` keeps the workload portable.
    """
    lines = ["[workflow]", f'name = "bigfile-chain-{rule_count}"', 'version = "1.0.0"', ""]
    for i in range(rule_count):
        inp = "input.txt" if i == 0 else f"step_{i - 1}_output.txt"
        out = f"step_{i}_output.txt"
        shell = "cat {input[0]} > {output[0]}"
        lines.append("[[rules]]")
        lines.append(f'name = "step_{i}"')
        lines.append(f'input = ["{inp}"]')
        lines.append(f'output = ["{out}"]')
        lines.append(f'shell = "{_toml_escape(shell)}"')
        lines.append("")
        lines.append("[rules.resources]")
        lines.append("threads = 1")
        lines.append("")
    return "\n".join(lines)


def generate_tempsweep(rule_count: int) -> str:
    """OPT-10 fixture (issue #1520): P temporary output_pattern producers
    over an N-rule workflow, so the end-of-run temporary sweep pays its
    O(P × N × I) consumer-discovery scan at realistic scale.

    Layout (P = N // 10, C = P consumer templates, F = N - 2P fillers):

      * `split_k`  — `output_pattern = "parts/p{k:03}/chunk_{i}.txt"`,
        `temporary = true`, writes CHUNKS concrete chunk files. Each is a
        regex-compile + full-input-scan producer for the sweep.
      * `gather_k` — deferred consumer template referencing the fresh
        `{i}` wildcard; instantiates CHUNKS concrete instances per
        producer (their baked inputs are what the sweep's regex actually
        matches). Templates never execute; instances do.
      * `fill_j`   — independent one-input rules scaling the I term; all
        read the seeded (empty) `input.txt`, so their concrete inputs are
        scanned and match NOTHING (the full-cost failing-match case).

    The sweep then tombstones + deletes every producer's chunks (all
    consumers complete), so the negative-control rerun also exercises the
    tombstone skip path. Executed rules are deterministic (N + 2P), pinned
    by the cell's `expected_executed`."""
    producers = tempsweep_producer_count(rule_count)
    fillers = rule_count - 2 * producers
    if fillers < 0:
        raise ValueError(
            f"tempsweep needs rules >= 2×P (got {rule_count}, P={producers})"
        )
    lines = ["[workflow]", f'name = "tempsweep-{rule_count}"', 'version = "1.0.0"', ""]
    # A realistic `[config]` table: every expand_config_in_path call the
    # sweep makes scans this many placeholder pairs, so the fixture measures
    # the expansion cost real config-carrying workflows pay, not the V=0
    # best case. `parts_dir`/`merged_dir`/`seed` are live (they appear in
    # rule paths); the rest are declared-but-unused keys, the common shape.
    lines.append("[config]")
    for key, value in [
        ("parts_dir", "parts"),
        ("merged_dir", "merged"),
        ("seed", "input.txt"),
        ("threads_default", "1"),
        ("ref_dir", "refs/genome.fa"),
        ("annot", "refs/genes.gtf"),
        ("min_mapq", "20"),
        ("out_dir", "results"),
    ]:
        lines.append(f'{key} = "{value}"')
    lines.append("")
    chunks = range(1, TEMP_SWEEP_CHUNKS + 1)
    for k in range(producers):
        # One producer per FRESH wildcard (v1 validation): producer k owns
        # `{ikNNN}` — two producers sharing `{i}` is a workflow error.
        part = f"{{config.parts_dir}}/p{k:03d}"
        shell = (
            f"mkdir -p parts/p{k:03d}; "
            f"for i in {' '.join(str(c) for c in chunks)}; do "
            f"echo $i > parts/p{k:03d}/chunk_$i.txt; done"
        )
        lines.append("[[rules]]")
        lines.append(f'name = "split_{k:03d}"')
        lines.append(f'output_pattern = "{part}/chunk_{{i{k:03d}}}.txt"')
        lines.append("temporary = true")
        lines.append(f'shell = "{_toml_escape(shell)}"')
        lines.append("")
        lines.append("[rules.resources]")
        lines.append("threads = 1")
        lines.append("")
    for k in range(producers):
        lines.append("[[rules]]")
        lines.append(f'name = "gather_{k:03d}"')
        lines.append(f'input = ["{{config.parts_dir}}/p{k:03d}/chunk_{{i{k:03d}}}.txt"]')
        # Per-instance output: every instantiated consumer genuinely
        # executes (a shared output path would let all but the first
        # instance skip as "outputs up-to-date" on a fresh run).
        lines.append(f'output = ["{{config.merged_dir}}/p{k:03d}_{{i{k:03d}}}.txt"]')
        lines.append('shell = "cat {input[0]} > {output[0]}"')
        lines.append("")
        lines.append("[rules.resources]")
        lines.append("threads = 1")
        lines.append("")
    for j in range(fillers):
        lines.append("[[rules]]")
        lines.append(f'name = "fill_{j:05d}"')
        lines.append('input = ["{config.seed}"]')
        lines.append(f'output = ["filler/fill_{j:05d}.txt"]')
        lines.append(f'shell = "echo {j} > {{output[0]}}"')
        lines.append("")
        lines.append("[rules.resources]")
        lines.append("threads = 1")
        lines.append("")
    return "\n".join(lines)


def generate_workflow(shape: str, rule_count: int) -> str:
    """Dispatch to the shape generator; chain reuses the macro suite's
    generate_hello so both harnesses measure byte-identical workloads."""
    if shape == "chain":
        return generate_hello(rule_count)
    if shape == "fanout":
        return generate_fanout(rule_count)
    if shape == "noisy":
        return generate_noisy_chain(rule_count)
    if shape == "bigfile":
        return generate_bigfile_chain(rule_count)
    if shape == "tempsweep":
        return generate_tempsweep(rule_count)
    raise ValueError(f"unknown shape: {shape}")


def shape_needs_input_seed(shape: str) -> bool:
    """The chain-family generators read `input.txt` in their first rule;
    the tempsweep fillers all read it too (scaling the sweep's I term)."""
    return shape in ("chain", "noisy", "bigfile", "tempsweep")


def input_seed_bytes(shape: str) -> int:
    """Seed size: the bigfile chain reads 8 MiB intermediates, so its
    `input.txt` seed is itself 8 MiB; every other shape seeds empty."""
    return BIGFILE_BYTES if shape == "bigfile" else 0


# ---------------------------------------------------------------------------
# Process measurement
# ---------------------------------------------------------------------------


def _maxrss_bytes(ru_maxrss: int) -> int:
    """Normalize os.wait4's ru_maxrss to bytes (macOS: bytes; Linux: KiB)."""
    if platform.system() == "Darwin":
        return ru_maxrss
    return ru_maxrss * 1024


def run_measured(
    cmd: list[str],
    stdout_path: Path,
    stderr_path: Path,
    cwd: Path,
    env: dict[str, str],
    timeout_sec: int,
) -> dict[str, Any]:
    """Run one CLI child and return wall/user/sys/peak-RSS + exit status.

    os.wait4 gives per-child rusage (a getrusage(RUSAGE_CHILDREN) high-water
    mark cannot be attributed per cell). Polling with WNOHANG keeps the
    timeout enforceable; the 5 ms poll interval is noise at cell scale.
    """
    with open(stdout_path, "wb") as out_f, open(stderr_path, "wb") as err_f:
        start = time.perf_counter()
        proc = subprocess.Popen(
            cmd, stdout=out_f, stderr=err_f, cwd=str(cwd), env=env
        )
        timed_out = False
        while True:
            try:
                pid, status, ru = os.wait4(proc.pid, os.WNOHANG)
            except ChildProcessError:  # pragma: no cover - defensive
                raise SystemExit(f"child {proc.pid} was reaped by someone else")
            if pid == proc.pid:
                break
            if time.perf_counter() - start > timeout_sec:
                timed_out = True
                proc.kill()
                _, status, ru = os.wait4(proc.pid, 0)
                break
            time.sleep(0.005)
        wall = time.perf_counter() - start
        # Popen must not reap the pid again on .wait()/__del__.
        proc.returncode = os.waitstatus_to_exitcode(status)
    return {
        "exit_code": proc.returncode,
        "timed_out": timed_out,
        "wall_sec": round(wall, 4),
        "user_sec": round(ru.ru_utime, 4),
        "sys_sec": round(ru.ru_stime, 4),
        "peak_rss_bytes": _maxrss_bytes(ru.ru_maxrss),
    }


def count_events(log_path: Path, event: str) -> int:
    """Count engine JSON event lines in a captured stream (substring match,
    the same tolerance as the comparative harness's grep)."""
    if not log_path.exists():
        return 0
    marker = f'"event":"{event}"'
    return sum(1 for line in log_path.read_text(errors="replace").splitlines() if marker in line)


def parse_sweep_event(log_paths: list[Path]) -> dict[str, int] | None:
    """Extract the LAST `endofrun_sweep` execution event from the captured
    run logs (the sweep fires once per fully successful run; keep the last
    so a resume-shaped stream reports the final sweep). None when the event
    never appeared — the caller records unknown, never zero."""
    payload: dict[str, int] | None = None
    for log_path in log_paths:
        if not log_path.exists():
            continue
        for line in log_path.read_text(errors="replace").splitlines():
            if '"event":"endofrun_sweep"' not in line:
                continue
            # The event rides a tracing line (timestamp + level prefix the
            # run-log tee adds); slice the JSON object out of it.
            start, end = line.find("{"), line.rfind("}")
            if start == -1 or end <= start:
                continue
            try:
                event = json.loads(line[start : end + 1])
            except json.JSONDecodeError:
                continue
            if isinstance(event, dict) and isinstance(event.get("duration_ms"), int):
                payload = {
                    "sweep_ms": event["duration_ms"],
                    # The discovery pass alone (dependents + the per-producer
                    # output_pattern scan); the rest of the phase is the
                    # tombstone save + unlinking no index can shrink.
                    "sweep_discovery_ms": event.get("discovery_ms", 0),
                    "sweep_rules": event.get("rules", 0),
                    "sweep_temporary_candidates": event.get("temporary_candidates", 0),
                    "sweep_pattern_producers": event.get("pattern_producers", 0),
                    "sweep_tombstones": event.get("tombstones", 0),
                }
    return payload


# ---------------------------------------------------------------------------
# Environment pinning
# ---------------------------------------------------------------------------


def sha256_of(path: Path) -> str:
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def git_commit() -> dict[str, Any]:
    try:
        commit = subprocess.run(
            ["git", "rev-parse", "HEAD"],
            cwd=str(REPO_ROOT),
            capture_output=True,
            text=True,
            check=True,
        ).stdout.strip()
        dirty = bool(
            subprocess.run(
                ["git", "status", "--porcelain"],
                cwd=str(REPO_ROOT),
                capture_output=True,
                text=True,
                check=True,
            ).stdout.strip()
        )
        return {"commit": commit, "dirty": dirty}
    except (subprocess.CalledProcessError, FileNotFoundError):
        return {"commit": None, "dirty": None}


def host_memory_bytes() -> int | None:
    """Total physical memory; unknown stays unknown, never zero."""
    try:
        if platform.system() == "Darwin":
            return int(os.sysconf("HW_MEMSIZE"))
        if platform.system() == "Linux":
            for line in Path("/proc/meminfo").read_text().splitlines():
                if line.startswith("MemTotal:"):
                    return int(line.split()[1]) * 1024
    except (ValueError, OSError):
        pass
    return None


def binary_version(binary: Path) -> str | None:
    try:
        result = subprocess.run(
            [str(binary), "--version"],
            capture_output=True,
            text=True,
            timeout=30,
            check=False,
        )
    except (OSError, subprocess.TimeoutExpired):
        return None
    text = (result.stdout or result.stderr).strip()
    return text.splitlines()[0] if text else None


def _provenance_path(binary: Path) -> str:
    resolved = binary.resolve()
    repo_root = Path(__file__).resolve().parents[2]
    try:
        return str(resolved.relative_to(repo_root))
    except ValueError:
        return str(resolved)


def tool_environment(binary: Path) -> dict[str, Any]:
    return {
        "binary": {
            # Repo-relative when the binary lives under the repo (the usual
            # target/release case): committed evidence should not embed the
            # operator's absolute home path. The sha256 + bytes above are the
            # real provenance pin; the path is a convenience.
            "path": _provenance_path(binary),
            "sha256": sha256_of(binary),
            "bytes": binary.stat().st_size,
            "version_output": binary_version(binary),
        },
        "git": git_commit(),
        "host": {
            "name": platform.node(),
            "os": f"{platform.system()} {platform.release()}",
            "machine": platform.machine(),
            "cpu_count": os.cpu_count(),
            "mem_bytes": host_memory_bytes(),
        },
        "tools": {"python": platform.python_version()},
        "env": {
            "OXO_FLOW_OUTPUT_TAIL_BYTES": OUTPUT_TAIL_BYTES,
            "OXO_FLOW_AI_PROVIDER": "disabled",
            "NO_COLOR": "1",
        },
    }


# ---------------------------------------------------------------------------
# Cell runner
# ---------------------------------------------------------------------------


@dataclass
class CellResult:
    """Everything recorded for one executed cell."""

    name: str
    shape: str
    rules: int
    jobs: int
    role: str
    note: str = ""
    workflow_sha256: str | None = None
    exit_code: int | None = None
    timed_out: bool = False
    wall_sec: float = 0.0
    user_sec: float = 0.0
    sys_sec: float = 0.0
    peak_rss_bytes: int = 0
    executed_rules: int = 0
    declared_rules: int = 0
    # The shape's own executed-rules expectation (tempsweep instantiates
    # output_pattern consumer instances, so it executes N + 2P declared +
    # instantiated rules). `executed_rules` assertions compare against this
    # when present, else `declared_rules` — the non-vacuity guard stays
    # per-shape exact instead of forbidding runtime fan-out.
    expected_executed_rules: int | None = None
    status_completed_rules: int | None = None
    status_failed_rules: int | None = None
    checkpoint_bytes: int | None = None
    oxoflow_dir_bytes: int | None = None
    oxoflow_dir_files: int | None = None
    per_rule_ms: float | None = None
    # OPT-10 (issue #1520): the end-of-run temporary sweep phase, parsed
    # from the engine's `endofrun_sweep` execution event. Absent (None)
    # when the event never fired — a failed run never reaches the sweep,
    # and a binary older than the event has none. Unknown stays unknown,
    # never zero.
    sweep_ms: int | None = None
    sweep_discovery_ms: int | None = None
    sweep_rules: int | None = None
    sweep_temporary_candidates: int | None = None
    sweep_pattern_producers: int | None = None
    sweep_tombstones: int | None = None
    error: str | None = None
    guard_exit: int | None = None

    def to_json(self) -> dict[str, Any]:
        return {k: v for k, v in self.__dict__.items()}


def dir_footprint(path: Path) -> tuple[int, int]:
    """Total bytes and file count under a directory (final footprint)."""
    total = 0
    files = 0
    for root, _dirs, names in os.walk(path):
        for name in names:
            file_path = Path(root) / name
            try:
                total += file_path.stat().st_size
                files += 1
            except OSError:
                continue
    return total, files


def status_snapshot(binary: Path, workdir: Path) -> dict[str, int] | None:
    """`oxo-flow status --workdir <dir> --json` — the engine's own view of
    the finished run (completed/failed rule lists). None when the command
    fails; a missing status surface must not fabricate a count."""
    try:
        result = subprocess.run(
            [str(binary), "status", "--workdir", str(workdir), "--json"],
            capture_output=True,
            text=True,
            timeout=120,
            check=False,
        )
    except (OSError, subprocess.TimeoutExpired):
        return None
    if result.returncode != 0:
        return None
    try:
        payload = json.loads(result.stdout)
    except json.JSONDecodeError:
        return None
    completed = payload.get("completed")
    failed = payload.get("failed")
    return {
        "status_completed_rules": len(completed) if isinstance(completed, list) else 0,
        "status_failed_rules": len(failed) if isinstance(failed, list) else 0,
    }


def child_env() -> dict[str, str]:
    env = dict(os.environ)
    env["OXO_FLOW_OUTPUT_TAIL_BYTES"] = OUTPUT_TAIL_BYTES
    env["OXO_FLOW_AI_PROVIDER"] = "disabled"
    env["NO_COLOR"] = "1"
    return env


def measure_cell(
    binary: Path,
    cell: Cell,
    workroot: Path,
    timeout_sec: int,
    fresh: bool,
) -> tuple[CellResult, Path]:
    """Execute one cell in an isolated workdir and record the measurement.

    `fresh=False` re-runs in an already-complete workdir (the negative
    control): nothing may execute. Returns the result and the workdir (the
    caller owns cleanup). Raises CellGuardError when a guard fails.
    """
    cell_dir = workroot / cell.name
    cell_dir.mkdir(parents=True, exist_ok=True)
    workflow_path = cell_dir / "workflow.oxoflow"
    if fresh:
        # The negative-control pass re-runs in the SAME unchanged directory:
        # rewriting the workflow or the input seed here would bump their
        # mtimes and turn the all-skipped control into a real re-run.
        workflow_path.write_text(generate_workflow(cell.shape, cell.rules))
        if shape_needs_input_seed(cell.shape):
            (cell_dir / "input.txt").write_bytes(b"\0" * input_seed_bytes(cell.shape))

    role = "measurement" if fresh else "negative_control"
    result = CellResult(
        name=cell.name if fresh else f"{cell.name}-rerun",
        shape=cell.shape,
        rules=cell.rules,
        jobs=cell.jobs,
        role=role,
        note=cell.note,
        workflow_sha256=sha256_of(workflow_path),
        declared_rules=cell.rules,
        expected_executed_rules=cell.expected_executed,
    )

    stdout_name = "run.stdout.log" if fresh else "rerun.stdout.log"
    stderr_name = "run.stderr.log" if fresh else "rerun.stderr.log"
    measured = run_measured(
        [str(binary), "run", "workflow.oxoflow", "-j", str(cell.jobs), "-d", "."],
        stdout_path=cell_dir / stdout_name,
        stderr_path=cell_dir / stderr_name,
        cwd=cell_dir,
        env=child_env(),
        timeout_sec=timeout_sec,
    )
    result.exit_code = measured["exit_code"]
    result.timed_out = measured["timed_out"]
    result.wall_sec = measured["wall_sec"]
    result.user_sec = measured["user_sec"]
    result.sys_sec = measured["sys_sec"]
    result.peak_rss_bytes = measured["peak_rss_bytes"]

    result.executed_rules = sum(
        count_events(cell_dir / name, "rule_started")
        for name in (stdout_name, stderr_name)
    )

    sweep = parse_sweep_event([cell_dir / name for name in (stdout_name, stderr_name)])
    if sweep:
        result.sweep_ms = sweep["sweep_ms"]
        result.sweep_discovery_ms = sweep["sweep_discovery_ms"]
        result.sweep_rules = sweep["sweep_rules"]
        result.sweep_temporary_candidates = sweep["sweep_temporary_candidates"]
        result.sweep_pattern_producers = sweep["sweep_pattern_producers"]
        result.sweep_tombstones = sweep["sweep_tombstones"]

    checkpoint = cell_dir / ".oxo-flow" / "checkpoint.json"
    if checkpoint.exists():
        result.checkpoint_bytes = checkpoint.stat().st_size
    oxoflow_dir = cell_dir / ".oxo-flow"
    if oxoflow_dir.exists():
        result.oxoflow_dir_bytes, result.oxoflow_dir_files = dir_footprint(oxoflow_dir)

    snapshot = status_snapshot(binary, cell_dir)
    if snapshot:
        result.status_completed_rules = snapshot["status_completed_rules"]
        result.status_failed_rules = snapshot["status_failed_rules"]

    result.per_rule_ms = (
        round(result.wall_sec * 1000.0 / result.executed_rules, 4)
        if result.executed_rules
        else None
    )

    if fresh:
        expected_executed = cell.expected_executed if cell.expected_executed else cell.rules
        if result.exit_code != 0:
            result.error = f"run exited {result.exit_code}"
            result.guard_exit = EXIT_USAGE
        elif result.executed_rules != expected_executed:
            # A cached/no-op run is rejected, never timed (the comparative
            # harness's non-vacuity guard).
            result.error = (
                f"non-vacuity: expected {expected_executed} executed rules, "
                f"saw {result.executed_rules}"
            )
            result.guard_exit = EXIT_NONVACUITY
        elif result.status_failed_rules:
            result.error = f"status reports {result.status_failed_rules} failed rules"
            result.guard_exit = EXIT_USAGE
    else:
        if result.exit_code != 0:
            result.error = f"re-run exited {result.exit_code}"
            result.guard_exit = EXIT_NEGATIVE_CONTROL
        elif result.executed_rules != 0:
            result.error = (
                f"negative control: expected 0 executed rules, "
                f"saw {result.executed_rules}"
            )
            result.guard_exit = EXIT_NEGATIVE_CONTROL
    return result, cell_dir


def derive_blocks(cells: list[dict[str, Any]]) -> dict[str, Any]:
    """Headline derived metrics: per-rule cost by cell, the per-rule
    scaling ratio for every shape family, and the noisy-vs-quiet
    multiplier — reported, never hidden."""
    per_rule = {c["name"]: c["per_rule_ms"] for c in cells if c.get("per_rule_ms") is not None}
    derived: dict[str, Any] = {"per_rule_ms_by_cell": per_rule}

    families: dict[tuple[str, int], list[dict[str, Any]]] = {}
    for c in cells:
        if c.get("role") != "measurement" or c.get("per_rule_ms") is None:
            continue
        if c.get("error"):
            continue
        families.setdefault((c["shape"], c["jobs"]), []).append(c)
    for (shape, jobs), group in sorted(families.items()):
        if len(group) < 2:
            continue
        group.sort(key=lambda c: c["rules"])
        small, large = group[0], group[-1]
        key = f"{shape}_j{jobs}_per_rule_ratio_N{large['rules']}_over_N{small['rules']}"
        if small["per_rule_ms"]:
            derived[key] = round(large["per_rule_ms"] / small["per_rule_ms"], 4)

    quiet = {
        c["rules"]: c["per_rule_ms"]
        for c in cells
        if c["shape"] == "chain" and c.get("role") == "measurement"
    }
    for c in cells:
        if c["shape"] == "noisy" and c.get("per_rule_ms") and quiet.get(c["rules"]):
            derived[f"noisy_over_quiet_per_rule_multiplier_N{c['rules']}"] = round(
                c["per_rule_ms"] / quiet[c["rules"]], 4
            )

    controls = [
        c for c in cells if c.get("role") == "negative_control" and not c.get("error")
    ]
    if controls:
        derived["negative_control_executed_rules"] = {
            c["name"]: c["executed_rules"] for c in controls
        }
    return derived


# ---------------------------------------------------------------------------
# Subcommands
# ---------------------------------------------------------------------------


def cmd_generate(args: argparse.Namespace) -> int:
    text = generate_workflow(args.shape, args.rules)
    if args.out:
        out = Path(args.out)
        out.parent.mkdir(parents=True, exist_ok=True)
        out.write_text(text)
        print(f"wrote {out} ({len(text.splitlines())} lines)", file=sys.stderr)
    else:
        sys.stdout.write(text)
    return 0


def cmd_run(args: argparse.Namespace) -> int:
    # Absolute: the child's cwd is the cell workdir, and a relative binary
    # path would resolve there and silently miss.
    binary = Path(args.oxo_flow).resolve()
    if not binary.exists():
        print(f"error: oxo-flow binary not found at {binary}", file=sys.stderr)
        print("build it with: cargo build --release -p oxo-flow-cli", file=sys.stderr)
        return EXIT_USAGE

    cells = [c for c in MATRIX if not c.opt_in]
    if args.opt_in:
        # --opt-in: run EVERYTHING including the opt-in shapes (tempsweep).
        cells = MATRIX
    if args.cells:
        wanted = {name.strip() for name in args.cells.split(",") if name.strip()}
        unknown = wanted - {c.name for c in MATRIX}
        if unknown:
            print(f"error: unknown cells: {sorted(unknown)}", file=sys.stderr)
            print(f"frozen matrix: {[c.name for c in MATRIX]}", file=sys.stderr)
            return EXIT_USAGE
        cells = [c for c in MATRIX if c.name in wanted]

    workroot = Path(args.workroot) if args.workroot else Path(
        tempfile.mkdtemp(prefix="oxo-bench-execution-")
    )
    workroot.mkdir(parents=True, exist_ok=True)

    header = {
        "schema": SCHEMA,
        "suite": "bench-execution",
        "date_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "matrix": {
            "note": "frozen matrix; committed generation contract via "
            "`suite.py generate` (no committed workflow TOMLs)",
            "cells": [
                {"name": c.name, "shape": c.shape, "rules": c.rules, "jobs": c.jobs}
                for c in cells
            ],
        },
        **tool_environment(binary),
    }
    print(
        f"bench-execution: {binary.resolve()}\n"
        f"  host {header['host']['name']} ({header['host']['os']})\n"
        f"  commit {header['git']['commit']} (dirty={header['git']['dirty']})\n"
        f"  binary sha256 {header['binary']['sha256'][:16]}...\n"
        f"  workroot {workroot}",
        flush=True,
    )

    cell_results: list[dict[str, Any]] = []
    failures: list[str] = []
    guard_codes: set[int] = set()
    for index, cell in enumerate(cells, start=1):
        print(
            f"[{index}/{len(cells)}] {cell.name} (shape={cell.shape} N={cell.rules} -j={cell.jobs})...",
            flush=True,
        )
        result, cell_dir = measure_cell(
            binary, cell, workroot, args.timeout, fresh=True
        )
        cell_results.append(result.to_json())
        _print_cell(result)
        if result.error:
            failures.append(f"{result.name}: {result.error}")
            guard_codes.add(result.guard_exit or EXIT_USAGE)

        if cell.negative_control and not result.error:
            control, _ = measure_cell(
                binary, cell, workroot, args.timeout, fresh=False
            )
            cell_results.append(control.to_json())
            _print_cell(control)
            if control.error:
                failures.append(f"{control.name}: {control.error}")
                guard_codes.add(control.guard_exit or EXIT_NEGATIVE_CONTROL)

        if args.keep:
            print(f"    kept workdir: {cell_dir}")
        else:
            shutil.rmtree(cell_dir, ignore_errors=True)

    doc = {
        **header,
        "workroot": str(workroot),
        "kept_workdirs": bool(args.keep),
        "cells": cell_results,
        "derived": derive_blocks(cell_results),
        "shape_note": (
            "Per-rule wall = cell wall / executed rules. Ratios are reported, "
            "not hidden: chain-quiet's N-large/N-small per-rule ratio "
            "documents the superlinear per-rule execution/bookkeeping cost "
            "under investigation (issue #1520)."
        ),
        "failures": failures,
    }

    output = Path(args.output) if args.output else None
    text = json.dumps(doc, indent=2, ensure_ascii=False)
    if output:
        output.parent.mkdir(parents=True, exist_ok=True)
        output.write_text(text)
        print(f"\nresults: {output}")
    else:
        print(f"\n{text}")

    if failures:
        for failure in failures:
            print(f"GUARD FAILURE {failure}", file=sys.stderr)
        code = (
            EXIT_NONVACUITY if EXIT_NONVACUITY in guard_codes
            else EXIT_NEGATIVE_CONTROL if EXIT_NEGATIVE_CONTROL in guard_codes
            else EXIT_USAGE
        )
        print(f"exit {code}: {'; '.join(failures)}", file=sys.stderr)
        return code
    return 0


def _print_cell(result: CellResult) -> None:
    per_rule = result.per_rule_ms if result.per_rule_ms is not None else "n/a"
    line = (
        f"    {'OK  ' if not result.error else 'FAIL'} "
        f"wall {result.wall_sec:>9.3f}s  "
        f"user {result.user_sec:>8.3f}s  sys {result.sys_sec:>8.3f}s  "
        f"executed {result.executed_rules:>5}/{result.declared_rules:<5} "
        f"per-rule {per_rule:>10} ms"
    )
    print(line)
    extras = []
    if result.checkpoint_bytes is not None:
        extras.append(f"checkpoint {result.checkpoint_bytes} B")
    if result.oxoflow_dir_bytes is not None:
        extras.append(
            f".oxo-flow {result.oxoflow_dir_bytes} B / {result.oxoflow_dir_files} files"
        )
    if result.peak_rss_bytes:
        extras.append(f"peak rss {result.peak_rss_bytes} B")
    if result.sweep_ms is not None:
        extras.append(
            f"sweep {result.sweep_ms} ms (discovery {result.sweep_discovery_ms} ms; "
            f"rules {result.sweep_rules}, temporary "
            f"{result.sweep_temporary_candidates}, pattern "
            f"{result.sweep_pattern_producers}, tombstones "
            f"{result.sweep_tombstones})"
        )
    if extras:
        print(f"        {'; '.join(extras)}")
    if result.error:
        print(f"        error: {result.error}")


# ---------------------------------------------------------------------------
# check subcommand: thresholds + regression comparison
# ---------------------------------------------------------------------------

EXIT_ASSERT = 1


def load_json(path: str) -> dict[str, Any]:
    payload = json.loads(Path(path).read_text())
    if not isinstance(payload, dict):
        raise ValueError(f"{path}: expected a JSON object")
    return payload


def _cells_by_name(results: dict[str, Any]) -> dict[str, dict[str, Any]]:
    return {c["name"]: c for c in results.get("cells", [])}


def evaluate_assertion(
    assertion: dict[str, Any],
    results: dict[str, Any],
    baseline: dict[str, Any] | None,
) -> dict[str, Any]:
    """Evaluate one thresholds entry against a results document.

    Returns {id, status: PASS|FAIL|SKIPPED, detail}. Unknown types FAIL —
    a typo'd assertion must not silently pass.
    """
    aid = assertion.get("id", "<unnamed>")
    if assertion.get("enabled") is False:
        return {
            "id": aid,
            "status": "SKIPPED",
            "detail": assertion.get("note", "disabled"),
        }
    kind = assertion.get("type")
    by_name = _cells_by_name(results)

    if kind == "executed_rules":
        apply_to = assertion.get("apply", "measurement")
        expect = assertion.get("expect", "declared")
        matched = [
            c for c in results.get("cells", []) if c.get("role") == apply_to
        ]
        if not matched:
            return {
                "id": aid,
                "status": "FAIL",
                "detail": f"no cells with role={apply_to}",
            }
        for cell in matched:
            expected = (
                (cell.get("expected_executed_rules") or cell.get("declared_rules"))
                if expect == "declared"
                else expect
            )
            if cell.get("executed_rules") != expected:
                return {
                    "id": aid,
                    "status": "FAIL",
                    "detail": (
                        f"{cell['name']}: executed {cell.get('executed_rules')}, "
                        f"expected {expected}"
                    ),
                }
        return {
            "id": aid,
            "status": "PASS",
            "detail": f"{len(matched)} cell(s) executed as expected",
        }

    if kind == "derived_reported":
        key = assertion.get("key")
        derived = results.get("derived", {})
        if key not in derived or derived[key] is None:
            return {
                "id": aid,
                "status": "FAIL",
                "detail": f"derived['{key}'] missing — the ratio must be reported",
            }
        return {
            "id": aid,
            "status": "PASS",
            "detail": f"{key}={derived[key]}",
        }

    if kind in ("checkpoint_bytes_max", "oxoflow_dir_bytes_max", "per_rule_ms_max"):
        field = {
            "checkpoint_bytes_max": "checkpoint_bytes",
            "oxoflow_dir_bytes_max": "oxoflow_dir_bytes",
            "per_rule_ms_max": "per_rule_ms",
        }[kind]
        cell = by_name.get(assertion.get("cell", ""))
        if cell is None:
            return {
                "id": aid,
                "status": "FAIL",
                "detail": f"cell {assertion.get('cell')!r} not in results",
            }
        value = cell.get(field)
        if value is None:
            return {
                "id": aid,
                "status": "FAIL",
                "detail": f"{cell['name']}.{field} is absent (unknown, never zero)",
            }
        limit = assertion.get("max_bytes", assertion.get("max_ms"))
        if limit is None:
            return {
                "id": aid,
                "status": "FAIL",
                "detail": f"{kind} needs max_bytes or max_ms",
            }
        if value > limit:
            return {
                "id": aid,
                "status": "FAIL",
                "detail": f"{cell['name']}.{field}={value} > {limit}",
            }
        return {"id": aid, "status": "PASS", "detail": f"{cell['name']}.{field}={value} <= {limit}"}

    if kind == "endofrun_sweep_ms_max":
        # OPT-10 hook (issue #1520): the end-of-run temporary sweep phase
        # duration, parsed from the engine's `endofrun_sweep` event. A cell
        # absent from the results document is SKIPPED (the tempsweep cells
        # are opt-in and the default matrix does not carry them — visible,
        # not silent); a present cell without the event is a FAIL (unknown
        # is never fabricated into a pass).
        cell = by_name.get(assertion.get("cell", ""))
        if cell is None:
            return {
                "id": aid,
                "status": "SKIPPED",
                "detail": (
                    f"cell {assertion.get('cell')!r} not in results "
                    "(opt-in cell was not run)"
                ),
            }
        sweep_ms = cell.get("sweep_ms")
        if sweep_ms is None:
            return {
                "id": aid,
                "status": "FAIL",
                "detail": f"{cell['name']}.sweep_ms is absent (no endofrun_sweep event)",
            }
        limit = assertion.get("max_ms")
        if limit is None:
            return {"id": aid, "status": "FAIL", "detail": "endofrun_sweep_ms_max needs max_ms"}
        if sweep_ms > limit:
            return {
                "id": aid,
                "status": "FAIL",
                "detail": f"{cell['name']}.sweep_ms={sweep_ms} > {limit}",
            }
        return {
            "id": aid,
            "status": "PASS",
            "detail": f"{cell['name']}.sweep_ms={sweep_ms} <= {limit}",
        }

    if kind == "regression_max_ratio":
        if baseline is None:
            # Visible, not silent: a regression entry without a baseline is
            # SKIPPED (printed as `skip` with this note) — the CI gate always
            # measures a same-host baseline itself; local checks against a
            # single result simply have nothing to compare against.
            return {
                "id": aid,
                "status": "SKIPPED",
                "detail": "no --baseline: regression entries need a same-host baseline "
                "(the CI gate measures both sides in one job)",
            }
        metric = assertion.get("metric", "per_rule_ms")
        if metric != "per_rule_ms":
            return {
                "id": aid,
                "status": "FAIL",
                "detail": f"unsupported metric {metric!r}",
            }
        cand = _cells_by_name(results)
        base = _cells_by_name(baseline)
        for name in assertion.get("cells", []):
            c_cell, b_cell = cand.get(name), base.get(name)
            if not c_cell or not b_cell:
                return {
                    "id": aid,
                    "status": "FAIL",
                    "detail": f"cell {name} missing from candidate or baseline",
                }
            c_val, b_val = c_cell.get("per_rule_ms"), b_cell.get("per_rule_ms")
            if not c_val or not b_val:
                return {
                    "id": aid,
                    "status": "FAIL",
                    "detail": f"{name}: per_rule_ms unknown on one side",
                }
            ratio = c_val / b_val
            if ratio > assertion.get("max_ratio", 1.0):
                return {
                    "id": aid,
                    "status": "FAIL",
                    "detail": (
                        f"{name}: candidate/baseline per-rule wall ratio "
                        f"{ratio:.3f} > {assertion['max_ratio']} "
                        f"(candidate {c_val} ms, baseline {b_val} ms)"
                    ),
                }
        return {
            "id": aid,
            "status": "PASS",
            "detail": f"{len(assertion.get('cells', []))} cell(s) within policy",
        }

    return {"id": aid, "status": "FAIL", "detail": f"unknown assertion type {kind!r}"}


def cmd_check(args: argparse.Namespace) -> int:
    try:
        results = load_json(args.results)
    except (OSError, ValueError, json.JSONDecodeError) as exc:
        print(f"error: cannot read results: {exc}", file=sys.stderr)
        return EXIT_USAGE
    if results.get("schema") != SCHEMA:
        print(
            f"error: {args.results} is not a {SCHEMA} document "
            f"(got {results.get('schema')!r})",
            file=sys.stderr,
        )
        return EXIT_USAGE

    baseline = None
    if args.baseline:
        try:
            baseline = load_json(args.baseline)
        except (OSError, ValueError, json.JSONDecodeError) as exc:
            print(f"error: cannot read baseline: {exc}", file=sys.stderr)
            return EXIT_USAGE
        if baseline.get("schema") != SCHEMA:
            print(
                f"error: baseline {args.baseline} is not a {SCHEMA} document",
                file=sys.stderr,
            )
            return EXIT_USAGE

    thresholds_path = args.thresholds or str(
        REPO_ROOT / "benches" / "execution" / "thresholds.json"
    )
    try:
        thresholds = load_json(thresholds_path)
    except (OSError, ValueError, json.JSONDecodeError) as exc:
        print(f"error: cannot read thresholds: {exc}", file=sys.stderr)
        return EXIT_USAGE
    if thresholds.get("schema") != THRESHOLDS_SCHEMA:
        print(
            f"error: {thresholds_path} is not a {THRESHOLDS_SCHEMA} document",
            file=sys.stderr,
        )
        return EXIT_USAGE

    verdicts = [
        evaluate_assertion(a, results, baseline)
        for a in thresholds.get("assertions", [])
    ]
    verdicts += [
        evaluate_assertion(a, results, baseline)
        for a in thresholds.get("regression", [])
    ]

    failed = [v for v in verdicts if v["status"] == "FAIL"]
    passed = [v for v in verdicts if v["status"] == "PASS"]
    skipped = [v for v in verdicts if v["status"] == "SKIPPED"]

    print(f"bench-execution check: {args.results}")
    if baseline:
        print(f"  baseline: {args.baseline}")
    for verdict in verdicts:
        marker = {"PASS": "PASS", "FAIL": "FAIL", "SKIPPED": "skip"}[verdict["status"]]
        print(f"  [{marker}] {verdict['id']}: {verdict['detail']}")

    host_match = (
        baseline is not None
        and (results.get("host") or {}).get("name") == (baseline.get("host") or {}).get("name")
    )
    if baseline is not None and not host_match:
        print(
            "  WARNING: baseline was measured on a different host "
            f"({(baseline.get('host') or {}).get('name')!r} vs "
            f"{(results.get('host') or {}).get('name')!r}); the same-host "
            "baseline policy treats this comparison as report-only.",
            file=sys.stderr,
        )

    summary = {
        "schema": "oxo-flow.bench-execution-check/v1",
        "results": args.results,
        "baseline": args.baseline,
        "passed": len(passed),
        "failed": len(failed),
        "skipped": len(skipped),
        "verdicts": verdicts,
    }
    print(json.dumps(summary, indent=2))

    if failed and not args.report_only:
        return EXIT_ASSERT
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = parser.add_subparsers(dest="command", required=True)

    gen = sub.add_parser("generate", help="emit one matrix workflow (.oxoflow)")
    gen.add_argument(
        "--shape",
        required=True,
        choices=["chain", "fanout", "noisy", "bigfile", "tempsweep"],
    )
    gen.add_argument("--rules", type=int, required=True)
    gen.add_argument("--out", default=None, help="write here (default: stdout)")
    gen.set_defaults(func=cmd_generate)

    run = sub.add_parser("run", help="execute the frozen matrix and record JSON")
    run.add_argument(
        "--oxo-flow",
        default="target/release/oxo-flow",
        help="release oxo-flow binary (build with: cargo build --release -p oxo-flow-cli)",
    )
    run.add_argument("--output", default=None, help="result JSON path (default: stdout)")
    run.add_argument("--cells", default=None, help="comma-separated cell-name subset")
    run.add_argument(
        "--opt-in",
        action="store_true",
        help="also run the opt-in cells (tempsweep: the OPT-10 end-of-run "
        "sweep fixtures) — off by default so the frozen matrix stays lean",
    )
    run.add_argument("--timeout", type=int, default=DEFAULT_TIMEOUT_SEC)
    run.add_argument("--workroot", default=None, help="workdir root (default: fresh temp dir)")
    run.add_argument("--keep", action="store_true", help="keep cell workdirs for inspection")
    run.set_defaults(func=cmd_run)

    check = sub.add_parser(
        "check", help="evaluate committed thresholds (and optional baseline) against results"
    )
    check.add_argument("--results", required=True, help="result JSON from `run`")
    check.add_argument("--baseline", default=None, help="same-host baseline result JSON")
    check.add_argument(
        "--thresholds",
        default=None,
        help="thresholds file (default: benches/execution/thresholds.json)",
    )
    check.add_argument(
        "--report-only",
        action="store_true",
        help="print verdicts without failing (used by the CI gate on degraded baselines)",
    )
    check.set_defaults(func=cmd_check)

    args = parser.parse_args()
    return int(args.func(args) or 0)


if __name__ == "__main__":
    try:
        sys.exit(main())
    except KeyboardInterrupt:  # pragma: no cover
        sys.exit(130)
