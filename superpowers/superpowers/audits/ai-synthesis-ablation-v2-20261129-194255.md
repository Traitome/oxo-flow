# v2 AI-synthesis ablation — governed execution (issue #1445, L3d)

**Status: pre-registered execution on the corrected development set; NOT held out, NOT confirmatory, NOT publication-ready.** No POSITIVE/NEGATIVE publication decision is made, no peer review or independent sign-off is claimed, and PR-05 remains pending. The frozen plan is `eval/frontier/GOVERNED_CAMPAIGN_PRE_REGISTRATION_INTENTS_V2_2026-11-29.md` (§14 is the pre-analysis instrument re-freeze). This report records what happened, including the operational incidents and the aborted attempts.

- **Execution date:** 2026-11-29 19:42 → 2026-11-30 13:01 (Asia/Shanghai), one host.
- **Host:** the campaign operator's macOS workstation (single process, single provider).
- **Binary:** `target/debug/oxo-flow`, SHA-256 `9b5d521795e8d7f4bbe54a11dc86924985a943b6857c6a6b78b9098d4e2598d9` (built from main `f458e8be`, L3c merged).
- **Harness:** `eval/frontier/run_eval.py`, SHA-256 `de71c53b…` (frozen §3/§11/§13; unchanged by the analysis-instrument PR).
- **Analysis instrument:** `eval/frontier/statistical_report.py`, SHA-256 `52028fb5…` (frozen §3/§11/§14 after the pre-analysis corrections).
- **Intent fixture:** `eval/frontier/intents-v2.json`, SHA-256 `11d4686e…`.
- **Provider / model:** OpenAI-compatible chat-completions via the operator's configured proxy; 302/324 cells report `DeepSeek`, while 22 failed-generation cells report null (19 A, 2 B, 1 C), recorded as null in the cells manifest. The backing model version is opaque (a pre-registered limitation).
- **Design:** 36 intents × 3 seeds × 3 arms = 324 cells, interleaved order; 33 specified intents are the primary population (N = 99 cells/arm); 3 vague intents are descriptive only. Arm A `unconstrained` (bare single-shot direct call), Arm B `syntax-only` (`template --ai`), Arm C `full-contract` (the same engine plus blocking-only `--ai-contract-feedback`; L3c). Primary outcome: layer (c) = gates + fidelity + method guard. Primary test: exact two-sided McNemar on matched (intent, seed) cells, B vs C, Holm over the fixed three-contrast family.

## 1. Question

Does the blocking-only contract feedback (Arm C, L3c) change pass@1 relative to syntax-only feedback (Arm B) on the corrected v2 development set, under the frozen judges, seeds, order, and provider? The primary population and test are specified above; vague intents never enter the primary.

## 2. Execution record (including aborted attempts)

The pre-registration's §6 requires every attempt to be recorded and forbids combining partial datasets. Four attempts were made:

| Attempt | Stamp | Outcome |
| :--- | :--- | :--- |
| 1 (macOS) | `20261129-091844` | Aborted at 37/324 cells for a planned host migration. Not analyzed, not combined. |
| 2 (tx-ubuntu) | pilots `20261129-100717`, `20261129-101240` | The cloud host's path to the provider was intermittently unreachable/closed (TCP SYN timeouts, random 0-token resets; pilot 1 lost Arm C, pilot 2 lost Arms A and B). No full campaign was started; the host was rejected as unstable. Pilot data excluded from every dataset (the outputs remained on the rejected host and are not committed; operator-recorded). |
| 3 (macOS) | `20261129-193907` | Aborted at 2/324 cells after a systematic-looking Arm A transport failure prompted a transport diagnosis. Not analyzed, not combined. |
| 4 (macOS) | `20261129-194255` | **Completed 324/324 cells**, start `2026-11-29T11:42:55Z`, finish `2026-11-30T05:01:02Z` (17 h 18 m). This is the only dataset analyzed. |

Incident during attempt 4: **50 zero-token cells overall** (A 19 / B 16 / C 15). A contiguous burst of **42** zero-token cells (A15/B13/C14) occurred **01:24:51–01:51:34 UTC (09:24:51–09:51:34 CST)** across five intents (`spatial-visium` 3/2/3, `single-cell-multiome` 3/3/3, `metagenome-humann-pathways` 3/3/3, `longread-structural-variants` 3/2/3, `gatk-cohort-joint-genotyping` 3/3/2). The wider 01:00–01:51Z window also contains one `hic-cooler` B timeout at 01:05:33Z (a sixth intent). The five-intent slice contains one C-only pass (`gatk` seed 3) and one B-only pass (`longread` seed 1); they cancel in the paired difference, and the remaining pairs are concordant failures. The provider recovered after 01:51Z and the remaining cells ran normally. The outage is disclosed and analyzed with the pre-registered ITT and per-protocol treatments plus a labeled post-hoc sensitivity (§3.7). The run crossed the Monday 09:00–12:00 peak window by explicit operator authorization for this unattended execution; that authorization is operational and does not change any estimator.

## 3. Results

All numbers are from the frozen analysis command:

```bash
python3 eval/frontier/statistical_report.py \
  --results-dir eval/frontier/results/governed-v2-20261129-194255 \
  --out-json docs/superpowers/audits/data/ai-synthesis-ablation-v2-20261129-194255-stats.json \
  --out-md docs/superpowers/audits/data/ai-synthesis-ablation-v2-20261129-194255-stats.md
```

The instrument validated the frozen plan (fixture/harness/cell-plan hashes, seeds, order, provider/model, profile=`compact`, attempts=`1`, `max_retries` null, budget `{TIMEOUT=600, MAX_TOKENS=16384}`, creds=`config`, judge v2, resolved Arm A protocol) before any analysis.

### 3.1 Primary pass@1 (specified intents, layer (c))

| Arm | Pass@1 | 95% cell bootstrap CI | Intent-cluster CI |
| :--- | ---: | :--- | :--- |
| A `unconstrained` | 0/99 (0.0%) | [0.000, 0.000] | [0.000, 0.000] |
| B `syntax-only` | 72/99 (72.7%) | [0.636, 0.818] | [0.596, 0.849] |
| C `full-contract` | 71/99 (71.7%) | [0.626, 0.808] | [0.576, 0.849] |

### 3.2 Cumulative judge layers

| Arm | (a) gates | (b) +fidelity | (c) +method guard (primary) | guard-only blocks |
| :--- | ---: | ---: | ---: | ---: |
| A | 0/99 | 0/99 | 0/99 | 0 |
| B | 72/99 | 72/99 | 72/99 | 0 |
| C | 71/99 | 71/99 | 71/99 | 0 |

The method guard did not block any workflow in any arm (`wgbs-bismark` never named `bwa`); the (a)/(b)/(c) layers are identical here.

### 3.3 Primary paired test (exact McNemar, Holm over 3 contrasts, α = 0.05)

| Contrast | b | c | Exact p | Holm exact p | Verdict |
| :--- | ---: | ---: | ---: | ---: | :--- |
| **C vs B (primary)** | **7** | **8** | **1.0000** | **1.0000** | **NOT SIGNIFICANT** |
| B vs A | 72 | 0 | 4.24e-22 | 1.27e-21 | SIGNIFICANT |
| C vs A | 71 | 0 | 8.47e-22 | 1.69e-21 | SIGNIFICANT |

The Edwards continuity-corrected χ² + Holm sensitivity agrees for the primary contrast (p = 1.0) and for A-vs-B/C (p ≈ 6e-17 / 9.9e-17). The exact test is the pre-registered primary; the asymptotic values are labeled sensitivity only.

### 3.4 Per-tier pass rates (specified intents)

| Arm | easy (12 cells) | medium (36) | hard (51) |
| :--- | ---: | ---: | ---: |
| A | 0.0% | 0.0% | 0.0% |
| B | 91.7% | 86.1% | 58.8% |
| C | 100.0% | 77.8% | 60.8% |

C is one cell better on easy and hard tiers and three cells worse on medium; the overall count is a near-tie.

### 3.5 Per-protocol infrastructure sensitivity (secondary)

The pre-registered infrastructure predicate (`generated=false`, zero input and output tokens, transport/timeout/HTTP-status error) classifies 19 A, 16 B, and 15 C cells as infrastructure; content failures are retained. Pairs touching an infrastructure cell are dropped.

| Contrast | N (pairs) | dropped | b | c | Exact p |
| :--- | ---: | ---: | ---: | ---: | ---: |
| C vs B (primary) | 80 | 19 | 4 | 7 | 0.549 |
| B vs A | 77 | 22 | 67 | 0 | 1.36e-20 |
| C vs A | 79 | 20 | 66 | 0 | 2.71e-20 |

The per-protocol view preserves the conclusion: no evidence that C differs from B.

### 3.6 Vague and all-cells sensitivities (not primary)

Vague intents (descriptive only): A 0/9, B 6/9, C 4/9. All-cells (36 intents, labeled sensitivity): A 0/108 (0.0%), B 78/108 (72.2%), C 75/108 (69.4%).

### 3.7 Post-hoc outage-excluded sensitivity (clearly labeled post-hoc)

Excluding the five outage-affected intents leaves 28 specified intents (84 cells/arm): B 71/84 (84.5%), C 70/84 (83.3%); the C-vs-B exact test is b = 6, c = 7, p = 1.0 (Holm p = 1.0). The five affected intents alone contain N = 15 pairs with B 1 and C 1 pass (one C-only and one B-only discordant pair, which cancel); the outage therefore does not drive the primary conclusion.

### 3.8 Cost, tokens, and wall time (all 108 cells/arm)

| Arm | Input tokens | Output tokens | Est. cost | Wall time | Median cell |
| :--- | ---: | ---: | ---: | ---: | ---: |
| A | 23,667 | 379,400 | $0.4239 | 1.76 h | 44 s |
| B | 5,472,622 | 1,093,912 | $2.7356 | 7.47 h | 198 s |
| C | 6,240,527 | 1,239,883 | $3.1112 | 7.97 h | 235 s |
| **Total** | **11,736,816** | **2,713,195** | **$6.2707** | **17.20 h** | — |

Cost is the harness's model-price estimate, not a vendor invoice. C costs about 14% more than B here (input 1.14×, output 1.13×), far below the v1 governed run's ~1.9× input / 2.1× output; the L3c advisory filter removed the max-round failures that previously inflated C's cost.

## 4. Interpretation

1. **The v1 product defect is fixed.** In the 2026-11-28 v1 execution C was 49/108 vs B 92/108, but all 59 C failures were a contiguous provider outage and the matched gate-level subset was null (B 47/48 vs C 48/48); the matched session-level subset showed 8 C max-round exhaustions and 1 transport error (the full 108-cell arm had 9 max-round exhaustions) after advisory D003/D004 feedback. After L3c, C has **no max-round exhaustions among its gate successes** and the v1 regression does not reproduce; one C gate-success session (`wgbs-bismark` seed 2) ended in an HTTP 504 gateway timeout, disclosed as a static-judge limitation.
2. **Contract feedback is neutral on the gate-level outcome.** On the corrected development set, C 71/99 vs B 72/99, exact p = 1.0; per-protocol p = 0.549; the post-hoc outage-excluded view is also p = 1.0. There is no evidence that blocking contract feedback improves (or harms) gate-passing structure on this population.
3. **The "C should be best" goal is not met.** The current primary outcome measures deterministic structure and named-tool presence; it cannot credit C for scientific correctness that does not change those gates. The method guard did not fire (no arm named `bwa` for WGBS), and the new proprietary-tool/E017 knowledge did not translate into a gate-level advantage in this sample.
4. **What C does buy is bounded.** C is ~14% more expensive in tokens and ~7% more wall time; the previous 1.9×/2.1× penalty is gone. Whether that modest cost is justified depends on outcomes the current judges do not measure (scientific method validity, parameter correctness). That is the L4 question.

**Decision:** this execution answers the pre-registered question (no evidence of a C-vs-B difference on the frozen gate-level outcome) and shows the L3c fix works. It does not establish that C is superior, and it is not a publication or confirmatory result. L4 must (a) define and validate an outcome that can credit scientific method correctness, (b) test C's generalization on held-out intents and multiple providers, and (c) only then decide whether contract feedback earns its cost. No tag or release is created by this report.

## 5. Limitations

- The 36 v2 intents are a corrected **development** set, not held out; no out-of-sample, confirmatory, or publication claim is made.
- Cells are (intent, seed) pairs; repeated seeds of one intent are not independent. The primary is the pre-registered cell-level exact test; the intent-collapse and intent-cluster bootstrap are labeled sensitivities.
- The default bootstrap resamples cells; correlated seeds make it narrower than the cluster bootstrap. Both are reported.
- Temperature is asymmetric by design: A is pinned to 0.0; B/C inherit the provider default.
- The model alias/version is opaque; only the endpoint-reported identity is recorded, never normalized away.
- Success layer (c) certifies gate-passing structure, named-tool presence, and absence of declared forbidden methods — not biological, methodological, or execution correctness. One C gate-success cell (`wgbs-bismark` seed 2) ended in an HTTP 504 gateway timeout; the static judges pass it, so a gate success does not imply a successful session.
- The per-protocol predicate is a closed, conservative text classification of recorded error strings; unrecognized DNS/TLS wordings remain in the analysis (never falsely excluded).
- The attempt-4 outage is disclosed above; the post-hoc outage-excluded sensitivity is labeled post-hoc, not pre-registered.
- One host, one process, one provider; provider-side routing or quantization may change without notice.

## 6. Evidence and reproducibility

Committed under `docs/superpowers/audits/data/`:

- `ai-synthesis-ablation-v2-20261129-194255-results.json` — sanitized harness manifest (absolute paths replaced by `<repo>`/`<home>`, binary normalized, endpoint/credential-shaped strings redacted).
- `ai-synthesis-ablation-v2-20261129-194255-cells.json` — compact, sorted per-cell manifest (324 cells: arm, intent, seed, gate exits, layer (c), tokens, cost, wall time, sanitized error, provider/model identity, sanitized argv, workflow SHA-256, timestamps).
- `ai-synthesis-ablation-v2-20261129-194255-stats.json` — machine-readable pre-registered analysis.
- `ai-synthesis-ablation-v2-20261129-194255-stats.md` — the analysis instrument's publication-style Markdown.

The curator is `eval/frontier/curate_ablation_evidence.py` with `test_curate_ablation_evidence.py` (deterministic, leak-free). Raw per-cell artifacts (workflow, gate JSON/stderr, `cli.log`, `session.json`, `argv.json`, `result.json`) remain in the gitignored results directory; the committed manifests carry the sanitized evidence. The frozen negative-control corpus (`eval/frontier/negative_controls/`) is unchanged and its oracle remains `cceaf1fb…`.

The aborted attempts and the attempt-4 outage are recorded in this report; no partial dataset was combined.
