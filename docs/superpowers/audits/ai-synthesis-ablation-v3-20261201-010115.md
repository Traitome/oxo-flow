# v3 AI-synthesis ablation — governed held-out three-provider execution (issue #1445, L4)

**Status: pre-registered, held-out, multi-provider execution. NOT
confirmatory and NOT publication-ready. PR-05 remains pending; no
independent sign-off, peer review, or POSITIVE/NEGATIVE decision is
claimed.** The v3 intent set was authored before any model saw it and
independently audited; its held-out status is time-sensitive because
publishing the fixture exposes it. Everything below is reported regardless
of direction, with the full statistical instrument output committed.

- **Campaign:** `eval/frontier/results/governed-v3-20261201-010115`
  (gitignored raw artifacts; sanitized evidence committed under
  `docs/superpowers/audits/data/`)
- **Pre-registration:** `eval/frontier/GOVERNED_CAMPAIGN_PRE_REGISTRATION_INTENTS_V3_2026-11-30.md`
  (§14 routing amendment, §15 rubric rater amendment, §16 rubric
  implementation decisions, §17 rubric call-budget amendment — all
  pre-data for their affected analyses; §18 post-data label correction
  for the pooled secondary test)
- **Epic:** [#1445](https://github.com/Traitome/oxo-flow/issues/1445)
- **Analysis instrument:** `eval/frontier/statistical_report.py`
  (SHA-256 `513f846c…`). The 2026-12-10 label correction regenerated the
  stats JSON/Markdown and changed only the pooled test name/description,
  the status and independence note, the preserved pre-registration label,
  and the instrument hash; all numeric results are unchanged. The secondary
  is a post-data label correction, not the pre-registered stratified test.

## 1. Question

The three frozen questions:

1. Do all three arms execute their distinct code paths on the measured
   binary (Arm C alone passes `--ai-contract-feedback`)?
2. What is the paired Arm B vs Arm C success difference on the held-out
   specified-intent population at layer (d), **within each of the three
   requested provider aliases**, under the frozen seeds, order, and
   deterministic gates?
3. Across the three aliases, is the B-vs-C difference homogeneous
   (pooled exact sign test over provider strata) or does the provider × arm
   interaction differ (exploratory), and how do resource measures differ?

No out-of-sample claim beyond the held-out status of the frozen fixture is
made.

## 2. Execution record

### 2.1 Campaign

| Item | Value |
| :--- | :--- |
| Started | 2026-11-30T17:01:15Z (2026-12-01 01:01 CST) |
| Finished | 2026-12-02T10:10:31Z (2026-12-02 18:10 CST) |
| Wall clock | ~41.2 h |
| Cells attempted | 648 / 648 (36 intents × 3 arms × 3 aliases × 2 seeds) |
| Attempts | 1 (no campaign restart; no cell re-run added to the primary) |
| Run order | `interleaved` (model → intent → seed → arm) |
| Seeds | 1, 2 |
| Binary | `sha256:519da7343350bfb4d5daf1be5af116c5d090c47ee33739c920cef3da1a75ed31`, recorded in `results.json` at campaign end — the authoritative campaign identity. A review-time forensic scan of `target/debug` found no file mtime inside the campaign window (2026-11-30T17:01Z–2026-12-02T10:10Z); the pre-launch build cluster ends at 00:38–00:45 CST, supporting that no rebuild occurred during the run. The binary was rebuilt by the 2026-12-03 final gate and is no longer the campaign artifact. |
| Harness | `sha256:abd7b27a…` |
| Intent fixture | `intents-v3.json`, `sha256:5c7d882a…` |
| Cell plan | `sha256:c270e581…` (validated by the instrument) |
| Budget env | `OXO_FLOW_AI_MAX_TOKENS=16384`, `OXO_FLOW_AI_TIMEOUT_SECS=600`, `OXO_FLOW_AI_CONTEXT_TOKENS` unset |
| Provider | OpenAI-compatible operator service; requested aliases DeepSeek, GLM, Qwen; actual cash cost $0 |

### 2.2 Routing evidence (question 1)

Every engine-arm cell records `argv.json`. Across all 432 engine-arm cells:
`requested_model` = `env_model` = the per-cell alias in **432/432** cells,
with zero mismatches; Arm C's `contract_feedback` is `true` in all 72 C
cells per alias and never `true` in any B cell. Arm A has no `argv.json`
by design (it is a direct HTTP call, not a CLI invocation); its per-cell
`result.json` records `requested_model`, and the frozen harness passes
that alias as the wire `model` (`run_eval.py`), so the alias routing is
recorded evidence for A as well, only not as a per-cell argv trace. The
§14 pre-data routing amendment is therefore verified in the live
execution, not inferred from labels.

### 2.3 Outages, failure modes, and the recording gap

The campaign completed all cells; no early stopping was used. Transport
and rate-limit events are retained in the ITT primary and only the frozen,
conservative per-protocol rule (generated=false AND input=output=0 AND a
transport/timeout/HTTP-status error string) excludes a cell.

**The harness's generic engine-arm error hides the real cause.** An
engine-arm generation failure is recorded as `template exited 1`; the
terminal cause lives in the cell's `cli.log`. Counting only the top-level
`results.json` error strings therefore counts Arm A's transport failures
faithfully but hides the engine arms' much larger transport share. The
post-hoc diagnosis (§2.4; `…-mechanism.json`) recovers the true causes from
the per-cell logs:

| Terminal cause | Arm A | Arm B | Arm C | Notes |
| :--- | :---: | :---: | :---: | :--- |
| Success (workflow produced) | 81 | 113 | 100 | |
| HTTP 504 gateway timeout | 3 | 48 | 55 | proxy cut the long generation |
| Rate limited by the provider | – | 33 | 36 | the CLI's own retry reported it |
| Request-send network failure | – | 14 | 13 | connection errors |
| Harness timeout (900 s) | – | 5 | 10 | zero tokens |
| Bad-gateway empty body | – | 1 | – | |
| HTTP 429 (Arm A direct) | 23 | – | – | Qwen only |
| Connection closed / DNS | 15 + 2 | – | – | Arm A only |
| Max-round exhaustion | – | 2 | 2 | product loop, not transport |
| No extractable TOML | 92 | 0 | 0 | Arm A; many at the 8192-token cap |

The zero-output count is 123/648 (19.0%; Arm A 43 / B 34 / C 46). Every
engine-arm generation failure is infrastructure (transport, rate limit, or
the harness timeout) except two max-round exhaustions per arm; there are
**zero extraction failures** among engine-arm generation failures. Arm C
carried more infrastructure failures than Arm B: **114 vs 101** (per
provider DeepSeek 38 vs 30, GLM 39 vs 36, Qwen 37 vs 35).

The Qwen phase shows a rate-limit pattern: the 18-cell cluster at
03:21–04:26 UTC, a 2-cell cluster at 07:28 UTC, and a 3-cell tail at
10:08–10:10 UTC, where instantaneous failures cascaded across every arm
(the final 16 cells start in that interval; the last 18 also include two
10:01–10:03 UTC cells). The throttling began roughly four hours into the
Qwen traffic (03:21 UTC). The Qwen Arm A stratum was degraded throughout
its window (23 of its 72 cells returned 429, and only 1 generated a
workflow at all — which still failed the gates). The per-protocol
sensitivity below drops only cells that meet the frozen zero-token +
transport predicate; engine-arm cells that partially streamed before a
throttle remain failures in the ITT primary. The interleaved order bounds
the arm-level damage: each intent's three arms ran adjacently, and the
paired tests use matched cells only.

**Host-load note (honesty):** local refactor builds ran on the same host
during parts of the campaign (2026-12-02 morning and 12:00–13:50 CST).
They cannot change gate outcomes (the binary was fixed and the provider
calls are remote), but they may inflate `wall_s` for cells finishing in
those windows. Wall time is a secondary resource measure; tokens are
provider-reported and unaffected. Arm comparisons are paired within intent,
and the three arms of an intent ran adjacently.

### 2.4 Post-hoc mechanism diagnosis (exploratory; not the primary)

`eval/frontier/v3_mechanism_analysis.py` (provider-free tests) recovers the
terminal cause of every cell from the raw archive and writes
`docs/superpowers/audits/data/ai-synthesis-ablation-v3-20261201-010115-mechanism.json`.
It produces two exploratory views, both labelled and neither replacing the
pre-registered primary:

**No-infrastructure paired B vs C** (specified intents; a pair is dropped
when either cell is infrastructure, including partially streamed transport
failures that the frozen rule keeps):

| Provider | Pairs | Dropped | B-only pass | C-only pass |
| :--- | :---: | :---: | :---: | :---: |
| DeepSeek | 27 | 39 | 2 | 1 |
| GLM | 26 | 40 | 4 | 2 |
| Qwen | 30 | 36 | 6 | 3 |
| **Pooled** | **83** | **115** | **12** | **6** |

Pooled exact p = 0.2379. The direction still favors B, but it is not
significant and the surviving sample is less than half of the
pre-registered 198 pairs.

**Generated-only layer (d)** (conditional on producing a workflow):

| Provider | Arm B | Arm C |
| :--- | :---: | :---: |
| DeepSeek | 38/42 (90.5%) | 31/34 (91.2%) |
| GLM | 30/35 (85.7%) | 26/32 (81.2%) |
| Qwen | 33/36 (91.7%) | 26/34 (76.5%) |

Interpretation: the raw ITT gap (B 89 vs C 74) is partly infrastructure.
Arm C lost more cells to the proxy/provider than Arm B (114 vs 101), so the
raw B-over-C direction is confounded; among cells that actually produced a
workflow, C is at or near B on DeepSeek and GLM and worse on Qwen. The
pre-registered primary is null either way, and the absolute pass rates must
**not** be read as model-capability estimates: more than 45% of engine-arm
cells never completed a model turn for infrastructure reasons. Measuring
capability cleanly requires a stable-provider rerun; the plan is
`eval/frontier/GOVERNED_CAMPAIGN_SYSTEMATIC_TEST_PLAN_2026-12-03.md`
(not pre-registered; a plan for the operator's later use).

## 3. Results

### 3.1 Primary — per-provider Arm B vs Arm C at layer (d)

Specified intents only (33 intents × 2 seeds = 66 paired cells per
provider). Exact two-sided McNemar, Holm step-down over the fixed
three-provider family, α = 0.05.

| Provider | B pass@1 | C pass@1 | b / c | Exact p | Holm p | Significant |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: |
| **DeepSeek** | 32/66 (48.5%) | 26/66 (39.4%) | 3 / 9 | 0.1460 | 0.4380 | NO |
| **GLM** | 27/66 (40.9%) | 23/66 (34.8%) | 6 / 10 | 0.4545 | 0.6035 | NO |
| **Qwen** | 30/66 (45.5%) | 25/66 (37.9%) | 5 / 10 | 0.3018 | 0.6035 | NO |

**No pre-registered primary contrast is significant.** The raw direction
is consistent across all three aliases (C below B). The instrument prints
the pair as `b / c` with the `(B, C)` argument order, so **b counts C-only
discordant pairs and c counts B-only pairs**; the B-only:C-only counts are
9:3, 10:6 and 10:5, matching the pass-rate direction. Each provider's
66-cell stratum is underpowered and the Holm-adjusted p-values are far
from 0.05. This is a **no detected difference** result, not an equivalence
or superiority claim.

### 3.2 Secondary — pooled exact sign test (equal-weight provider strata)

| Stratum | b | c |
| :--- | :---: | :---: |
| DeepSeek | 3 | 9 |
| GLM | 6 | 10 |
| Qwen | 5 | 10 |
| **Pooled** | **14** | **29** |

Equal-per-pair-weight exact two-sided p = **0.0315**; van Elteren-weighted
sensitivity p = 0.0187; asymptotic paired χ² p = 0.0222. (Instrument
convention for this contrast: b = C-only discordant, c = B-only
discordant.) This is numerically the pooled unstratified binomial over the
summed discordant pairs; the pre-registration label remains
`pooled_provider_stratified_exact_sign_test`, and the provider strata plus
the van Elteren sensitivity are reported alongside it. Because the relabel
was made after the data existed, the secondary is recorded as a
**post-data label correction** (`post_data_label_correction`), not as the
pre-registered stratified test; any stratified interpretation is
exploratory. Discordant pairs can be correlated within a task across
provider aliases, so the independence assumption is approximate. This
secondary analysis is descriptive and does not replace the per-provider
primary; it is consistent with a small, provider-homogeneous B-over-C
difference that no single provider stratum can resolve at this sample size.

### 3.3 Exploratory — provider × arm interaction

Difference in differences of (C − B), provider-specific intent-cluster
bootstrap (2000 resamples; no p-value, no directional claim):

| Provider pair | DID | 95% CI |
| :--- | :---: | :---: |
| DeepSeek vs GLM | −0.030 | [−0.197, 0.121] |
| DeepSeek vs Qwen | −0.015 | [−0.182, 0.151] |
| GLM vs Qwen | +0.015 | [−0.167, 0.197] |

Per-provider C − B: DeepSeek −0.091 [−0.197, 0.000]; GLM −0.061
[−0.197, 0.076]; Qwen −0.076 [−0.197, 0.045]. All interaction CIs
straddle zero; nothing suggests a provider-specific reversal.

### 3.4 Pass@1 by arm (specified intents, layer (d))

| Provider | Arm A | Arm B | Arm C |
| :--- | :---: | :---: | :---: |
| DeepSeek | 0/66 (0.0%) | 32/66 (48.5%) | 26/66 (39.4%) |
| GLM | 0/66 (0.0%) | 27/66 (40.9%) | 23/66 (34.8%) |
| Qwen | 0/66 (0.0%) | 30/66 (45.5%) | 25/66 (37.9%) |
| **Pooled** | **0/198 (0.0%)** | **89/198 (45.0%)** [cell-bootstrap CI 0.384, 0.520] | **74/198 (37.4%)** [cell-bootstrap CI 0.303, 0.444] |

Arm A (single-shot, no engine) passes **zero** cells at layer (d) for all
three aliases. Engine scaffolding is the dominant factor; the Arm B vs
Arm C difference is the small second-order effect this campaign was
designed to measure. B vs A and C vs A are overwhelmingly significant
(pooled exact p = 3.2e-27 and 1.1e-22) and are reported for context, not
as the campaign's question.

### 3.5 Cumulative judge layers (pooled specified cells, 198/arm)

| Arm | (a) gates | (b) +fidelity | (c) +method guard | (d) +method steps (primary) | Guard blocks | Step blocks |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: |
| A | 0 | 0 | 0 | 0 | 0 | 0 |
| B | 99 (50.0%) | 99 (50.0%) | 98 (49.5%) | 89 (45.0%) | 1 | 9 |
| C | 86 (43.4%) | 86 (43.4%) | 86 (43.4%) | 74 (37.4%) | 0 | 12 |

Layer (b) equals (a) for every arm: every gate-passing engine-arm artifact
named all required tools. The method guard blocked one B cell; the method
steps (v3's new layer) block 9 B and 12 C cells. The layers are a text
proxy, not a scientific judge.

### 3.6 Per-tier pass rates (specified intents)

| Arm | easy (24) | medium (72) | hard (102) |
| :--- | :---: | :---: | :---: |
| A | 0/24 | 0/72 | 0/102 |
| B | 10/24 (41.7%) | 44/72 (61.1%) | 35/102 (34.3%) |
| C | 8/24 (33.3%) | 33/72 (45.8%) | 33/102 (32.4%) |

### 3.7 Per-protocol infrastructure sensitivity (secondary)

| Provider | B vs C paired N | Dropped pairs | b / c | Exact p |
| :--- | :---: | :---: | :---: | :---: |
| DeepSeek | 49 | 17 | 2 / 4 | 0.6875 |
| GLM | 57 | 9 | 5 / 9 | 0.4240 |
| Qwen | 62 | 4 | 4 / 9 | 0.2668 |
| **Pooled** | **168** | **30** | **11 / 22** | **0.0801** |

Infrastructure cells: Arm A 38, Arm B 18, Arm C 22. Excluding the frozen
transport/timeout class does not create or remove a significant
per-provider difference; the pooled point estimate still leans B over C
but loses significance.

### 3.8 Vague and all-cells sensitivities (not primary)

- Vague intents (descriptive only, 6 paired cells/arm/provider): A 0/18,
  B 12/18, C 9/18.
- All cells including vague (labeled sensitivity, 72/arm/provider): A
  0/216, B 101/216 (46.8%), C 83/216 (38.4%); pooled B vs C exact
  b=16/c=34, p=0.0153 (sensitivity only — never the primary).
- Intent-level seed-clustered sensitivity (specified population):
  B vs C under `all` 4/12 p=0.0768; `any` 7/14 p=0.1892; `majority` 4/12
  p=0.0768. The pre-registered primary remains the cell-level per-provider
  exact test.

### 3.9 Resource measures

ITT means per specified cell: tokens A 5,479 / B 66,944 / C 66,186;
nominal cost $0.0097 / $0.0488 / $0.0472 (price-table estimate only —
**actual cash cost $0**); mean wall time over completed cells A 82 s /
B 300 s / C 312 s. Arm C uses ~1.1% fewer tokens than B on the ITT mean
and runs ~4% longer in wall time; both arms are ~12× the Arm A token
cost because they run a tool-calling agent loop.

## 4. Interpretation

- **Primary result: null.** On the held-out specified-intent population,
  none of the three requested aliases shows a significant Arm B vs Arm C
  difference at layer (d) after Holm adjustment. The signs are consistent
  (C ≤ B in every alias), and the pooled secondary/sensitivity views
  reach nominal significance, but the pre-registered primary is the
  per-provider contrast and it is not significant at 66 paired cells per
  provider.
- **The effect, if any, is small and negative for C.** The pooled
  discordant split (14 B-only vs 29 C-only passes) and the per-provider
  b/c splits all lean the same way. This is consistent with the v2
  development campaign (B 72/99 vs C 71/99, p=1.0; C ~14% more tokens)
  and with the v1/govemed finding that advisory-feedback fixes can
  consume correction budget: contract feedback is neutral-to-slightly-
  negative on gate-level outcomes in this harness, not superior.
- **Engine scaffolding dominates.** Arm A passes zero cells under every
  alias; the interesting product axis (agent loop vs single-shot) is
  huge and robust, while the contract-feedback toggle is a modest
  second-order effect.
- **No equivalence claim.** A non-significant result with wide CIs is
  "no detected difference", never equality.

## 5. Limitations

The pre-registered limitations all apply: held-out status is
time-sensitive (the fixture is now published); cells sharing an intent are
not independent (cell-level bootstrap is narrower than the intent-cluster
sensitivity); Arm A is temperature-pinned at 0.0 while B/C inherit the
provider default; provider identity is the requested alias (the GLM alias
reports `DeepSeek` in the response `model` field, and a backend
substitution cannot be fully ruled out); one host, one proxy; layer (d) is
a text proxy, not scientific or execution correctness; the default
`est_cost_usd` is a nominal price-table estimate, not a bill.

Campaign-specific additions:

- **Infrastructure contamination (the dominant limitation).** More than
  45% of engine-arm cells never completed a model turn: 101 Arm B / 114
  Arm C cells failed at the transport/rate-limit/harness-timeout layer
  (§2.3), and the harness's generic `template exited 1` hid this from the
  top-level error counts. The ITT estimates are therefore lower bounds on
  conditional capability, and the raw B-over-C direction is confounded by
  Arm C carrying 13 more infrastructure failures than Arm B. The
  exploratory no-infrastructure view is also non-significant (12 B-only vs
  6 C-only, p=0.2379, §2.4) and the generated-only rates put C at or near B
  on DeepSeek/GLM. **No arm-capability claim is supported by this
  campaign**; the v3 result is about the pre-registered product-contrast
  estimand under a degraded provider, not about model capability.
- **Harness recording gap.** `run_eval.py` records the engine-arm terminal
  error as `template exited 1`; the true cause is only in `cli.log`, which
  is gitignored. The post-hoc script recovers it, but future campaigns
  should record a sanitized terminal-cause category per cell in
  `result.json`/`results.json` (specified in the systematic-test plan).
- **Rate-limit confound.** 23 HTTP 429 cells (all Qwen) and a tail
  cascade degraded the Qwen Arm A stratum and part of the Qwen engine-arm
  tail. The frozen per-protocol rule excludes only zero-token transport
  cells; partially streamed throttle failures remain in every ITT
  analysis. The Qwen per-protocol sensitivity is even less powered
  (N=62, p=0.2668), and no conclusion depends on the throttled tail.
- **Host load.** Local refactor builds overlapped part of the campaign
  (see §2.3). Gate outcomes cannot be affected; wall-time comparisons
  involving that window are descriptive only.
- **Small per-provider N.** 66 paired cells per provider cannot resolve
  a single-digit percentage-point difference; the CIs above are wide.
  A clean capability measurement needs a stable-provider rerun (plan:
  `eval/frontier/GOVERNED_CAMPAIGN_SYSTEMATIC_TEST_PLAN_2026-12-03.md`).

## 6. Rubric sensitivity appendix

**Executed 2026-12-03 against the completed campaign; the control validity
check FAILED, so no arm comparison is reported and the appendix is
descriptive only.** The harness (`eval/frontier/rubric_sensitivity.py`;
prompt/system hashes `28880e0c…`/`532717ac…`; §§16–17) sampled 10 specified
intents (2 easy / 4 medium / 4 hard; frozen ids digest `9641a25e…`) × 3
arms × the three generator aliases at campaign seed 1 = 90 candidate
workflows. Only 32 were ratable; 58 were recorded `no_workflow` (those
cells generated nothing in the primary campaign — never scored 0, which is
reserved for "not a workflow"). Raters were the two non-generating
aliases: 56 scored workflow × rater records plus 8 missing records, **88
recorded call attempts in total** (78 sample + 10 control) against the
190-slot ceiling implied by 90 workflows × 2 raters + 10 control ratings.
The 8 missing records are all `empty_response` content failures — two
attempts each at the 8192-token budget, i.e. the thinking-style backends
again spent the whole budget on reasoning — not 429s; they skew to
full-contract (5) and syntax-only (3), with none in Arm A. Blinding
passed (0 `blinding_violation`).

Reliability on the 25 workflows with both rater scores: Cohen's kappa
**0.336** (95% percentile CI [−0.11, 1.00]) — below the 0.60 floor — while
ICC(2,1) absolute agreement is **0.806** ([0.555, 0.921]) — above the 0.70
floor. The pre-registered OR rule therefore marks the reliability floor
met, but the kappa side and the low complete-pair count must be read
together and neither should be treated as a precise estimate.

Controls: the negative controls separated as expected (criterion-1 mean
1.0 ≤ 2; total mean 9.0 ≤ 12), but the correct-control group scored
**below** the pre-registered bound (criterion-1 mean 3.5 < 4; total mean
14.0 < 18): `wgbs_bismark_correct` reached 4.5/15.5, while the
over-constraint control `wgbs_bwameth_methyldackel` scored 2.5/12.5 and
dragged the group mean down. The validity check failed
(`correct_controls_scored_too_low`). Per §10 the rubric fails if it cannot
separate the controls, so **no arm comparison is reported**, no
adjudicated score exists, and no human expert spot-check was available.
The appendix is exploratory and not independent (the raters share the
generators' service/family); it licenses no arm claim, and the
deterministic layer (d) remains the primary outcome. Two selection facts
limit even a descriptive reading: the 32 ratable workflows are conditional
on generation (`generated = true` in the primary campaign), so they are a
non-random subset of the 90 candidates that over-represents engine-arm
successes, and the 8 missing ratings are arm-skewed (5 full-contract, 3
syntax-only, 0 unconstrained). The run was not repeated or tuned after
seeing this result (that would be post-hoc). Raw scores, rationales,
usage, attempts, seeds, prompt hashes, the sample manifest, and the
failure reasons are committed in
`docs/superpowers/audits/data/ai-synthesis-ablation-v3-20261201-010115-rubric.json`
(Markdown summary: `…-rubric.md`).

## 7. Evidence and reproducibility

Committed under `docs/superpowers/audits/data/`:

- `ai-synthesis-ablation-v3-20261201-010115-results.json` — sanitized
  harness record (648 runs; absolute paths/endpoint/credentials
  stripped)
- `ai-synthesis-ablation-v3-20261201-010115-cells.json` — compact
  per-cell manifest (arm, intent, seed, tokens, wall, sanitized error,
  provider aliases, argv, workflow SHA-256, timestamps)
- `ai-synthesis-ablation-v3-20261201-010115-stats.json` / `.md` — frozen
  instrument output (2,000 bootstrap resamples; per-provider primary,
  pooled secondary, interaction, tiers, per-protocol, vague/all-cells,
  intent-level sensitivities, limitations)
- `ai-synthesis-ablation-v3-20261201-010115-rubric.json` / `.md` — rubric
  appendix evidence (sample manifest, raw scores/rationales, reliability,
  controls, failure reasons)
- `ai-synthesis-ablation-v3-20261201-010115-mechanism.json` — post-hoc
  terminal-cause classification and the exploratory no-infrastructure /
  generated-only analyses (§2.4), produced by
  `eval/frontier/v3_mechanism_analysis.py` (provider-free tests)

The future stable-provider systematic test plan (not pre-registered, not
executed) is `eval/frontier/GOVERNED_CAMPAIGN_SYSTEMATIC_TEST_PLAN_2026-12-03.md`.

Raw per-cell artifacts (workflows, gate JSON, `cli.log`, `session.json`,
`argv.json`) stay under the gitignored `eval/frontier/results/` directory
and are reproducible from the frozen harness, fixture, cell plan, and
binary hashes above. The analysis command is the pre-registered one:

```bash
python3 eval/frontier/statistical_report.py \
  --results-dir eval/frontier/results/governed-v3-20261201-010115 \
  --bootstrap-rounds 2000 \
  --out-json docs/superpowers/audits/data/ai-synthesis-ablation-v3-20261201-010115-stats.json \
  --out-md docs/superpowers/audits/data/ai-synthesis-ablation-v3-20261201-010115-stats.md
```

The instrument validates the frozen cell plan and fails closed on any
missing/extra cell; it does not see any provider credential.

## Post-hoc disclosure (2026-12-06)

This section is an APPEND-ONLY addendum, written after the report above
was finalized (issue #1520, item OPT-12). Nothing in sections 1–7 — the
execution record, numbers, conclusions, or limitations — has been
rewritten, and the frozen campaign evidence and artifacts are untouched.

**The A-arm result carries an undisclosed output-budget asymmetry.** The
v3 campaign ran Arm A (unconstrained baseline) under a harness-hardcoded
`max_tokens = 8192` on its direct provider call, while Arms B and C ran
the engine under the frozen `OXO_FLOW_AI_MAX_TOKENS = 16384` that §2
records as the campaign budget env. Section 5 already discloses the
temperature asymmetry (Arm A pinned at 0.0, B/C at the provider
default); the output-budget asymmetry was NOT listed there and is
disclosed here for the first time. The §3 terminal-cause table even
observed the consequence without naming the mechanism: 92 Arm A cells
failed with "No extractable TOML", many "at the 8192-token cap" — a cap
the engine arms never faced.

**The A-arm headline is a bundle.** The Arm A 0/198 result is therefore
not a single-manipulation contrast. It bundles prompt (bare one-shot
prompt vs the engine's agent loop), tools (none vs the engine's tool
calling), loop/rounds, feedback (none vs validation feedback),
temperature (0.0 vs the provider default), and output budget (8192 vs
16384). Every statement in sections 3–4 that reads Arm A as a baseline
should be understood as carrying all six factors at once; in particular,
some Arm A cells that produced no TOML were truncated at the smaller cap
rather than demonstrating model inability.

**Removed for future campaigns.** As of 2026-12-06 the collection
harness (`eval/frontier/run_eval.py`) derives Arm A's budget from the
same frozen constant the engine arms are verified against
(`statistical_report.FROZEN_BUDGET_ENV["OXO_FLOW_AI_MAX_TOKENS"]`), so
one pre-registered output budget (16384) governs every arm, and
`eval/frontier/test_arm_budget_parity.py` fails the harness test suite
if Arm A's wire budget ever differs from the engine budget env again.
Temperature stays an explicit, per-arm declared constant (Arm A 0.0, B/C
provider default) — still an asymmetry, still disclosed, no longer an
accident of a helper default. The next campaign's pre-registration must
state the single budget explicitly.

**Note for OPT-11.** The integrity summary planned in #1520 OPT-11
should carry the per-arm budget: `run_eval.py` now records an additive
`arm_sampling` block in each dataset's `results.json` (the per-arm
`max_tokens` and `temperature` as actually applied), and future
integrity summaries should quote that block instead of re-deriving the
budgets from harness source.
