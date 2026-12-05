# bench-execution — real-execution scaling harness

`benches/execution/suite.py` drives the **release** `oxo-flow` binary over a
frozen matrix of synthetic workflows and records what no criterion bench or
existing script harness measures today: real `run` execution and its
checkpoint persistence cost (issue #1520 OPT-01). It is the acceptance
instrument for OPT-02 (sidecar tails), OPT-03 (checkpoint write
amplification), and OPT-04 (hashing dedupe).

## Why this exists

- Criterion (`crates/*/benches/`) covers DAG/parse/scheduling/diagnostics/API
  serialization — not `run`.
- `benches/macro/suite.py` measures only `validate`, `dry-run`, and `lint`.
- `benches/comparative/` is a serial quiet `echo` chain, one host,
  `run` only at `-j 1`, excluding fan-out, parallel scheduling, noisy
  outputs, and large intermediates.

That gap is why the committed superlinear observation — per-rule wall rising
from ~17.6 ms at N=100 to ~86 ms at N=1000 for the release binary
(`benches/comparative/README.md`) — stayed undiagnosed. This harness
reproduces and extends that workload, and **reports the per-rule scaling
ratio, it does not hide it**.

## Matrix (frozen in `suite.py::MATRIX`)

| Cell | Shape | N | `-j` | Workload |
| :--- | :--- | ---: | ---: | :--- |
| `chain-quiet-N100` / `-N1000` | dependent chain | 100 / 1000 | 1 | `echo i > out` (the comparative workload, reused via `benches.macro.suite.generate_hello`) |
| `fanout-N{100,1000}-j{1,4,8}` | independent rules | 100 / 1000 | 1 / 4 / 8 | no dependencies, no input seed |
| `chain-noisy-N100` / `-N200` | dependent chain | 100 / 200 | 1 | exactly 64 KiB stderr per rule (POSIX awk) — the OPT-02 baseline shapes |
| `chain-noisy-N1000` | dependent chain | 1000 | 1 | the OPT-02 acceptance cell (added with the sidecar-tail fix) |
| `chain-bigfile-N100` / `-N200` | dependent chain | 100 / 200 | 1 | every rule writes an 8 MiB intermediate |
| `chain-quiet-N1000-rerun` | negative control | — | — | immediate re-run in the unchanged directory; must execute 0 rules |

The noisy and bigfile N ranges are deliberate bounds, not omissions:

- The noisy N ∈ {100, 200} pair is the issue's own [synthetic] baseline
  shapes (27.63 s vs 3.47 s at N=100, 105.00 s vs 8.46 s at N=200 — with
  inline 64 KiB tails the write amplification is quadratic). The
  `chain-noisy-N1000` acceptance cell was deliberately withheld until the
  OPT-02 sidecar fix landed (an inline-tail N=1000 run would have dominated
  the whole matrix); `suite.py generate --shape noisy --rules 1000` emits
  that workflow, and `thresholds.json` pins the noisy checkpoint cap on the
  cell.
- The 8 MiB variant is bounded to N ∈ {100, 200} (~0.8 GB / ~1.6 GB of
  scratch) per the issue's disk note (at N=1000 that would be ~8 GB). Each
  cell runs in an isolated workdir that is removed after measurement, so
  scratch never accumulates across cells.

## Usage

```bash
# Build the release binary the harness must drive:
cargo build --release -p oxo-flow-cli

# Full frozen matrix (writes one result JSON; ~10-30 min host-dependent):
python3 benches/execution/suite.py run \
    --oxo-flow target/release/oxo-flow \
    --output benches/execution/results/execution-latest.json

# One workflow of the matrix, for inspection or a new cell design:
python3 benches/execution/suite.py generate --shape noisy --rules 100

# Evaluate the committed thresholds against a result document:
python3 benches/execution/suite.py check \
    --results benches/execution/results/execution-latest.json

# With a same-host baseline for the regression entries:
python3 benches/execution/suite.py check \
    --results candidate.json --baseline baseline.json

# Subset (useful when iterating on a single shape):
python3 benches/execution/suite.py run --cells chain-quiet-N100,chain-quiet-N1000
```

Make targets: `make bench-execution` (build + full matrix, writing the
gitignored `results/execution-latest.json` scratch name) and
`make bench-execution-check` with `BENCH_EXECUTION_RESULTS=<file>` /
`BENCH_EXECUTION_BASELINE=<file>` (thresholds). The weekly/dispatch CI
gate is `.github/workflows/bench-execution.yml` — deliberately **not** part
of per-PR `make ci`, with the same-host baseline policy as `bench.yml`
(candidate and baseline release binaries are built and measured in the same
job, so a wall-time comparison is never contaminated across hosts).

## What each cell records

- wall / user / sys time and peak RSS (`os.wait4` rusage of the CLI child;
  user/sys fold in the waited-for rule shells),
- executed-rule count from the engine's JSON event stream (`rule_started`),
- `status --json` completed/failed counts,
- final `checkpoint.json` size, plus total bytes and file count under the
  workdir's `.oxo-flow/` directory,
- the workflow file SHA-256, and per-rule wall (`wall / executed rules`).

Every result document pins the binary SHA-256 and size, `oxo-flow --version`,
git commit (+ dirty flag), host (name, OS, machine, CPU count, memory), and
Python version. Cell workdirs are temp dirs; `--keep` preserves them for
inspection. The child environment is pinned (`OXO_FLOW_OUTPUT_TAIL_BYTES=64 KiB`,
`OXO_FLOW_AI_PROVIDER=disabled`, `NO_COLOR=1`) so an operator's ambient
config cannot change the workload.

## Guards

- **Non-vacuity:** a fresh cell that reports fewer executed rules than
  declared rules fails the run (exit 3) — a cached/no-op run is rejected,
  never timed (same policy as the comparative harness).
- **Negative control:** the `chain-quiet-N1000-rerun` cell re-runs a
  completed matrix cell in its unchanged directory and must execute zero
  rules (exit 4 otherwise), so a cached no-op can never masquerade as a
  measurement.

## Thresholds and the OPT-02/03/04 hooks

`thresholds.json` is data consumed by `suite.py check` (exit 0 pass, 1
failed assertion, 2 malformed). Structural assertions (non-vacuity,
negative-control shape, the reported ratio) are enabled. Each optimization
lands its acceptance criterion here:

- OPT-02 → `checkpoint_bytes_max` on `chain-noisy-N1000` (ENABLED with the
  sidecar fix: the noisy checkpoint must stay near the quiet baseline plus
  the ≤4 KiB-per-rule inline excerpt, versus ~64–128 MB inline) and
  `per_rule_ms_max` on the same cell (≤ ~2× the quiet chain),
- OPT-03 → `per_rule_ms_max` + `checkpoint_bytes_max` on `chain-quiet-N1000`
  (ENABLED: compact JSON + one ordered writer + dispatch-batch saves + the
  `WorkflowDag` eager-error fix; measured 16.61 ms/rule and 0.91 MB on the
  evidence host, pins at 25 ms / 1.4 MB). Evaluating these against the
  OPT-01/OPT-02 baseline files FAILS by contract — they predate the fix.
  Whole-run write VOLUME (KB per executed rule) is traced in
  `results/…-opt03-isolation.md` (563 KB/rule at N=1000, exponent ~1.0);
  the harness records final footprint, not issued bytes, so the volume
  story stays a traced measurement rather than a threshold assertion,
- OPT-04 → `per_rule_ms_max` on the bigfile chain (per-completion hashing;
  hook present, disabled).

Disabled entries are printed as `skip` with their note, never silently
dropped; unknown assertion types FAIL so a typo cannot weaken the gate.
Regression entries compare per-rule wall against a **same-host baseline**
(the CI job measures both sides itself); a baseline measured on a different
host is reported as such and must not gate. `--report-only` downgrades all
failures to report-only for degraded/noise-floor runs.

## Honest limits

- One run per cell: these are end-to-end executions (seconds to minutes);
  the harness does not hyperfine-style repeat them, so single-number wall
  times carry normal host noise. Regression multipliers in
  `thresholds.json` are correspondingly generous, and same-host comparisons
  remain the only gated kind.
- `.oxo-flow/` bytes are the **final footprint** (sum of file sizes), not
  true write volume — the write-amplification story (OPT-03) needs
  DTrace/eBPF to count bytes issued; footprint plus per-rule wall is the
  proxy this harness records.
- rusage user/sys time covers the CLI child and its waited-for descendants
  (the rule shells), which is the intended denominator; peak RSS is a
  child-tree high-water mark, not a per-rule number.
- Synthetic `echo`/`awk`/`dd` workloads measure engine bookkeeping, not
  bioinformatics tool behavior; cross-engine comparison is the comparative
  harness's job, not this one.
- Results are host-specific. Committed raw evidence under `results/` names
  its host and date and is a reference baseline, not a portable number.
