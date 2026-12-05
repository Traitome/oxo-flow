#!/usr/bin/env python3
"""bench-poll — HTTP load harness for the polled checkpoint-derived endpoints.

Issue #1520 OPT-06 measurement instrument. Starts the RELEASE web server
against a real 1000-rule noisy run (the same workload generator
`benches/execution/suite.py` uses — byte-identical stderr shapes), then
drives `20 concurrent pollers x 100 requests` per polled endpoint and
records p50/p95 (plus p99/max) latency and the server CPU time consumed.

Measured endpoints:

- ``GET /api/runs/{id}/status``
- ``GET /api/runs/{id}/dag-status``
- ``GET /api/runs/{id}/ai-status``

Guards recorded with every result document (a document without them is not
evidence):

- ``byte_identity``: two consecutive polls of ``/status`` and ``/dag-status``
  return a byte-identical ``nodes`` array for an unchanged checkpoint (the
  OPT-06 guarantee; live timeline/resources fields are excluded by design).
- ``non_vacuity``: the polled run is terminal, its checkpoint parses, and
  every measured request answered HTTP 200.

The stale ">= 10x p95 drop" acceptance from the issue predates OPT-02/03/07
(the per-poll work shrank before any cache existed), so the AFTER numbers
are pinned as absolute ms bounds in ``thresholds.json`` instead, and the
``check`` subcommand asserts them. Pass ``--baseline`` to additionally
assert a before/after ratio.

Usage::

    cargo build --release -p oxo-flow-cli -p oxo-flow-web
    python3 benches/poll/suite.py run \\
        --web target/release/oxo-flow-web \\
        --oxo-flow target/release/oxo-flow \\
        --output benches/poll/results/poll-latest.json
    python3 benches/poll/suite.py check --results <file> [--baseline <before-file>]

Committed evidence follows the bench-execution APPEND convention: dated
files under ``results/``, never rewritten (see ``results/README.md``).

NOT a cargo ``[[bench]]``: the cost under measurement is the HTTP poll path
of a running server, which criterion cannot drive. Not part of ``make ci``;
a same-host before/after pair is the acceptance evidence.
"""

from __future__ import annotations

import argparse
import concurrent.futures
import hashlib
import http.client
import importlib.util
import json
import os
import platform
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path
from statistics import mean

SCHEMA = "oxo-flow.poll-bench/v1"
SUITE = "bench-poll"

TERMINAL_STATUSES = {"completed", "failed", "cancelled", "paused"}
RUN_WAIT_TIMEOUT_SECS = 30 * 60

ENDPOINTS = {
    "status": "/status",
    "dag_status": "/dag-status",
    "ai_status": "/ai-status",
}


def load_execution_suite():
    """Reuse the bench-execution workflow generators (Reuse, never retype):
    the noisy chain here is byte-identical to the OPT-01/02 cells."""
    here = Path(__file__).resolve().parent
    target = here.parent / "execution" / "suite.py"
    spec = importlib.util.spec_from_file_location("oxo_bench_execution_suite", target)
    module = importlib.util.module_from_spec(spec)
    # Register before exec: the dataclass machinery resolves annotation
    # modules through sys.modules (the loader does not insert for us).
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


def web_admission_workflow(noisy_toml: str) -> str:
    """Adapt the noisy chain for `POST /api/runs`.

    The web admission path stages workflow SOURCES only — there is no
    data-input upload route — so rule 0's `input = ["input.txt"]` line is
    dropped (the file would not exist in the run workdir and the rule would
    fail its input snapshot). Every other rule keeps its input/output
    dependency, the chain still executes step_0 → step_999 serially, and
    the per-rule noisy stderr shape is byte-identical to the bench-execution
    cells.
    """
    needle = 'input = ["input.txt"]\n'
    assert needle in noisy_toml, "noisy generator shape changed"
    return noisy_toml.replace(needle, "", 1)


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as fh:
        for chunk in iter(lambda: fh.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def git_commit() -> str | None:
    try:
        return (
            subprocess.run(
                ["git", "rev-parse", "HEAD"], capture_output=True, text=True, check=True
            ).stdout.strip()
            or None
        )
    except (OSError, subprocess.CalledProcessError):
        return None


def binary_version(path: Path) -> str | None:
    try:
        return (
            subprocess.run(
                [str(path), "--version"], capture_output=True, text=True, check=True
            ).stdout.strip()
            or None
        )
    except (OSError, subprocess.CalledProcessError):
        return None


def process_cpu_seconds(pid: int) -> float:
    """Total CPU time of one live process, in seconds.

    Linux reads /proc/<pid>/stat (utime+stime at CLK_TCK); macOS falls back
    to `ps -o cputime=`. Returns 0.0 when the process is gone (a dead server
    makes every later number meaningless — the caller guards on 200s).
    """
    if sys.platform == "linux":
        try:
            fields = Path(f"/proc/{pid}/stat").read_text().rsplit(") ", 1)[1].split()
            ticks = int(fields[11]) + int(fields[12])  # utime, stime
            return ticks / os.sysconf("SC_CLK_TCK")
        except (OSError, IndexError, ValueError):
            return 0.0
    try:
        out = subprocess.run(
            ["ps", "-o", "cputime=", "-p", str(pid)],
            capture_output=True,
            text=True,
            check=True,
        ).stdout.strip()
    except (OSError, subprocess.CalledProcessError):
        return 0.0
    parts = out.split(":")
    try:
        if len(parts) == 3:
            h, m, s = parts
            return int(h) * 3600 + int(m) * 60 + float(s)
        m, s = parts
        return int(m) * 60 + float(s)
    except (IndexError, ValueError):
        return 0.0


class Client:
    """One poller's HTTP connection pool (http.client, stdlib only)."""

    def __init__(self, host: str, port: int):
        self.host = host
        self.port = port

    def request(self, method: str, path: str, body: dict | None = None) -> tuple[int, bytes]:
        conn = http.client.HTTPConnection(self.host, self.port, timeout=120)
        try:
            payload = json.dumps(body).encode() if body is not None else None
            headers = {"Content-Type": "application/json"} if payload else {}
            conn.request(method, path, body=payload, headers=headers)
            resp = conn.getresponse()
            return resp.status, resp.read()
        finally:
            conn.close()


def percentile(sorted_ms: list[float], q: float) -> float:
    if not sorted_ms:
        return 0.0
    idx = min(len(sorted_ms) - 1, max(0, round(q * (len(sorted_ms) - 1))))
    return sorted_ms[idx]


def measure_endpoint(
    client: Client, path: str, pollers: int, requests: int, warmup: int = 5
) -> dict:
    """Warm the poll cache (acceptance is AFTER the first poll), then drive
    `pollers` concurrent workers x `requests` sequential requests each."""
    for _ in range(warmup):
        status, _ = client.request("GET", path)
        if status != 200:
            raise RuntimeError(f"warmup poll {path} answered {status}")

    latencies: list[float] = []
    errors: list[str] = []
    lock = threading.Lock()

    def worker() -> None:
        local: list[float] = []
        for _ in range(requests):
            start = time.perf_counter()
            try:
                status, _ = client.request("GET", path)
                elapsed = (time.perf_counter() - start) * 1000.0
                if status != 200:
                    with lock:
                        errors.append(f"HTTP {status}")
                    continue
                local.append(elapsed)
            except Exception as exc:  # noqa: BLE001 — record and continue
                with lock:
                    errors.append(type(exc).__name__)
        with lock:
            latencies.extend(local)

    started = time.perf_counter()
    with concurrent.futures.ThreadPoolExecutor(max_workers=pollers) as pool:
        list(pool.map(lambda _: worker(), range(pollers)))
    wall = time.perf_counter() - started

    latencies.sort()
    total = pollers * requests
    return {
        "requests_total": total,
        "ok": len(latencies),
        "errors": len(errors),
        "error_kinds": sorted(set(errors)),
        "wall_secs": round(wall, 3),
        "p50_ms": round(percentile(latencies, 0.50), 3),
        "p95_ms": round(percentile(latencies, 0.95), 3),
        "p99_ms": round(percentile(latencies, 0.99), 3),
        "max_ms": round(latencies[-1] if latencies else 0.0, 3),
        "mean_ms": round(mean(latencies) if latencies else 0.0, 3),
    }


def nodes_bytes(payload: bytes) -> bytes:
    """The checkpoint-derived `nodes` array, serialized canonically — the
    byte-identity surface (timeline/resources/host fields are live and
    excluded by design)."""
    doc = json.loads(payload)
    nodes = doc.get("nodes")
    if nodes is None:
        return b""
    return json.dumps(nodes, sort_keys=True, separators=(",", ":")).encode()


def wait_for_health(client: Client, deadline_secs: float = 60.0) -> None:
    deadline = time.monotonic() + deadline_secs
    while time.monotonic() < deadline:
        try:
            status, _ = client.request("GET", "/api/health")
            if status == 200:
                return
        except Exception:  # noqa: BLE001 — server not up yet
            pass
        time.sleep(0.3)
    raise RuntimeError("web server did not become healthy in time")


def start_server(web_bin: Path, oxo_flow_bin: Path, workroot: Path, port: int):
    env = dict(os.environ)
    env.update(
        {
            # The CLI the web server spawns for the run (first lookup step).
            "OXO_FLOW_BIN": str(oxo_flow_bin.resolve()),
            "OXO_FLOW_WORKSPACE": str(workroot / "workspace"),
            "OXO_FLOW_PORT": str(port),
            # No AI dial-out from the harness server.
            "OXO_FLOW_AI_PROVIDER": "disabled",
            "OXO_FLOW_AI_SESSION_DIR": str(workroot / "ai_sessions"),
            # The global API limiter is 100 req/min; a 20-poller load test
            # is its documented escape hatch's exact use case. Recorded in
            # the result document — rate limiting is orthogonal to OPT-06.
            "OXO_FLOW_DISABLE_RATE_LIMIT": "1",
            "OXO_FLOW_RUNS_RATE_LIMIT": "0",
            # Keep the run's logs quiet-ish; RUST_LOG default.
        }
    )
    env.pop("OXO_FLOW_WEB_SANDBOX", None)
    env.pop("OXO_FLOW_WEB_ISOLATION", None)
    # Server output goes to a FILE, never a pipe: the spawned run CLI
    # inherits the server's stderr, and the noisy chain writes 64 KiB per
    # rule — an undrained PIPE would fill (~64 KB) and block the run
    # mid-flight (the classic capture deadlock).
    server_log = open(workroot / "server.log", "wb")
    proc = subprocess.Popen(
        [str(web_bin.resolve()), "--port", str(port)],
        env=env,
        cwd=str(workroot),
        stdout=server_log,
        stderr=subprocess.STDOUT,
    )
    return proc


def wait_terminal(client: Client, run_id: str) -> str:
    deadline = time.monotonic() + RUN_WAIT_TIMEOUT_SECS
    last = None
    while time.monotonic() < deadline:
        try:
            status, payload = client.request("GET", f"/api/runs/{run_id}")
            if status == 200:
                last = json.loads(payload).get("status")
                if last in TERMINAL_STATUSES:
                    return str(last)
        except Exception:  # noqa: BLE001 — transient server hiccup
            pass
        time.sleep(2.0)
    raise RuntimeError(f"run {run_id} never reached a terminal status (last={last})")


def run_suite(args: argparse.Namespace) -> int:
    web_bin = Path(args.web).resolve()
    oxo_flow_bin = Path(args.oxo_flow).resolve()
    if not web_bin.exists() or not oxo_flow_bin.exists():
        print("error: --web/--oxo-flow binaries must exist", file=sys.stderr)
        return 2

    execution = load_execution_suite()
    rules = args.rules
    workflow_toml = web_admission_workflow(execution.generate_workflow("noisy", rules))

    workroot = Path(args.workroot) if args.workroot else Path(
        tempfile.mkdtemp(prefix="oxo-bench-poll-")
    )
    workroot.mkdir(parents=True, exist_ok=True)
    port = args.port or (18000 + (os.getpid() % 2000))

    proc = start_server(web_bin, oxo_flow_bin, workroot, port)
    result: dict = {
        "schema": SCHEMA,
        "suite": SUITE,
        "date_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "phase": args.phase,
        "host": {
            "node": platform.node(),
            "system": platform.system(),
            "release": platform.release(),
            "python": platform.python_version(),
        },
        "git_commit": git_commit(),
        "binaries": {
            "web": {
                "path": str(web_bin),
                "sha256": sha256_file(web_bin),
                "version": binary_version(web_bin),
            },
            "oxo_flow": {
                "path": str(oxo_flow_bin),
                "sha256": sha256_file(oxo_flow_bin),
                "version": binary_version(oxo_flow_bin),
            },
        },
        "shape": {"workflow": "noisy-chain (web-adapted)", "rules": rules},
        "load": {"pollers": args.pollers, "requests": args.requests},
        "server": {"port": port, "rate_limit_disabled": True},
        "endpoints": {},
        "guards": {},
        "notes": [],
    }

    exit_code = 0
    try:
        client = Client("127.0.0.1", port)
        wait_for_health(client)

        # Raise the admission quota: the noisy chain declares one thread per
        # rule, and the default 64-thread cap would reject any 1000-rule
        # workflow at admission (429 QUOTA_EXCEEDED). Personal mode allows
        # the admin PUT unauthenticated (issue #79 P1-06 trust model).
        quota = client.request(
            "PUT",
            "/api/quota",
            {
                "max_concurrent_runs": 4,
                "max_total_threads": 4000,
                "max_total_memory_mb": 1 << 20,
                "max_runs_per_day": 10000,
            },
        )
        if quota[0] != 200:
            raise RuntimeError(f"PUT /api/quota answered {quota[0]}: {quota[1][:200]}")

        created = client.request(
            "POST", "/api/runs", {"toml_content": workflow_toml, "max_jobs": args.jobs}
        )
        if created[0] != 200:
            raise RuntimeError(f"POST /api/runs answered {created[0]}: {created[1][:400]}")
        run_id = json.loads(created[1])["run_id"]
        result["run_id"] = run_id
        print(f"[bench-poll] run {run_id} created; waiting for terminal status…", file=sys.stderr)
        run_status = wait_terminal(client, run_id)
        result["run_status"] = run_status

        # Workdir facts: the checkpoint size the polls actually serve.
        status_body = json.loads(client.request("GET", f"/api/runs/{run_id}")[1])
        workdir = status_body.get("workdir")
        if workdir and Path(workdir).exists():
            ck = Path(workdir) / ".oxo-flow" / "checkpoint.json"
            if ck.exists():
                result["checkpoint_bytes"] = ck.stat().st_size

        # Byte-identity guard (OPT-06): consecutive polls of an unchanged
        # checkpoint must return byte-identical `nodes` arrays.
        for key, path in (("status", ENDPOINTS["status"]), ("dag_status", ENDPOINTS["dag_status"])):
            first = client.request("GET", f"/api/runs/{run_id}{path}")
            second = client.request("GET", f"/api/runs/{run_id}{path}")
            ok = first[0] == 200 and second[0] == 200 and nodes_bytes(first[1]) == nodes_bytes(second[1])
            result["guards"][f"byte_identity_{key}"] = bool(ok)
            if not ok:
                result["notes"].append(f"byte_identity_{key} guard FAILED")
                exit_code = 1

        # Measured phases, one endpoint at a time (server CPU attributed
        # per endpoint from the process's cumulative CPU time).
        for key, path in ENDPOINTS.items():
            full = f"/api/runs/{run_id}{path}"
            cpu_before = process_cpu_seconds(proc.pid)
            stats = measure_endpoint(client, full, args.pollers, args.requests)
            cpu_after = process_cpu_seconds(proc.pid)
            stats["path"] = full
            stats["server_cpu_secs"] = round(cpu_after - cpu_before, 3)
            stats["server_cpu_ms_per_request"] = round(
                (cpu_after - cpu_before) * 1000.0 / max(stats["ok"], 1), 3
            )
            result["endpoints"][key] = stats
            print(
                f"[bench-poll] {key}: p50 {stats['p50_ms']} ms  p95 {stats['p95_ms']} ms"
                f"  cpu {stats['server_cpu_secs']} s",
                file=sys.stderr,
            )
            if stats["errors"] or stats["ok"] != stats["requests_total"]:
                result["notes"].append(f"{key}: {stats['errors']} failed requests")
                exit_code = 1

        result["guards"]["all_200"] = all(
            stats["errors"] == 0 and stats["ok"] == stats["requests_total"]
            for stats in result["endpoints"].values()
        )
        result["guards"]["non_vacuity"] = bool(
            result.get("run_status") in TERMINAL_STATUSES
            and (result.get("checkpoint_bytes") or 0) > 0
        )
        if not result["guards"]["all_200"] or not result["guards"]["non_vacuity"]:
            exit_code = 1
    except Exception as exc:  # noqa: BLE001 — the harness reports its own failure
        result["error"] = f"{type(exc).__name__}: {exc}"
        exit_code = 2
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            proc.kill()
        if not args.skip_cleanup and not args.workroot:
            shutil.rmtree(workroot, ignore_errors=True)

    out = Path(args.output)
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(result, indent=2) + "\n")
    print(f"[bench-poll] wrote {out}", file=sys.stderr)

    guards_ok = all(result["guards"].values()) if result["guards"] else False
    if exit_code == 0 and not guards_ok:
        exit_code = 1
    return exit_code


def check_results(args: argparse.Namespace) -> int:
    """Structural guards always; thresholds.json bounds always; before/after
    ratio only when --baseline is given. Exit 1 on a failed assertion, 2
    malformed (bench-execution conventions)."""
    doc = json.loads(Path(args.results).read_text())
    if doc.get("schema") != SCHEMA or doc.get("suite") != SUITE:
        print(f"error: not a {SCHEMA} document", file=sys.stderr)
        return 2
    failures: list[str] = []

    for name, guard in doc.get("guards", {}).items():
        if not guard:
            failures.append(f"guard {name} is false")

    thresholds = json.loads((Path(args.thresholds)).read_text())
    for key, stats in doc.get("endpoints", {}).items():
        bound = thresholds.get("max_p95_ms", {}).get(key)
        if bound is not None and stats.get("p95_ms", 1e9) > bound:
            failures.append(
                f"{key} p95 {stats.get('p95_ms')} ms exceeds pinned bound {bound} ms"
            )
        cpu_bound = thresholds.get("max_server_cpu_ms_per_request", {}).get(key)
        if cpu_bound is not None and stats.get("server_cpu_ms_per_request", 1e9) > cpu_bound:
            failures.append(
                f"{key} server CPU {stats.get('server_cpu_ms_per_request')} ms/req "
                f"exceeds pinned bound {cpu_bound} ms/req"
            )

    baseline = None
    if args.baseline:
        baseline = json.loads(Path(args.baseline).read_text())
        min_ratio = thresholds.get("min_improvement_ratio", {})
        for key, ratio in min_ratio.items():
            before = baseline.get("endpoints", {}).get(key, {}).get("p95_ms")
            after = doc.get("endpoints", {}).get(key, {}).get("p95_ms")
            if before and after:
                actual = before / after
                if actual < ratio:
                    failures.append(
                        f"{key} improvement {actual:.2f}x is below the pinned {ratio}x"
                    )

    if failures:
        for failure in failures:
            print(f"FAIL: {failure}", file=sys.stderr)
        return 1
    print("bench-poll check: all assertions passed", file=sys.stderr)
    return 0


def main() -> int:
    here = Path(__file__).resolve().parent
    parser = argparse.ArgumentParser(prog="bench-poll", description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)

    run = sub.add_parser("run", help="execute the HTTP poll load measurement")
    run.add_argument("--web", required=True, help="path to the release oxo-flow-web binary")
    run.add_argument("--oxo-flow", required=True, help="path to the release oxo-flow CLI binary")
    run.add_argument("--output", required=True, help="result JSON path (dated for evidence)")
    run.add_argument("--phase", default="unlabeled", help="label: before/after (informational)")
    run.add_argument("--rules", type=int, default=1000, help="noisy-chain rule count (default 1000)")
    run.add_argument("--pollers", type=int, default=20, help="concurrent pollers (default 20)")
    run.add_argument("--requests", type=int, default=100, help="requests per poller (default 100)")
    run.add_argument("--jobs", type=int, default=None, help="max_jobs for the run (default engine default)")
    run.add_argument("--port", type=int, default=None, help="server port (default ephemeral by pid)")
    run.add_argument("--workroot", default=None, help="keep the scratch tree under this root")
    run.add_argument("--skip-cleanup", action="store_true", help="keep the scratch workdir")
    run.set_defaults(func=run_suite)

    check = sub.add_parser("check", help="assert guards + thresholds.json bounds on a result")
    check.add_argument("--results", required=True)
    check.add_argument("--baseline", default=None, help="BEFORE result for improvement ratios")
    check.add_argument(
        "--thresholds",
        default=str(here / "thresholds.json"),
        help="thresholds.json path (default: alongside this script)",
    )
    check.set_defaults(func=check_results)

    args = parser.parse_args()
    return args.func(args)


if __name__ == "__main__":
    sys.exit(main())
