# Committed bench-poll evidence

Raw JSON results from real `benches/poll/suite.py run` sessions. Files are
named `poll-<date>-<host>[-<phase>].json` and are appended, never
rewritten: each document pins its binary SHA-256s (web + CLI), `--version`
strings, git commit, host, load shape, the per-endpoint latency percentiles
and server CPU time, and the guards (byte identity, all-200, non-vacuity)
which must have passed for it to exist. These are one-host reference
baselines, not portable numbers.

`OXO_FLOW_DISABLE_RATE_LIMIT=1` is set in every session (the global API
limiter would clamp 20 pollers to 100 req/min — orthogonal to the poll-path
work under measurement) and recorded in the document's `server` block.

## `poll-2026-12-05-shixiangwangdeiMac-before.json` / `-after.json` (issue #1520 OPT-06)

- Session: 2026-12-05, macOS (Darwin 25.6.0, arm64), python 3.12, measured
  back to back on one host. BEFORE: the pre-cache build at main `acd02dbe`
  (post-OPT-02/03/07 — the honest pre-OPT-06 baseline the issue's re-scope
  asks for). AFTER: this branch's tip, same host, same shape.
- Shape: noisy chain N=1000 (64 KiB stderr per rule), created through the
  real `POST /api/runs` admission and executed by the real spawned CLI;
  terminal completed run, checkpoint 3.18 MB (the post-OPT-02/03 shape the
  OPT-02 evidence records). 20 pollers × 100 requests per endpoint, 5
  warmup polls excluded per endpoint. Both sessions' byte-identity guards
  (consecutive polls, `nodes` arrays) passed at the HTTP layer.

Headline (ms; CPU is the server process's cumulative CPU per request):

| Endpoint | BEFORE p50/p95 | AFTER p50/p95 | p95 ratio | CPU/req BEFORE → AFTER |
| :--- | ---: | ---: | ---: | ---: |
| status | 346.2 / 425.1 | 3.57 / 7.55 | 56× | 88.7 → 0.63 ms (141×) |
| dag_status | 356.6 / 464.9 | 6.48 / 13.30 | 35× | 90.0 → 1.33 ms (68×) |
| ai_status | 27.6 / 53.2 | 2.69 / 5.26 | 10× | 7.00 → 0.35 ms (20×) |

- The stale "≥10× p95 drop" acceptance was written before OPT-02/03/07
  shrank the per-poll work; against THIS post-OPT-07 baseline the cache
  still delivers 10-56× p95 and 20-141× server CPU per request on a quiet
  1000-rule poll — 20 concurrent pollers now cost the server 0.3-1.3 ms
  CPU per request instead of 7-90 ms. `thresholds.json` pins the honest
  AFTER absolute bounds (with headroom) and `suite.py check` asserts them;
  `--baseline` adds the ratio as a reportable regression guard.
- 2000 requests × 3 endpoints, zero errors, every response HTTP 200 in
  both phases.
