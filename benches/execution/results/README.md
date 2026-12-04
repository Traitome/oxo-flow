# Committed bench-execution evidence

Raw JSON results from real `benches/execution/suite.py run` sessions. Files
are named `execution-<date>-<host>[-<scope>].json` and are appended, never
rewritten: each document pins its binary SHA-256, `oxo-flow --version`, git
commit, host, and tool versions, and the suite's guards (non-vacuity,
negative control) must have passed for it to exist. These are reference
baselines for one host per file — not portable numbers, and not a criterion
substitute.

Evaluate the committed thresholds against any of these:

```bash
python3 benches/execution/suite.py check \
    --results benches/execution/results/execution-2026-12-05-shixiangwangdeiMac-opt02-noisy.json
# add --baseline <other-file>.json for the regression entries (same host only)
```

A `--cells` subset that omits the N-large negative control exits 1 ("no
cells with role=negative_control") — fail-closed by design, so a partial
view can never masquerade as a guarded result. The committed evidence's
`binary.path` is host-local (recorded before the harness switched to
repo-relative paths); the `sha256` + `bytes` fields are the provenance pin.
Enabled assertions are evaluated against whatever cells the document
carries: the OPT-02 entries FAIL on the OPT-01 baseline file (it predates
the `chain-noisy-N1000` cell) — that is the fail-closed contract, not
drift.

## `execution-2026-12-05-shixiangwangdeiMac-opt02-noisy.json` (issue #1520 OPT-02)

- Session: 2026-12-05T00:00Z, same macOS host as the OPT-01 baseline;
  python 3.12.
- Commit: `8b8b31e4db1ca5687fc7127c3e42dbd6acf1727b` (clean tree), the same
  release binary as the run above (`oxo-flow 0.32.0+the OPT-02 core/CLI/web
  commits`, sha256 `358b9c326e03b118…`).
- `--cells` subset: the three noisy cells plus the two quiet reference
  cells (the committed full-matrix OPT-01 baseline stays untouched);
  5 measurement cells + the quiet-N1000 negative control, zero guard
  failures, and both enabled OPT-02 assertions PASS.

Headline numbers — the checkpoint collapse (inline tails → sidecars):

| Cell | checkpoint (OPT-01 baseline) | checkpoint (OPT-02) | per-rule (OPT-01) | per-rule (OPT-02) |
| :--- | ---: | ---: | ---: | ---: |
| chain-noisy-N100 | 6.74 MB | 0.35 MB | 40.82 ms | 32.68 ms |
| chain-noisy-N200 | 13.48 MB | 0.70 MB | 52.49 ms | 34.18 ms |
| chain-noisy-N1000 | ~64–128 MB (projected inline) | **3.52 MB** | — | 56.56 ms |
| chain-quiet-N100 | 124 KB | 124 KB | 27.74 ms | 25.97 ms |
| chain-quiet-N1000 | 1.24 MB | 1.24 MB | 50.39 ms | 48.13 ms |

What this session records:

- **The noisy checkpoint is capped at the excerpt budget.** The N=1000
  noisy chain is 3.52 MB — quiet baseline (1.24 MB) plus ~2.3 KiB/rule of
  inline excerpt, inside the issue's ≤ ~6 MB acceptance and the ≤ 4
  KiB/rule budget — versus ~64–128 MB projected for inline tails. The
  full 64 KiB/rule tails live in the per-run sidecars:
  `.oxo-flow/` grows to 70.4 MB / 1006 files at N=1000 (one
  `<instance>.stderr.tail` per rule ≈ 64 KiB), bounded by
  2 × rules × `OXO_FLOW_OUTPUT_TAIL_BYTES`, dying with the workdir. Quiet
  cells are byte-identical in shape (no sidecars, unchanged footprints) —
  a quiet run pays nothing for the split.
- **Per-rule cost stays near the quiet chain.** 56.56 ms vs 48.13 ms quiet
  at N=1000 (1.18×, acceptance ≤ ~2×); noisy N=100 (32.68 ms) and N=200
  (34.18 ms) land under their OPT-01 noisy numbers because the checkpoint
  rewrite no longer drags every earlier rule's 64 KiB tail along. Peak RSS
  drops with the checkpoint size (noisy N=100: 411 MB → 32 MB).
- **The negative control is still a true no-op** (0/1000 executed), and
  `suite.py check` passes both enabled OPT-02 assertions against this
  document.

## `execution-2026-12-04-shixiangwangdeiMac.json` (issue #1520 OPT-01 baseline)

- Session: 2026-12-04T14:10:02Z, macOS (Darwin 25.6.0), Apple silicon iMac,
  8 cores; python 3.12.
- Commit: `0a27005262575a5a6d6f92ae79b47dd5b0885c5f` (clean tree), release
  binary `oxo-flow 0.32.0`, sha256 `00267373ba14a7af…` (full hash inside the
  JSON).
- 12 measurement cells + 1 negative control, zero guard failures. The full
  matrix is the frozen one from `suite.py::MATRIX` — no cell was shrunk for
  this session (the noisy and bigfile N bounds are the matrix's own design,
  see the harness README).

Headline numbers (full detail in the JSON):

| Cell | wall | per-rule | checkpoint | `.oxo-flow/` | peak RSS |
| :--- | ---: | ---: | ---: | ---: | ---: |
| chain-quiet-N100 | 2.774 s | 27.74 ms | 124 KB | 256 KB | 25 MB |
| chain-quiet-N1000 | 50.387 s | 50.39 ms | 1.24 MB | 2.52 MB | 52 MB |
| fanout-N1000-j1 / -j4 / -j8 | 48.6 / 28.6 / 28.5 s | 48.6 / 28.6 / 28.5 ms | ~1.01 MB | ~2.13 MB | ~48 MB |
| chain-noisy-N100 (64 KiB stderr/rule) | 4.082 s | 40.82 ms | 6.74 MB | 6.88 MB | 411 MB |
| chain-noisy-N200 | 10.499 s | 52.49 ms | 13.48 MB | 13.75 MB | 613 MB |
| chain-bigfile-N100 (8 MiB intermediates) | 5.761 s | 57.62 ms | 127 KB | 263 KB | 25 MB |
| chain-bigfile-N200 | 10.933 s | 54.66 ms | 255 KB | 520 KB | 28 MB |
| chain-quiet-N1000-rerun (negative control) | 0.312 s | **0/1000 executed** | 1.28 MB | 3.53 MB | 49 MB |

What this session records:

- **The scaling shape is reproduced and reported.** chain-quiet per-rule
  wall rises 27.74 → 50.39 ms/rule for 10× the rules
  (`chain_j1_per_rule_ratio_N1000_over_N100 = 1.8166`); fan-out at `-j 1`
  behaves the same (1.69), and `-j 4`/`-j 8` claw back roughly 1.7× of wall
  while per-rule cost stays ~28 ms. Note this is milder than the comparative
  README's older ~17.6 → ~86 ms/rule (ratio ~4.9) observation: different
  host, different binary (0.32.0 vs the 2026-11-28 build), one run per cell
  — the shape (superlinear per-rule cost) is what both sessions document.
- **The noisy tail cost is visible.** At N=100, 64 KiB stderr per rule makes
  per-rule wall 1.47× the quiet chain and inflates the checkpoint 54×
  (6.74 MB vs 124 KB) and peak RSS ~16× (411 MB vs 25 MB) — the OPT-02
  workload this harness freezes; extrapolating the same inline-tail growth
  to N=1000 lands in the issue's "~64–128 MB inline today" range, which is
  why the noisy cells are bounded at N ∈ {100, 200} until OPT-02 lands.
- **The negative control is a true no-op.** The immediate re-run of a
  completed N=1000 chain executed 0 rules in 0.312 s (all 1000 skipped),
  and the harness asserts that shape on every run.
- `.oxo-flow/` bytes are final footprint (see harness README honest limits);
  the checkpoint rewrite volume itself is what OPT-03 targets.
