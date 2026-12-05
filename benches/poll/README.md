# bench-poll — HTTP poll-path load harness

`benches/poll/suite.py` is the OPT-06 measurement instrument (issue #1520):
it starts the **release** web server against a real terminal run of the
1000-rule noisy chain (the exact workload generator
`benches/execution/suite.py` uses, so the stderr shapes are byte-identical
to the bench-execution cells), then drives `20 concurrent pollers × 100
requests` per polled endpoint and records p50/p95/p99/max latency plus the
server CPU time each phase consumed.

Measured endpoints:

| Key | Route |
| :--- | :--- |
| `status` | `GET /api/runs/{id}/status` |
| `dag_status` | `GET /api/runs/{id}/dag-status` |
| `ai_status` | `GET /api/runs/{id}/ai-status` |

## Why this exists

The OPT-06 issue text predates OPT-02/03/07: its 13.36 MB checkpoint figure
and the "≥10× p95 drop" acceptance describe the pre-OPT-02 world. After
OPT-02 (2 KiB inline excerpts, sidecar tails), OPT-03 (compact JSON), and
OPT-07 (tails omitted from polled payloads), the remaining per-poll work is
the O(rules) serde parse of the checkpoint, the resolved-snapshot parse +
full `WorkflowDag` build, the `with_all_rules` merge, and the metrics tail
read — still real per-request CPU at N=1000, but far smaller than the
original extrapolation. This harness therefore pins **honest absolute
after-numbers** (`thresholds.json`) instead of the stale ratio, and its
`check` subcommand asserts them; a `--baseline` result document adds the
measured before/after ratio as a figure **and a regression guard** — a
ratio below 3 fails `check` with exit 1 (pinned in `thresholds.json`).

## What it measures, exactly

- One fresh server process per session, personal mode, loopback, the run
  created through the real `POST /api/runs` admission and executed by the
  real spawned CLI (`OXO_FLOW_BIN`), so the polled workdir is exactly what
  production polls.
- Warmup polls (5 per endpoint) are excluded from the latency samples —
  the acceptance is the steady state *after* the first poll.
- Per endpoint: p50/p95/p99/max/mean over 2000 requests (20 × 100), the
  wall time, and the server process's cumulative CPU delta (Linux
  `/proc/<pid>/stat`, macOS `ps -o cputime=`) reported both as seconds and
  ms-per-request — the "20 pollers stay within a stated CPU bound" figure.
- Guards recorded in the result document:
  - `byte_identity_status` / `byte_identity_dag_status` — consecutive
    polls of an unchanged checkpoint return a byte-identical `nodes` array
    (the OPT-06 guarantee; timeline/resources are live fields and excluded
    by design);
  - `all_200` — every measured request answered HTTP 200;
  - `non_vacuity` — the run is terminal and its checkpoint is non-empty.

`OXO_FLOW_DISABLE_RATE_LIMIT=1` is set (the documented test escape hatch):
the global API limiter is 100 req/min and would clamp the load shape to a
throttle curve; rate limiting is orthogonal to OPT-06. The flag is recorded
in every result document.

## Usage

```bash
# Build the release binaries the harness drives:
cargo build --release -p oxo-flow-cli -p oxo-flow-web

# One measurement session (BEFORE or AFTER labeling is informational):
python3 benches/poll/suite.py run \
    --web target/release/oxo-flow-web \
    --oxo-flow target/release/oxo-flow \
    --phase after \
    --output benches/poll/results/poll-latest.json

# Structural guards + pinned thresholds (+ optional before/after ratio):
python3 benches/poll/suite.py check \
    --results benches/poll/results/poll-latest.json \
    [--baseline benches/poll/results/poll-<before>.json]
```

Make targets mirror bench-execution: `make bench-poll` (one session into a
gitignored scratch name) and `make bench-poll-check` (the assertion gate).
Committed evidence uses dated names under `results/` — see
`results/README.md` for the APPEND convention.

## Honest limits

- One host per result file; numbers are not portable across hosts.
- The noisy chain is serial (dependent chain), so the run-setup phase takes
  minutes at N=1000; only the poll phase is measured.
- The harness measures the happy path: an unchanged terminal checkpoint.
  Freshness after a rewrite is proven by the unit/integration tests
  (`tests/opt06_poll_cache.rs`), not by this harness — a live run's
  checkpoint rewrites continuously and would sample a different shape every
  second.
- `ai_status` analysis cost depends on the monitor's classification pass;
  both before and after phases measure the same build of that logic.
