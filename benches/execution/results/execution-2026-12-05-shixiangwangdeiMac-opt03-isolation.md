# OPT-03 step 0 — write-amplification isolation evidence (issue #1520)

Session: 2026-12-05, same macOS host as the OPT-01/OPT-02 evidence
(Darwin 25.6.0, Apple silicon iMac, 8 cores), python 3.12.

- Baseline session: commit `2a78a331` (clean tree), release binary
  sha256 `6a87f370ed8c3527…`, measured this day via
  `suite.py run --cells chain-quiet-N100,chain-quiet-N1000,fanout-N1000-j1,fanout-N1000-j4,fanout-N1000-j8,chain-noisy-N1000`
  (negative control passed, 0/1000 executed).
- Isolation build: a THROWAWAY instrumented binary on the same commit —
  per-save trace lines (`site`, `bytes`, serialize µs, write+fsync µs) when
  `OXO_FLOW_CKPT_TRACE` is set, and site-scoped no-save controls via
  `OXO_FLOW_CKPT_SKIP=terminal|spawn|all`. The instrumentation is **not**
  committed; only this file carries its numbers. Trace totals below are
  whole-run aggregates from one run per cell (same one-run-per-cell policy
  as the suite itself).

## 1. Baseline re-confirmation (this host, before any change)

| Cell | per-rule | committed OPT-01 | checkpoint | `.oxo-flow/` |
| :--- | ---: | ---: | ---: | ---: |
| chain-quiet-N100 | 25.108 ms | 27.74 ms | 124 KB | 256 KB |
| chain-quiet-N1000 | 44.487 ms | 50.39 ms | 1.24 MB | 2.52 MB |
| fanout-N1000-j1 / -j4 / -j8 | 45.54 / 27.10 / 26.61 ms | 48.6 / 28.6 / 28.5 ms | ~1.01 MB | ~2.13 MB |
| chain-noisy-N1000 | 62.837 ms | — | 3.53 MB | 70.4 MB |

Ratio (quiet N=1000/N=100) = **1.77** (committed baseline 1.8166 — same
shape, same host family).

## 2. Where the save bytes and save time go (trace)

Quiet chain, per-site aggregates over the whole run:

| Run | saves | bytes total | bytes/rule | avg save | serialize total | write+fsync total |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| quiet N=100 | 203 | 14.7 MB | 146.5 KB | 73.5 KB | 0.02 s | 1.71 s |
| quiet N=1000 | 2007 | 1469.4 MB | 1469.4 KB | 732.4 KB | 1.86 s | 17.81 s |

Site split at N=1000: 1000 spawn-mark saves (731 MB) + 1000 terminal saves
(732 MB) + 7 settle/other saves — exactly the ≥2 whole-state writes per
executed rule the issue names. Per-save **write+fsync is flat ≈ 8.8–9.0 ms**
(APFS floor; quintile means 8.9/8.8/8.9/8.8/9.0 across the run) regardless
of state size, while per-save **serialize grows** 0.32 → 1.40 ms (quintile
means) with the state. Noisy N=1000 adds the OPT-02 sidecars (one
`<instance>.stderr.tail` ≈ 64 KiB per rule — ~64 MB of sidecar bytes, one
write per rule, unchanged by OPT-03).

**Write-volume verdict:** the amplification is real and linear in N —
~1.47 MB of checkpoint bytes per executed rule at N=1000 (×2 for
pretty-printed whole-state snapshots; ×64 KiB sidecars on the noisy chain).
Volume per rule grows ∝ N (exponent ≈ 1.0, far below the <2 acceptance
ceiling); it does NOT compound quadratically.

## 3. Which writes account for the GROWTH (no-save controls)

`OXO_FLOW_CKPT_SKIP` controls, same cells:

| Variant | quiet N=100 | quiet N=1000 | ratio |
| :--- | ---: | ---: | ---: |
| baseline (2 saves/rule) | 25.108 ms | 44.487 ms | 1.77 |
| skip terminal saves | 15.60 ms | 34.56 ms | 2.22 |
| skip spawn-mark saves | 15.27 ms | 35.94 ms | 2.35 |
| skip ALL mid-run saves | 6.88 ms | 27.20 ms | **3.96** |
| skip all, fanout-N1000-j8 | — | 11.27 ms (vs 26.61) | — |

Reading (all deltas in ms/rule):

- **The saves set the LEVEL, not the GROWTH.** Baseline − skip-all =
  18.2 ms/rule at N=100 and 17.3 ms/rule at N=1000 — the two-save protocol
  costs ~17–18 ms/rule at every N on this host (the ~9 ms/save fsync floor
  × 2; serialize adds only ~1.9 ms/rule at N=1000). Each single site
  contributes ~9–10 ms/rule (baseline − skip-terminal ≈ 9.5; baseline −
  skip-spawn ≈ 9.9), symmetrically.
- **The superlinear GROWTH is an engine cost outside the checkpoint write
  path.** Skipping the saves makes the N=1000/N=100 ratio WORSE
  (6.88 → 27.20 ms/rule, ratio 3.96): the growth (+20.3 ms/rule) lives in
  the loop/task work between saves. The trace timeline decomposes it: the
  per-round segment between one rule's terminal save and the next rule's
  spawn save carries 43.5 ms (first quintile) decaying to 14.5 ms (last),
  while the child+task segment stays flat (~15–16 ms).

## 4. Root cause of the growth (fixed in this change)

The decaying loop-segment cost is `WorkflowDag::dependencies`' error
construction: `ok_or(OxoFlowError::RuleNotFound { …, available_rules: self
.name_to_node.keys().cloned().collect() })` evaluates the error variant
EAGERLY on every call, cloning all N rule names — and `ready_rules` calls
`dependencies()` once per PENDING rule per dispatch round. Per-round cost
= (N − k) × c·N, decaying with the pending count k exactly as measured;
fitting the three measured segment points gives c ≈ 38.5 ns per
pending-rule per round and predicts 34.6 / 19.2 / 3.8 ms of machinery at
k ≈ 100/500/900 vs 34.6 / 20.6 / 5.6 ms measured — and a total of
**19.2 s at N=1000 vs 0.19 s at N=100**, matching the skip-all CPU
excess (user+sys 34.3 s vs 1.07 s at N=100). `dependents` and
`transitive_dependents` carried the same pattern; all three are lazy
(`ok_or_else`) now, and the diagnostics are pinned by
`rule_not_found_error_still_names_available_rules`.

## 5. What this step dictated for the stages

1. **The write protocol changes (stage 1) target the LEVEL** — compact
   JSON + one ordered single-flight writer + snapshot-outside-the-mutex
   removes the second whole-state write and takes the mutex off the fsync
   path; with the loop bug fixed the remaining per-rule save is one
   ~9 ms fsync + sub-millisecond serialization.
2. **Batching (stage 2) collapses the two writes per rule into one** — the
   dispatch-batch save covers the previous round's buffered terminal
   records together with the batch's in-flight marks, fail-closed
   (#685/#1083), before any child starts; the debounced flush (16 records
   or 250 ms) bounds the window when nothing dispatches, and the final
   settlement save flushes the tail.
3. **Per-rule write VOLUME stays ∝ N** until the stage-3 journal (out of
   scope here): full-state snapshots with a fixed debounce are the last
   rung below O(1). Post-change traces on the final protocol measured the
   delivered reduction — quiet N=1000 1469 → 563 KB per executed rule
   (2.61×), noisy 3737 → 1688 KB/rule (2.21×), quiet N=100 146.5 →
   57 KB/rule (per-rule growth exponent 0.996 ≈ 1.0, far below the <2
   ceiling) — with the ≤ ~10% noisy bytes/rule acceptance line named as
   the journal's job, as the issue reserves.
