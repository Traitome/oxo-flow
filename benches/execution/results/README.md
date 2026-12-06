# Committed bench-execution evidence

Raw JSON results from real `benches/execution/suite.py run` sessions. Files
are named `execution-<date>-<host>[-<scope>].json` and are appended, never
rewritten: each document pins its binary SHA-256, `oxo-flow --version`, git
commit, host, and tool versions, and the suite's guards (non-vacuity,
negative control) must have passed for it to exist. These are reference
baselines for one host per file — not portable numbers, and not a criterion
substitute.

`execution-2026-12-05-shixiangwangdeiMac-opt03-isolation.md` is the one
exception to the `.json` naming: it is the OPT-03 step-0 isolation NOTES
file (trace + no-save-control numbers from a throwaway instrumented build)
the issue explicitly asked to be committed as dated evidence.

## `execution-2026-12-05-shixiangwangdeiMac-opt04.json` (issue #1520 OPT-04)

- Session: 2026-12-05T10:45 UTC, same macOS host as the OPT-01/02/03
  evidence; python 3.12. One measurement pass; the runner waited out a
  concurrent `make ci` session on the same host before starting (two
  earlier passes measured mid-build and were discarded — the quiet-chain
  cells move 2-3× under that contention, the bigfile cells barely move).
- Commit: the OPT-04 branch tip (`5701b6ae…`, clean tree), release binary
  sha256 `a00fc1018e7a516f…`, `oxo-flow 0.32.0`. Baselines: the committed
  OPT-01 session (same host, same cells) and the OPT-03 AFTER session.

Headline — the per-run content-hash memo (producer manifest → consumer
input snapshots → provenance, ≤1 content read per artifact per run):

| Cell | OPT-01 | OPT-04 after | delta |
| :--- | ---: | ---: | ---: |
| chain-bigfile-N100 (8 MiB intermediates) | 57.62 ms | 23.63 ms | -59% |
| chain-bigfile-N200 | 54.66 ms | 22.88 ms | -58% |
| chain-quiet-N1000 (guard) | 50.39 ms / 16.61 (OPT-03) | 15.22 ms | within OPT-03 pin |
| chain-noisy-N1000 (guard) | 56.56 (OPT-02 session) | 20.54 ms | no regression |
| chain-quiet-N1000-rerun (negative control) | 0/1000 | **0/1000** | pass |

- The 8 MiB chain more than halved its per-rule cost: before OPT-04 every
  intermediate was content-read twice per consumer (pre-run snapshot +
  post-run re-snapshot) on top of the producer's manifest hash; the memo
  resolves the unchanged stat identity (dev+ino+size+mtime_ns) from the
  producer's digest. The new `opt04-bigfile-per-rule-wall` pin (35 ms, ~
  measured × 1.5) fails if the memo is removed (back to ~38-42 ms — see
  the attribution note below).
- Attribution caveat (review): the -58% delta is measured against the
  OPT-01 baseline, which PREDATES OPT-02/OPT-03 — roughly ~13 ms/rule of
  checkpoint-write-protocol (OPT-03) and DAG-fix gains also accrue to this
  chain. The memo-attributable share is plausibly ~-30-35% (removing ~2 of
  the 3 content reads of an 8 MiB artifact); no same-commit bigfile
  comparator exists because the OPT-03 session omitted the bigfile cells.
- Guards hold: quiet N=1000 at 15.22 ms (opt03 pin ≤ 25), noisy checkpoint
  3.17 MB (opt02 pin ≤ 6 MB), noisy per-rule 20.54 ms (opt02 pin ≤ 100),
  negative control executed 0 rules. `suite.py check` on this file passes
  all 8 enabled assertions.
- Regression entries vs the OPT-01 baseline: quiet/fanout/bigfile within
  policy (every cell improved). The noisy-N1000 regression entry cannot
  evaluate against the OPT-01 file (the cell was added with the OPT-02
  session); against the OPT-02 baseline it is within policy (3 cells).
- Supplementary manual measurement (N=30 bigfile chain, fresh workdir per
  run, both binaries built on this host the same day; ~1 s runs so noise
  dominates the before-side provenance delta): whole-run wall BEFORE
  0.95-1.10 s → AFTER 0.72-0.80 s; with `--provenance` the AFTER overhead
  is no longer measurable (`after-prov` 0.72/0.72 s vs `after-plain`
  0.74/0.80 s) — the sha256 provenance pass now reuses the manifest
  digest instead of re-reading every output, and no longer runs under the
  checkpoint write lock.

## `execution-2026-12-05-shixiangwangdeiMac-opt03.json` (issue #1520 OPT-03)

- Session: 2026-12-05, same macOS host as the OPT-01/OPT-02 evidence;
  python 3.12.
- Commit: the OPT-03 branch tip (`438a2dfb…`, measured on its working tree
  — the binary sha256 `26227de311d3…` is the provenance pin and covers
  exactly the code this branch commits; the dirty flag reflects the
  evidence files recorded alongside it). Same-host BEFORE numbers live in
  the isolation notes file and in the OPT-01/OPT-02 sessions below.

Headline numbers — the AFTER session (6 measurement cells + the quiet
N=1000 negative control, 0/1000 executed in 0.261 s):

| Cell | per-rule (before) | per-rule (after) | checkpoint (before) | checkpoint (after) |
| :--- | ---: | ---: | ---: | ---: |
| chain-quiet-N100 | 25.108 ms | 15.845 ms | 124 KB | 91 KB |
| chain-quiet-N1000 | 44.487 ms | 16.614 ms | 1.24 MB | 0.91 MB |
| fanout-N1000-j1 / -j4 / -j8 | 45.54 / 27.10 / 26.61 ms | 16.76 / 7.06 / 4.61 ms | ~1.01 MB | ~0.74 MB |
| chain-noisy-N1000 | 62.837 ms | 22.282 ms | 3.53 MB | 3.17 MB |

What this session records:

- **The scaling ratio collapses: 1.77 → 1.05** (quiet N=1000/N=100 per-rule;
  acceptance ≤ ~1.25–1.4 ✓), and per-rule wall at N=1000 drops 44.5 →
  16.6 ms quiet and 62.8 → 22.3 ms noisy (−63% / −65%). The isolation step
  (notes file above) attributed the GROWTH to the eager `RuleNotFound`
  construction in `WorkflowDag::dependencies` — an O(rules) allocation on
  every successful scheduler query, ~19 s of pure allocation churn at
  N=1000 (user CPU 21.6 s → 2.9 s) — not to the checkpoint writes; the
  fix flattens the curve and the write-protocol work cuts the level under
  it.
- **Fanout `-j` scaling recovers to 3.64×** (j1 16.76 vs j8 4.61 ms/rule;
  pre-OPT-03 1.71×; acceptance ≥ 4× — this session lands just under, see
  below). The remaining floor is the ONE durable running-mark fsync per
  dispatched batch (~9 ms measured on this host, amortized by the
  durable-sequence skip when completions bunch) plus the ~2 ms child —
  at ~4.6 ms/rule the j8 cell is within ~10% of the 4× line, and the
  fsync is load-bearing for #685/#1083 crash honesty, so the honest
  report is "close, bounded by durability, not by a fixable lock hold".
- **Checkpoint bytes: 1.24 → 0.91 MB quiet, 3.53 → 3.17 MB noisy at
  N=1000** (compact JSON replaces pretty-printed snapshots; the noisy
  file is now dominated by the ≤4 KiB/rule inline excerpts themselves).
- **Whole-run checkpoint write VOLUME (trace, isolation notes):**
  quiet N=1000 1469 → 563 KB per executed rule (2.61× fewer bytes;
  writes 2007 → 1008, i.e. one whole-state write per rule instead of
  two); noisy N=1000 3737 → 1688 KB/rule (2.21×); quiet N=100 146.5 →
  57 KB/rule — per-rule bytes grow ∝ N (exponent 0.996 < 2 ✓). The
  ≤ ~10% noisy bytes/rule acceptance line remains the stage-3 journal's
  job, exactly as the issue reserves.

## `execution-2026-12-06-shixiangwangdeiMac-opt10-before.json` / `…-opt10-after.json` (issue #1520 OPT-10)

- Session: 2026-12-06, same macOS host as the OPT-01..04 evidence; python 3.12.
- Commits: measured on the OPT-10 branch's working tree (the binary
  sha256 in each file is the provenance pin; `dirty: true` reflects the
  evidence files recorded alongside it). BEFORE = the phase timer +
  brute-scan binary (sha `1dd52aa0eea381ef…`), AFTER = the same timer with
  the consumer-index discovery (sha `d8e7644434cced60…`). Both sides ran
  the opt-in `tempsweep` cells three times on an idle host — the committed
  file is the median pass (BEFORE pass 5, AFTER pass 2); every pass passed
  the non-vacuity (240 / 1200 executed) and negative-control (0 executed)
  guards. The first BEFORE session (passes 1-3) overlapped concurrent
  `cargo clippy`/`check` runs and was DISCARDED per this README's
  same-host/idle policy — the sweep numbers below are from the idle-host
  re-measurement (passes 4-6). The committed branch tip differs from the
  measured AFTER working tree by ONE rustdoc-link comment fix only (no
  compiled-code delta; comments do not reach codegen) — the tip rebuild
  (`bc8aefd04b2680bb…`) re-confirmed the AFTER verdict on four further
  passes (discovery 0-1 ms, tombstones 20/100, all guards green); those
  passes' whole-run walls were inflated by concurrent host activity and
  are discarded as wall measurements under the same idle-host policy.

Headline — the end-of-run temporary sweep phase (`endofrun_sweep` event;
`duration_ms` = whole phase, `discovery_ms` = the candidate-discovery pass
the OPT-10 index replaces):

| Cell | sweep before | sweep after | discovery before | discovery after |
| :--- | ---: | ---: | ---: | ---: |
| tempsweep-N200 (P=20 / 240 rules) | 17 / 19 / 20 ms | 13 / 13 / 12 ms | 6 / 6 / 6 ms | 0 / 0 / 0 ms |
| tempsweep-N1000 (P=100 / 1200 rules) | 169 / 174 / 189 ms | 34 / 33 / 33 ms | 143 / 150 / 165 ms | 1 / 0 / 0 ms |

Decision gate — measured, then changed:

- **The phase is real but small at the issue's P=100/N=1000 point**:
  ~0.17-0.19 s against a ~24 s whole-run wall (~0.7%). The issue's own
  framing ("material only for large workflows with many
  `output_pattern`/`temporary` rules; no measurement exists") is now
  measured, and the discovery term is the superlinear part: brute cost is
  P × N × I `expand_config_in_path` calls plus a regex match each, so the
  same workflow at P=200/N=2000 would quadruple it (~0.7 s), P=1000/N=10000
  would reach ~17 s. The index lands because the win is >100× on the
  discovery pass (one pass over the inputs, compile-once patterns,
  prefix-narrowed candidate runs), the whole phase drops 5-6×, and the
  small-cell case does not regress (N200 sweep 17-20 → 12-13 ms).
- **Deletion identity is proven, not assumed**: same workflow bytes through
  the BEFORE and AFTER binaries → byte-identical checkpoint tombstones
  (20 producers × their concrete chunk paths), identical output-manifest
  rule sets, identical surviving file tree; plus 9 differential tests in
  `completion.rs` (fixed #844 fixtures + a seeded 40-round randomized
  corpus) that compare the index against the pre-OPT-10 brute scan
  producer by producer.
- **What the index does NOT shrink**: the ~33 ms AFTER residual is
  tombstone persistence (a whole-checkpoint save), unlinking, AND the
  index-build pass itself (the one O(N×I) input-expansion sweep that
  replaced the scanned work — ~5 ms at N1000). Attribution note: the
  event's `discovery_ms` window excludes that build (it sits inside
  `duration_ms` only), so the honest same-metric headline is
  duration 174 → 33 ms; `discovery_ms` compares the per-candidate
  discovery share across sides.
- `suite.py check` against either file passes the structural guards and
  both OPT-10 hooks (13 ≤ 500, 33 ≤ 2000 after); the matrix-cell entries
  FAIL as the partial-view fail-closed contract (these docs carry only
  the opt-in tempsweep cells), and the regression entries skip without a
  same-host baseline.

## Earlier sessions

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
