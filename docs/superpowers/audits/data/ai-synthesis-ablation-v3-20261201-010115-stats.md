# Paired Statistical Benchmark Report

> Primary population: specified intents; vague excluded. Paired cells: 198. Source files: 1.

> The deliberately vague intents are EXCLUDED from the primary
> metrics, every tier aggregate, and every paired test in this report.
> They are reported descriptively and included only in the labeled
> all-cells sensitivity; they are never compared against the
> specified tiers.

> **v3 held-out campaign.** Pre-registered provider family: DeepSeek, GLM, Qwen (requested aliases, grouped by the harness `model` field). Primary outcome: layer (d); primary test: per-provider Arm B vs Arm C exact McNemar, Holm over the provider family. The endpoint's response `model` field is evidence only (the GLM alias reports `DeepSeek` in it).

> **Resource basis.** Actual cash cost: $0.00 — The three requested models run on the CSU (school) free model service; the actual cash cost of the campaign is $0. `est_cost_usd` (and every mean_cost_usd field) is a nominal price-table estimate produced by the harness, not a bill. Tokens and wall time are the pre-registered resource measures.

## 1. Analysis provenance and plan validation

| Item | Value |
| :--- | :--- |
| Plan status | validated |
| Primary label | pre-registered |
| Planned N | 33 specified intents × 2 seeds × 3 requested aliases = 198 primary paired cells/arm (66 per provider); 216 all-cells/arm; 648 campaign cells |
| Actual paired N (primary population) | 198 |
| Actual cells per arm (all) | 216 |
| Seeds | [1, 2] (declared count 2) |
| Provider | openai |
| Model | ['DeepSeek', 'GLM', 'Qwen'] |
| Run order | interleaved |
| Execution profile | compact |
| Attempts / max_retries | 1 / None |
| Budget env | OXO_FLOW_AI_MAX_TOKENS=16384; OXO_FLOW_AI_TIMEOUT_SECS=600 |
| Credentials source | config |
| Judge | v3 (primary layer gates_fidelity_method_steps_method_guard) |
| Arm A protocol (resolved) | openai |
| Intent set | custom |
| intents_sha256 | `5c7d882ab1a14f857214d72859542af973b4a986241339591c39b6e0f3cda954` |
| harness_sha256 | `abd7b27afa08f6433e9945b54262de211e59cf6bfc378683037833b9db6d5edb` |
| binary_sha256 | `519da7343350bfb4d5daf1be5af116c5d090c47ee33739c920cef3da1a75ed31` |
| cell_plan_sha256 | `c270e5810eeb6df1d56cf66bc416a422768f01da4e78a88841aea14dcd3417f6` |
| Cell plan verification | verified |
| Analysis instrument | `eval/frontier/statistical_report.py` sha256 `b304e9998849fe5b6cbe62653d9008c6ee9929c4246b8ae6250be1d6ce744f00` |
| Provider family | DeepSeek, GLM, Qwen (requested aliases) |
| Provider grouping | requested model alias (harness `model` field) |
| Primary layer | gates_fidelity_method_steps_method_guard |
| Primary test | exact_two_sided_mcnemar_holm_per_provider |
| Secondary test | pooled_sign_test |
| Secondary test status | post_data_label_correction |
| Resource basis | actual cash cost $0.00 — The three requested models run on the CSU (school) free model service; the actual cash cost of the campaign is $0. |

Exclusions:

- **primary** — intention-to-treat over every attempted specified cell: a zero-token transport/timeout/HTTP failure stays in N and counts as a failure; nothing is imputed or re-run
- **vague** — vague intents never enter the primary metrics, tier aggregates, or paired tests; they are reported descriptively and in the labeled all-cells sensitivity only
- **per_protocol** — secondary sensitivity only: a cell is excluded when generated=false, input_tokens=0, output_tokens=0, and its recorded error is a transport/timeout/HTTP-status string; content failures are never excluded, and a pair is dropped when either arm's cell is infrastructure
- **partial_datasets** — partial datasets are never combined: this instrument refuses multiple results.json files and any v2 or v3 dataset that does not match its frozen cell plan (missing/extra cells fail closed, never silently shrink N)

## 2. Provider analysis — PRE-REGISTERED PRIMARY (per-provider Arm B vs Arm C, exact McNemar + Holm)

> Provider family (requested aliases): **DeepSeek, GLM, Qwen**. Cells are grouped by the requested alias the harness records (`model` / `requested_model`). The endpoint's response `model` field is evidence only, never an identity key.

> Pre-freeze probe (2026-11-30): the service's `/models` list names DeepSeek, GLM, Qwen; the response `model` field reported {'DeepSeek': 'DeepSeek', 'GLM': 'DeepSeek', 'Qwen': 'Qwen'}. The endpoint's response `model` field is not a reliable identity discriminator: the GLM alias reports `DeepSeek` in that field. It is recorded as evidence only. The operator's service contract and the `/models` list (DeepSeek, GLM, Qwen) define the three providers, and a backend substitution cannot be fully ruled out from the response alone; a substitution would be a reported limitation, never silently normalized.

| Provider (requested alias) | Specified cells | b / c | Exact two-tailed p | Holm p (3-provider family) | Significant |
| :--- | :---: | :---: | :---: | :---: | :---: |
| **DeepSeek** | 66 | 3 / 9 | 0.1460 | 0.4380 | NO |
| **GLM** | 66 | 6 / 10 | 0.4545 | 0.6035 | NO |
| **Qwen** | 66 | 5 / 10 | 0.3018 | 0.6035 | NO |

> Per-provider exact two-sided McNemar on the specified-intent layer-(d) outcome; Holm step-down across the fixed three-provider family. The pooled row below is secondary. alpha = 0.05; Holm family size = 3.

**Secondary — pooled exact sign test (equal-weight provider strata).**
> Pooled exact paired sign test over provider-stratified discordant pairs. Conditional on each provider's discordant total, every discordant pair favors either arm with probability 1/2 under the null; with equal per-pair weights the pooled count is Binomial over the summed discordant total. Two-sided exact p. This is numerically the pooled unstratified binomial; the provider-stratified conditioning is described by the strata and the van Elteren sensitivity, not by a separate stratified primary p.

| Stratum | b | c | Discordant |
| :--- | :---: | :---: | :---: |
| DeepSeek | 3 | 9 | 12 |
| GLM | 6 | 10 | 16 |
| Qwen | 5 | 10 | 15 |

| Pooled result | Value |
| :--- | :--- |
| Pooled b / c | 14 / 29 (43 discordant) |
| Exact two-sided p (equal per-pair weight) | 0.0315 |
| van Elteren weighted exact p (sensitivity) | 0.0187 |
| Asymptotic paired chi-square p (sensitivity) | 0.0222 |

**Exploratory — provider × arm interaction (difference in differences).**
> Exploratory pairwise difference in the Arm C - Arm B pass-rate difference across requested provider aliases. No p-value and no directional claim; the per-provider primary contrasts are unchanged. The percentile CI resamples provider-specific (model, intent) cluster; every seed of a resampled intent travels with it (2000 resamples, RNG seed 44).

| Provider pair | Difference in differences (C−B) | 95% CI |
| :--- | :---: | :---: |
| DeepSeek vs GLM | -0.030 | [-0.197, 0.121] |
| DeepSeek vs Qwen | -0.015 | [-0.182, 0.151] |
| GLM vs Qwen | +0.015 | [-0.167, 0.197] |

> Per-provider C−B: DeepSeek: C−B -0.091 (CI [-0.197, 0.000]); GLM: C−B -0.061 (CI [-0.197, 0.076]); Qwen: C−B -0.076 (CI [-0.197, 0.045]).

### Provider DeepSeek

> Requested alias **DeepSeek**; endpoint-reported `model` values: {'(unreported)': 20, 'DeepSeek': 196}. Grouping is by the requested alias: The endpoint's response `model` field is not a reliable identity discriminator: the GLM alias reports `DeepSeek` in that field. It is recorded as evidence only. The operator's service contract and the `/models` list (DeepSeek, GLM, Qwen) define the three providers, and a backend substitution cannot be fully ruled out from the response alone; a substitution would be a reported limitation, never silently normalized.

| Arm | Description | Cells | Pass@1 | Cell bootstrap 95% CI | Intent-cluster bootstrap 95% CI | Mean Tokens (ITT) | Mean Cost $ (ITT) | Mean Wall s (completed) |
| :--- | :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| **ARM_A** | Arm A (Unconstrained Baseline) | 66 | **0.0%** | [0.000, 0.000] | [0.000, 0.000] | 4460 | $0.0047 | 93 |
| **ARM_B** | Arm B (Syntax + Structural Feedback Only) | 66 | **48.5%** | [0.364, 0.606] | [0.348, 0.636] | 64791 | $0.0277 | 346 |
| **ARM_C** | Arm C (BioTypes + Scientific Preflight + Deep-Check) | 66 | **39.4%** | [0.273, 0.515] | [0.273, 0.530] | 64552 | $0.0266 | 353 |

Within-provider A/B/C contrasts (secondary; Holm over the three contrasts):

These within-provider contrasts are secondary descriptions.
The pre-registered primary is the per-provider Arm C vs Arm B
contrast in the provider table above; this table's Holm
adjustment is over the three within-provider contrasts.

| Contrast | Discordant (b/c) | Exact two-tailed p | Holm exact p | Significant (exact Holm, $\alpha=0.05$) |
| :--- | :---: | :---: | :---: | :---: |
| **ARM B VS ARM A** | 32 / 0 | 4.6566e-10 | 1.3970e-09 | **YES** (Holm exact p < 0.05) |
| **ARM C VS ARM B (secondary within-provider)** | 3 / 9 | 0.1460 | 0.1460 | NO |
| **ARM C VS ARM A** | 26 / 0 | 2.9802e-08 | 5.9605e-08 | **YES** (Holm exact p < 0.05) |

**Sensitivity — asymptotic Edwards continuity-corrected $\chi^2$ (Holm), explicitly NOT the primary test.** It is reported for continuity only and may disagree with the exact primary near the 0.05 boundary.

| Contrast | $\chi^2$ (df=1) | Edwards $p$ | Holm Edwards $p$ | Significant (asymptotic sensitivity) |
| :--- | :---: | :---: | :---: | :---: |
| ARM B VS ARM A | 30.0312 | 4.2617e-08 | 1.2785e-07 | yes (sensitivity only) |
| ARM C VS ARM B (secondary within-provider) | 2.0833 | 0.1489 | 0.1489 | no |
| ARM C VS ARM A | 24.0385 | 9.4566e-07 | 1.8913e-06 | yes (sensitivity only) |

Success decomposition (cumulative judge layers):

| Arm | (a) gates only | (b) gates + fidelity | (c) gates + fidelity + method guard | (d) gates + fidelity + method steps + method guard | Guard-only blocks | Step-only blocks |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: |
| **ARM_A** | 0/66 (0.0%) | 0/66 (0.0%) | 0/66 (0.0%) | 0/66 (0.0%) | 0 | 0 |
| **ARM_B** | 36/66 (54.5%) | 36/66 (54.5%) | 36/66 (54.5%) | 32/66 (48.5%) | 0 | 4 |
| **ARM_C** | 29/66 (43.9%) | 29/66 (43.9%) | 29/66 (43.9%) | 26/66 (39.4%) | 0 | 3 |

The layers are cumulative: (b) includes (a), (c) includes (b), and (d) includes (c). Layer (d) is the primary success outcome for intent set v3, derived from gates ∧ fidelity ∧ method steps ∧ method guard. `Guard-only blocks` counts cells that reach layer (b) but name a declared forbidden method; `Step-only blocks` counts cells that reach layer (c) but miss a declared method step. Neither layer is a scientific judge.

Per-tier pass rates (specified intents, layer (d)):

| Arm | easy | hard | medium |
| :--- | :---: | :---: | :---: |
| **ARM_A** | 0/8 (0.0%) | 0/34 (0.0%) | 0/24 (0.0%) |
| **ARM_B** | 4/8 (50.0%) | 13/34 (38.2%) | 15/24 (62.5%) |
| **ARM_C** | 4/8 (50.0%) | 13/34 (38.2%) | 9/24 (37.5%) |

Per-protocol infrastructure sensitivity: arm_a 14, arm_b 9, arm_c 14; B vs C N=49 dropped=17 b/c=2/4 p=0.6875.

Vague intents (descriptive only): arm_a 0/6, arm_b 6/6, arm_c 5/6.

All-cells sensitivity (vague included; 72 paired cells/arm): arm_a 0/72, arm_b 38/72, arm_c 31/72.

### Provider GLM

> Requested alias **GLM**; endpoint-reported `model` values: {'(unreported)': 13, 'DeepSeek': 69, 'GLM': 134}. Grouping is by the requested alias: The endpoint's response `model` field is not a reliable identity discriminator: the GLM alias reports `DeepSeek` in that field. It is recorded as evidence only. The operator's service contract and the `/models` list (DeepSeek, GLM, Qwen) define the three providers, and a backend substitution cannot be fully ruled out from the response alone; a substitution would be a reported limitation, never silently normalized.

| Arm | Description | Cells | Pass@1 | Cell bootstrap 95% CI | Intent-cluster bootstrap 95% CI | Mean Tokens (ITT) | Mean Cost $ (ITT) | Mean Wall s (completed) |
| :--- | :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| **ARM_A** | Arm A (Unconstrained Baseline) | 66 | **0.0%** | [0.000, 0.000] | [0.000, 0.000] | 6285 | $0.0133 | 116 |
| **ARM_B** | Arm B (Syntax + Structural Feedback Only) | 66 | **40.9%** | [0.288, 0.530] | [0.258, 0.561] | 64808 | $0.0564 | 398 |
| **ARM_C** | Arm C (BioTypes + Scientific Preflight + Deep-Check) | 66 | **34.8%** | [0.242, 0.470] | [0.212, 0.500] | 63912 | $0.0537 | 422 |

Within-provider A/B/C contrasts (secondary; Holm over the three contrasts):

These within-provider contrasts are secondary descriptions.
The pre-registered primary is the per-provider Arm C vs Arm B
contrast in the provider table above; this table's Holm
adjustment is over the three within-provider contrasts.

| Contrast | Discordant (b/c) | Exact two-tailed p | Holm exact p | Significant (exact Holm, $\alpha=0.05$) |
| :--- | :---: | :---: | :---: | :---: |
| **ARM B VS ARM A** | 27 / 0 | 1.4901e-08 | 4.4703e-08 | **YES** (Holm exact p < 0.05) |
| **ARM C VS ARM B (secondary within-provider)** | 6 / 10 | 0.4545 | 0.4545 | NO |
| **ARM C VS ARM A** | 23 / 0 | 2.3842e-07 | 4.7684e-07 | **YES** (Holm exact p < 0.05) |

**Sensitivity — asymptotic Edwards continuity-corrected $\chi^2$ (Holm), explicitly NOT the primary test.** It is reported for continuity only and may disagree with the exact primary near the 0.05 boundary.

| Contrast | $\chi^2$ (df=1) | Edwards $p$ | Holm Edwards $p$ | Significant (asymptotic sensitivity) |
| :--- | :---: | :---: | :---: | :---: |
| ARM B VS ARM A | 25.037 | 5.6329e-07 | 1.6899e-06 | yes (sensitivity only) |
| ARM C VS ARM B (secondary within-provider) | 0.5625 | 0.4533 | 0.4533 | no |
| ARM C VS ARM A | 21.0435 | 4.4944e-06 | 8.9887e-06 | yes (sensitivity only) |

Success decomposition (cumulative judge layers):

| Arm | (a) gates only | (b) gates + fidelity | (c) gates + fidelity + method guard | (d) gates + fidelity + method steps + method guard | Guard-only blocks | Step-only blocks |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: |
| **ARM_A** | 0/66 (0.0%) | 0/66 (0.0%) | 0/66 (0.0%) | 0/66 (0.0%) | 0 | 0 |
| **ARM_B** | 32/66 (48.5%) | 32/66 (48.5%) | 31/66 (47.0%) | 27/66 (40.9%) | 1 | 4 |
| **ARM_C** | 29/66 (43.9%) | 29/66 (43.9%) | 29/66 (43.9%) | 23/66 (34.8%) | 0 | 6 |

The layers are cumulative: (b) includes (a), (c) includes (b), and (d) includes (c). Layer (d) is the primary success outcome for intent set v3, derived from gates ∧ fidelity ∧ method steps ∧ method guard. `Guard-only blocks` counts cells that reach layer (b) but name a declared forbidden method; `Step-only blocks` counts cells that reach layer (c) but miss a declared method step. Neither layer is a scientific judge.

Per-tier pass rates (specified intents, layer (d)):

| Arm | easy | hard | medium |
| :--- | :---: | :---: | :---: |
| **ARM_A** | 0/8 (0.0%) | 0/34 (0.0%) | 0/24 (0.0%) |
| **ARM_B** | 6/8 (75.0%) | 8/34 (23.5%) | 13/24 (54.2%) |
| **ARM_C** | 4/8 (50.0%) | 9/34 (26.5%) | 10/24 (41.7%) |

Per-protocol infrastructure sensitivity: arm_a 2, arm_b 6, arm_c 7; B vs C N=57 dropped=9 b/c=5/9 p=0.4240.

Vague intents (descriptive only): arm_a 0/6, arm_b 3/6, arm_c 3/6.

All-cells sensitivity (vague included; 72 paired cells/arm): arm_a 0/72, arm_b 30/72, arm_c 26/72.

### Provider Qwen

> Requested alias **Qwen**; endpoint-reported `model` values: {'(unreported)': 25, 'Qwen': 191}. Grouping is by the requested alias: The endpoint's response `model` field is not a reliable identity discriminator: the GLM alias reports `DeepSeek` in that field. It is recorded as evidence only. The operator's service contract and the `/models` list (DeepSeek, GLM, Qwen) define the three providers, and a backend substitution cannot be fully ruled out from the response alone; a substitution would be a reported limitation, never silently normalized.

| Arm | Description | Cells | Pass@1 | Cell bootstrap 95% CI | Intent-cluster bootstrap 95% CI | Mean Tokens (ITT) | Mean Cost $ (ITT) | Mean Wall s (completed) |
| :--- | :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| **ARM_A** | Arm A (Unconstrained Baseline) | 66 | **0.0%** | [0.000, 0.000] | [0.000, 0.000] | 5693 | $0.0110 | 39 |
| **ARM_B** | Arm B (Syntax + Structural Feedback Only) | 66 | **45.5%** | [0.333, 0.576] | [0.318, 0.606] | 71232 | $0.0624 | 156 |
| **ARM_C** | Arm C (BioTypes + Scientific Preflight + Deep-Check) | 66 | **37.9%** | [0.258, 0.485] | [0.242, 0.530] | 70093 | $0.0612 | 162 |

Within-provider A/B/C contrasts (secondary; Holm over the three contrasts):

These within-provider contrasts are secondary descriptions.
The pre-registered primary is the per-provider Arm C vs Arm B
contrast in the provider table above; this table's Holm
adjustment is over the three within-provider contrasts.

| Contrast | Discordant (b/c) | Exact two-tailed p | Holm exact p | Significant (exact Holm, $\alpha=0.05$) |
| :--- | :---: | :---: | :---: | :---: |
| **ARM B VS ARM A** | 30 / 0 | 1.8626e-09 | 5.5879e-09 | **YES** (Holm exact p < 0.05) |
| **ARM C VS ARM B (secondary within-provider)** | 5 / 10 | 0.3018 | 0.3018 | NO |
| **ARM C VS ARM A** | 25 / 0 | 5.9605e-08 | 1.1921e-07 | **YES** (Holm exact p < 0.05) |

**Sensitivity — asymptotic Edwards continuity-corrected $\chi^2$ (Holm), explicitly NOT the primary test.** It is reported for continuity only and may disagree with the exact primary near the 0.05 boundary.

| Contrast | $\chi^2$ (df=1) | Edwards $p$ | Holm Edwards $p$ | Significant (asymptotic sensitivity) |
| :--- | :---: | :---: | :---: | :---: |
| ARM B VS ARM A | 28.0333 | 1.1949e-07 | 3.5847e-07 | yes (sensitivity only) |
| ARM C VS ARM B (secondary within-provider) | 1.0667 | 0.3017 | 0.3017 | no |
| ARM C VS ARM A | 23.04 | 1.5887e-06 | 3.1774e-06 | yes (sensitivity only) |

Success decomposition (cumulative judge layers):

| Arm | (a) gates only | (b) gates + fidelity | (c) gates + fidelity + method guard | (d) gates + fidelity + method steps + method guard | Guard-only blocks | Step-only blocks |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: |
| **ARM_A** | 0/66 (0.0%) | 0/66 (0.0%) | 0/66 (0.0%) | 0/66 (0.0%) | 0 | 0 |
| **ARM_B** | 31/66 (47.0%) | 31/66 (47.0%) | 31/66 (47.0%) | 30/66 (45.5%) | 0 | 1 |
| **ARM_C** | 28/66 (42.4%) | 28/66 (42.4%) | 28/66 (42.4%) | 25/66 (37.9%) | 0 | 3 |

The layers are cumulative: (b) includes (a), (c) includes (b), and (d) includes (c). Layer (d) is the primary success outcome for intent set v3, derived from gates ∧ fidelity ∧ method steps ∧ method guard. `Guard-only blocks` counts cells that reach layer (b) but name a declared forbidden method; `Step-only blocks` counts cells that reach layer (c) but miss a declared method step. Neither layer is a scientific judge.

Per-tier pass rates (specified intents, layer (d)):

| Arm | easy | hard | medium |
| :--- | :---: | :---: | :---: |
| **ARM_A** | 0/8 (0.0%) | 0/34 (0.0%) | 0/24 (0.0%) |
| **ARM_B** | 0/8 (0.0%) | 14/34 (41.2%) | 16/24 (66.7%) |
| **ARM_C** | 0/8 (0.0%) | 11/34 (32.4%) | 14/24 (58.3%) |

Per-protocol infrastructure sensitivity: arm_a 22, arm_b 3, arm_c 1; B vs C N=62 dropped=4 b/c=4/9 p=0.2668.

Vague intents (descriptive only): arm_a 0/6, arm_b 3/6, arm_c 1/6.

All-cells sensitivity (vague included; 72 paired cells/arm): arm_a 0/72, arm_b 33/72, arm_c 26/72.

## 3. Pooled analysis across requested aliases (descriptive; NOT the pre-registered primary)

| Arm | Description | Cells | Pass@1 | Cell bootstrap 95% CI | Intent-cluster bootstrap 95% CI | Mean Tokens (ITT) | Mean Cost $ (ITT) | Mean Wall s (completed) |
| :--- | :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| **ARM_A** | Arm A (Unconstrained Baseline) | 198 | **0.0%** | [0.000, 0.000] | [0.000, 0.000] | 5479 | $0.0097 | 82 |
| **ARM_B** | Arm B (Syntax + Structural Feedback Only) | 198 | **45.0%** | [0.384, 0.520] | [0.364, 0.540] | 66944 | $0.0488 | 300 |
| **ARM_C** | Arm C (BioTypes + Scientific Preflight + Deep-Check) | 198 | **37.4%** | [0.303, 0.444] | [0.293, 0.455] | 66186 | $0.0472 | 312 |

> Bootstrap unit: **cell** — one value per (model, intent, seed) cell; seeds of one intent are correlated, so this CI is narrower than a cluster bootstrap (pre-registered 2000 percentile resamples; RNG seed 42). The intent-cluster sensitivity resamples **model × intent (all seeds of a sampled intent)** (RNG seed 43).

## 4. Success decomposition (cumulative judge layers)

| Arm | (a) gates only | (b) gates + fidelity | (c) gates + fidelity + method guard | (d) gates + fidelity + method steps + method guard | Guard-only blocks | Step-only blocks |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: |
| **ARM_A** | 0/198 (0.0%) | 0/198 (0.0%) | 0/198 (0.0%) | 0/198 (0.0%) | 0 | 0 |
| **ARM_B** | 99/198 (50.0%) | 99/198 (50.0%) | 98/198 (49.5%) | 89/198 (45.0%) | 1 | 9 |
| **ARM_C** | 86/198 (43.4%) | 86/198 (43.4%) | 86/198 (43.4%) | 74/198 (37.4%) | 0 | 12 |

The layers are cumulative: (b) includes (a), (c) includes (b), and (d) includes (c). Layer (d) is the primary success outcome for intent set v3, derived from gates ∧ fidelity ∧ method steps ∧ method guard. `Guard-only blocks` counts cells that reach layer (b) but name a declared forbidden method; `Step-only blocks` counts cells that reach layer (c) but miss a declared method step. Neither layer is a scientific judge.

- **gates_only** — (a) gates only: validate, dry-run, and lint all exit 0. Certifies engine-acceptable structure; not tool choice or method.
- **gates_fidelity** — (b) gates + fidelity: (a) AND every `requires` entry is named in the artifact. Certifies the requested tool names appear; not that they are invoked correctly.
- **gates_fidelity_method_guard** — (c) gates + fidelity + method guard: (b) AND no declared `forbids` method is named. Certifies the specific audit-identified wrong methods are absent; not general scientific or execution correctness.
- **gates_fidelity_method_steps_method_guard** — (d) gates + fidelity + method steps + method guard: (c) AND every declared `method_steps` entry has one of its `any_of` spellings named in the artifact. Certifies the declared method keywords appear; it is a text proxy, not execution or scientific proof.

## 5. Pooled paired McNemar tests (descriptive; NOT the pre-registered primary)

These paired tests pool all requested aliases; they are
descriptive, not the pre-registered primary analysis. The
pre-registered primary is the per-provider Arm C vs Arm B
exact McNemar with Holm over the provider family (above).
A pooled estimate can mask opposite within-provider effects.

| Contrast | Discordant (b/c) | Exact two-tailed p | Holm exact p | Significant (exact Holm, $\alpha=0.05$) |
| :--- | :---: | :---: | :---: | :---: |
| **ARM B VS ARM A** | 89 / 0 | 3.2312e-27 | 9.6935e-27 | **YES** (Holm exact p < 0.05) |
| **ARM C VS ARM B (pooled descriptive; per-provider is primary)** | 14 / 29 | 0.0315 | 0.0315 | **YES** (Holm exact p < 0.05) |
| **ARM C VS ARM A** | 74 / 0 | 1.0588e-22 | 2.1176e-22 | **YES** (Holm exact p < 0.05) |

**Sensitivity — asymptotic Edwards continuity-corrected $\chi^2$ (Holm), explicitly NOT the primary test.** It is reported for continuity only and may disagree with the exact primary near the 0.05 boundary.

| Contrast | $\chi^2$ (df=1) | Edwards $p$ | Holm Edwards $p$ | Significant (asymptotic sensitivity) |
| :--- | :---: | :---: | :---: | :---: |
| ARM B VS ARM A | 87.0112 | 1.0967e-20 | 3.2900e-20 | yes (sensitivity only) |
| ARM C VS ARM B (pre-registered contrast; pooled) | 4.5581 | 0.0328 | 0.0328 | yes (sensitivity only) |
| ARM C VS ARM A | 72.0135 | 2.1637e-17 | 4.3273e-17 | yes (sensitivity only) |

## 6. Per-tier pass rates (specified intents; secondary)

| Arm | easy | hard | medium |
| :--- | :---: | :---: | :---: |
| **ARM_A** | 0/24 (0.0%) | 0/102 (0.0%) | 0/72 (0.0%) |
| **ARM_B** | 10/24 (41.7%) | 35/102 (34.3%) | 44/72 (61.1%) |
| **ARM_C** | 8/24 (33.3%) | 33/102 (32.4%) | 33/72 (45.8%) |

Counts are layer (d) passes over specified cells in each tier.

## 7. Per-protocol infrastructure sensitivity (secondary)

> Predicate: generated=false AND input_tokens=0 AND output_tokens=0 AND the recorded run/session error matches a transport, timeout, or HTTP-status string.
> Scope: closed, conservative text heuristic over the recorded error strings; unrecognized DNS/TLS wordings stay in the analysis rather than being excluded (never a false exclusion).
> Pairing rule: a (model, intent, seed) pair is dropped when either arm's cell is infrastructure-classified; content failures are never excluded.

| Arm | Infrastructure cells |
| :--- | :---: |
| **ARM_A** | 38 |
| **ARM_B** | 18 |
| **ARM_C** | 22 |

| Contrast | Paired cells | Dropped pairs | b / c | Exact p | Holm exact p (sensitivity) |
| :--- | :---: | :---: | :---: | :---: | :---: |
| ARM B VS ARM A | 150 | 48 | 83 / 0 | 2.0680e-25 | 6.2039e-25 |
| ARM C VS ARM B (primary contrast) | 168 | 30 | 11 / 22 | 0.0801 | 0.0801 |
| ARM C VS ARM A | 142 | 56 | 67 / 0 | 1.3553e-20 | 2.7105e-20 |

## 8. Vague intents (descriptive only)

> Deliberately vague intents; reported separately and never compared against the specified tiers.

| Arm | Cells | Pass | Rate |
| :--- | :---: | :---: | :---: |
| **ARM_A** | 18 | 0 | 0.0% |
| **ARM_B** | 18 | 12 | 66.7% |
| **ARM_C** | 18 | 9 | 50.0% |

## 9. Sensitivity: all cells including vague (not the primary analysis)

> SENSITIVITY ONLY: all cells including the vague intents; not the primary analysis

| Arm | Description | Cells | Pass@1 | Cell bootstrap 95% CI | Intent-cluster bootstrap 95% CI | Mean Tokens (ITT) | Mean Cost $ (ITT) | Mean Wall s (completed) |
| :--- | :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| **ARM_A** | Arm A (Unconstrained Baseline) | 216 | **0.0%** | [0.000, 0.000] | [0.000, 0.000] | 5344 | $0.0094 | 79 |
| **ARM_B** | Arm B (Syntax + Structural Feedback Only) | 216 | **46.8%** | [0.403, 0.532] | [0.389, 0.551] | 67484 | $0.0485 | 294 |
| **ARM_C** | Arm C (BioTypes + Scientific Preflight + Deep-Check) | 216 | **38.4%** | [0.319, 0.449] | [0.306, 0.463] | 67210 | $0.0473 | 310 |

Paired tests over all cells:

McNemar's test is applied only after exact cell matching across all arms.
The exact two-sided McNemar is the **pre-registered primary** test; the
significance column below judges the Holm step-down adjusted exact
p-value over the fixed three-contrast family (raw values alongside).
The pre-registered primary contrast is **Arm C vs Arm B**.

| Contrast | Discordant (b/c) | Exact two-tailed p | Holm exact p | Significant (exact Holm, $\alpha=0.05$) |
| :--- | :---: | :---: | :---: | :---: |
| **ARM B VS ARM A** | 101 / 0 | 7.8886e-31 | 2.3666e-30 | **YES** (Holm exact p < 0.05) |
| **ARM C VS ARM B — PRE-REGISTERED PRIMARY** | 16 / 34 | 0.0153 | 0.0153 | **YES** (Holm exact p < 0.05) |
| **ARM C VS ARM A** | 83 / 0 | 2.0680e-25 | 4.1359e-25 | **YES** (Holm exact p < 0.05) |

**Sensitivity — asymptotic Edwards continuity-corrected $\chi^2$ (Holm), explicitly NOT the primary test.** It is reported for continuity only and may disagree with the exact primary near the 0.05 boundary.

| Contrast | $\chi^2$ (df=1) | Edwards $p$ | Holm Edwards $p$ | Significant (asymptotic sensitivity) |
| :--- | :---: | :---: | :---: | :---: |
| ARM B VS ARM A | 99.0099 | 2.5614e-23 | 7.6842e-23 | yes (sensitivity only) |
| ARM C VS ARM B (primary contrast) | 5.78 | 0.0162 | 0.0162 | yes (sensitivity only) |
| ARM C VS ARM A | 81.012 | 2.2765e-19 | 4.5529e-19 | yes (sensitivity only) |

## 10. Intent-level sensitivity (seed-clustered; primary population)

Descriptive sensitivity only: each `(model, intent)` cluster is
collapsed to one binary outcome across its seeds and the exact test
is repeated at N = number of clusters. `all` = passed every seed,
`any` = passed at least one, `majority` = passed more than half.
The cell-level exact test above remains the pre-registered primary.

| Rule | A vs B (b/c, exact p) | B vs C (b/c, exact p) | A vs C (b/c, exact p) |
| :--- | :---: | :---: | :---: |
| all | 33/0, 2.3283e-10 | 4/12, 0.0768 | 25/0, 5.9605e-08 |
| any | 56/0, 2.7756e-17 | 7/14, 0.1892 | 49/0, 3.5527e-15 |
| majority | 33/0, 2.3283e-10 | 4/12, 0.0768 | 25/0, 5.9605e-08 |

## 11. Limitations

- The 36 v3 intents were authored before any v3 campaign and independently audited (docs/superpowers/audits/data/intents-v3-audit-2026-11-30.md); held-out status is time-sensitive because publishing the fixture exposes it, and no confirmatory or publication claim is made.
- Cells are (model, intent, seed) pairs. Repeated seeds of one intent are not independent units (PR-01 rule 2); the pre-registered primary is the per-provider cell-level exact test, with an intent-level collapse and an intent-cluster bootstrap as labeled sensitivities.
- The default percentile bootstrap resamples CELLS, so correlated seeds of one intent make it narrower than a cluster bootstrap; the intent-cluster CI is reported alongside as a sensitivity.
- Temperature is asymmetric by design: Arm A is pinned to 0.0 (where honored); Arms B/C inherit the provider default and are unpinned.
- Provider identity is the REQUESTED model alias recorded by the harness (model/requested_model); the endpoint's response `model` field is not a reliable identity discriminator (the GLM alias reports `DeepSeek` in that field). The operator's service contract and the `/models` list define the three providers; a backend substitution cannot be fully ruled out from the response alone and would be a reported limitation.
- One host, one process; the campaign's requests go to the operator's single proxy, whose routing or quantization may change without notice.
- Success layer (d) certifies gate-passing structure, named-tool presence, absence of declared forbidden methods, and presence of each declared method step's keyword. It is a text proxy and does not certify scientific, methodological, or execution correctness.
- The per-protocol exclusion is a closed, conservative text classification of recorded error strings; unrecognized DNS/TLS wordings stay in the analysis (never a false exclusion), and cells without generation metadata are not classified.
- The harness `est_cost_usd` is a nominal price-table estimate, not a bill: the CSU model service is free to the operator, so the actual cash cost is $0 and tokens / wall time are the resource measures. Cost is never an exclusion criterion.
- The pooled exact sign test over provider strata is a secondary analysis and a post-data label correction: the frozen label implied a stratified primary p-value, but the implementation pooled discordant pairs. The computation and p-values are unchanged; the pre-registered label is retained for audit, and any stratified interpretation is exploratory. It does not replace the per-provider primary contrasts, and the provider × arm interaction is exploratory (no p-value, no directional claim).
- No POSITIVE/NEGATIVE publication decision, peer review, or independent sign-off is claimed; PR-05 remains pending.

## 12. Interpretation

- Results are descriptive for the matched cells listed in the source files.
- Significance does not establish generalization beyond the sampled intents, models, seeds, and execution environment.
- Repair capability must be reported separately from static detection.
- Success layer (d) certifies gate-passing structure, named-tool presence, absence of declared wrong methods, and presence of each declared method-step keyword. It is a text proxy and does not certify scientific, methodological, or execution correctness.
- Provider identity is the requested model alias; the endpoint response field is not a reliable discriminator, and a backend substitution cannot be fully ruled out from the response alone.