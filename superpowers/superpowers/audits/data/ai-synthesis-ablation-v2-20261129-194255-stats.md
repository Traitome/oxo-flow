# Paired Statistical Benchmark Report

> Primary population: specified intents; vague excluded. Paired cells: 99. Source files: 1.

> The deliberately vague intents are EXCLUDED from the primary
> metrics, every tier aggregate, and every paired test in this report.
> They are reported descriptively and included only in the labeled
> all-cells sensitivity; they are never compared against the
> specified tiers.

## 1. Analysis provenance and plan validation

| Item | Value |
| :--- | :--- |
| Plan status | validated |
| Primary label | pre-registered |
| Planned N | 33 specified intents × 3 seeds = 99 primary paired cells/arm; 108 all-cells/arm; 324 campaign cells |
| Actual paired N (primary population) | 99 |
| Actual cells per arm (all) | 108 |
| Seeds | [1, 2, 3] (declared count 3) |
| Provider | openai |
| Model | DeepSeek |
| Run order | interleaved |
| Execution profile | compact |
| Attempts / max_retries | 1 / None |
| Budget env | OXO_FLOW_AI_MAX_TOKENS=16384; OXO_FLOW_AI_TIMEOUT_SECS=600 |
| Credentials source | config |
| Judge | v2 (primary layer gates_fidelity_method_guard) |
| Arm A protocol (resolved) | openai |
| Intent set | v2 |
| intents_sha256 | `11d4686e79689882e62382fa187617bdb3c125fabc7ae1798db7e8aad2cd4fe2` |
| harness_sha256 | `de71c53bef73e2a83ab59d0d73efd9efe33f229cef94069ef03a22759eae7a39` |
| binary_sha256 | `9b5d521795e8d7f4bbe54a11dc86924985a943b6857c6a6b78b9098d4e2598d9` |
| cell_plan_sha256 | `7ec5eb09c95b3aad64d15bef60682afeb9265765dc85b3052df1aa0b24514a00` |
| Cell plan verification | verified |
| Analysis instrument | `eval/frontier/statistical_report.py` sha256 `52028fb59dc1cdd7c8cc4c4209782b2d5928330c82b5a4758bd910126ed077b4` |

Exclusions:

- **primary** — intention-to-treat over every attempted specified cell: a zero-token transport/timeout/HTTP failure stays in N and counts as a failure; nothing is imputed or re-run
- **vague** — vague intents never enter the primary metrics, tier aggregates, or paired tests; they are reported descriptively and in the labeled all-cells sensitivity only
- **per_protocol** — secondary sensitivity only: a cell is excluded when generated=false, input_tokens=0, output_tokens=0, and its recorded error is a transport/timeout/HTTP-status string; content failures are never excluded, and a pair is dropped when either arm's cell is infrastructure
- **partial_datasets** — partial datasets are never combined: this instrument refuses multiple results.json files and any v2 dataset that does not match the frozen cell plan (missing/extra cells fail closed, never silently shrink N)

## 2. Primary analysis: arms & pass@1 (specified intents; vague excluded)

| Arm | Description | Cells | Pass@1 | Cell bootstrap 95% CI | Intent-cluster bootstrap 95% CI | Mean Tokens (ITT) | Mean Cost $ (ITT) |
| :--- | :--- | :---: | :---: | :---: | :---: | :---: | :---: |
| **ARM_A** | Arm A (Unconstrained Baseline) | 99 | **0.0%** | [0.000, 0.000] | [0.000, 0.000] | 3869 | $0.0041 |
| **ARM_B** | Arm B (Syntax + Structural Feedback Only) | 99 | **72.7%** | [0.636, 0.818] | [0.596, 0.849] | 60741 | $0.0255 |
| **ARM_C** | Arm C (BioTypes + Scientific Preflight + Deep-Check) | 99 | **71.7%** | [0.626, 0.808] | [0.576, 0.849] | 70176 | $0.0295 |

> Bootstrap unit: **cell** — one value per (model, intent, seed) cell; seeds of one intent are correlated, so this CI is narrower than a cluster bootstrap (pre-registered 2000 percentile resamples; RNG seed 42). The intent-cluster sensitivity resamples **model × intent (all seeds of a sampled intent)** (RNG seed 43).

## 3. Success decomposition (cumulative judge layers)

| Arm | (a) gates only | (b) gates + fidelity | (c) gates + fidelity + method guard | Guard-only blocks |
| :--- | :---: | :---: | :---: | :---: |
| **ARM_A** | 0/99 (0.0%) | 0/99 (0.0%) | 0/99 (0.0%) | 0 |
| **ARM_B** | 72/99 (72.7%) | 72/99 (72.7%) | 72/99 (72.7%) | 0 |
| **ARM_C** | 71/99 (71.7%) | 71/99 (71.7%) | 71/99 (71.7%) | 0 |

The layers are cumulative: (b) includes (a), (c) includes (b). Layer (c) is the primary success outcome, derived from gates ∧ fidelity ∧ method guard. `Guard-only blocks` counts cells that reach layer (b) but name a declared forbidden method — the only cells the v2 method guard can change relative to the historical v1 judge.

- **gates_only** — (a) gates only: validate, dry-run, and lint all exit 0. Certifies engine-acceptable structure; not tool choice or method.
- **gates_fidelity** — (b) gates + fidelity: (a) AND every `requires` entry is named in the artifact. Certifies the requested tool names appear; not that they are invoked correctly.
- **gates_fidelity_method_guard** — (c) gates + fidelity + method guard: (b) AND no declared `forbids` method is named. Certifies the specific audit-identified wrong methods are absent; not general scientific or execution correctness.

## 4. Primary paired hypothesis testing (exact McNemar + Holm)

McNemar's test is applied only after exact cell matching across all arms.
The exact two-sided McNemar is the **pre-registered primary** test; the
significance column below judges the Holm step-down adjusted exact
p-value over the fixed three-contrast family (raw values alongside).
The pre-registered primary contrast is **Arm C vs Arm B**.

| Contrast | Discordant (b/c) | Exact two-tailed p | Holm exact p | Significant (exact Holm, $\alpha=0.05$) |
| :--- | :---: | :---: | :---: | :---: |
| **ARM B VS ARM A** | 72 / 0 | 4.2352e-22 | 1.2705e-21 | **YES** (Holm exact p < 0.05) |
| **ARM C VS ARM B — PRE-REGISTERED PRIMARY** | 7 / 8 | 1.0000 | 1.0000 | NO |
| **ARM C VS ARM A** | 71 / 0 | 8.4703e-22 | 1.6941e-21 | **YES** (Holm exact p < 0.05) |

**Sensitivity — asymptotic Edwards continuity-corrected $\chi^2$ (Holm), explicitly NOT the primary test.** It is reported for continuity only and may disagree with the exact primary near the 0.05 boundary.

| Contrast | $\chi^2$ (df=1) | Edwards $p$ | Holm Edwards $p$ | Significant (asymptotic sensitivity) |
| :--- | :---: | :---: | :---: | :---: |
| ARM B VS ARM A | 70.0139 | 5.9584e-17 | 1.7875e-16 | yes (sensitivity only) |
| ARM C VS ARM B (primary contrast) | 0.0 | 1.0000 | 1.0000 | no |
| ARM C VS ARM A | 69.0141 | 9.8892e-17 | 1.9778e-16 | yes (sensitivity only) |

## 5. Per-tier pass rates (specified intents; secondary)

| Arm | easy | hard | medium |
| :--- | :---: | :---: | :---: |
| **ARM_A** | 0/12 (0.0%) | 0/51 (0.0%) | 0/36 (0.0%) |
| **ARM_B** | 11/12 (91.7%) | 30/51 (58.8%) | 31/36 (86.1%) |
| **ARM_C** | 12/12 (100.0%) | 31/51 (60.8%) | 28/36 (77.8%) |

Counts are layer (c) passes over specified cells in each tier.

## 6. Per-protocol infrastructure sensitivity (secondary)

> Predicate: generated=false AND input_tokens=0 AND output_tokens=0 AND the recorded run/session error matches a transport, timeout, or HTTP-status string.
> Scope: closed, conservative text heuristic over the recorded error strings; unrecognized DNS/TLS wordings stay in the analysis rather than being excluded (never a false exclusion).
> Pairing rule: a (model, intent, seed) pair is dropped when either arm's cell is infrastructure-classified; content failures are never excluded.

| Arm | Infrastructure cells |
| :--- | :---: |
| **ARM_A** | 19 |
| **ARM_B** | 16 |
| **ARM_C** | 15 |

| Contrast | Paired cells | Dropped pairs | b / c | Exact p | Holm exact p (sensitivity) |
| :--- | :---: | :---: | :---: | :---: | :---: |
| ARM B VS ARM A | 77 | 22 | 67 / 0 | 1.3553e-20 | 4.0658e-20 |
| ARM C VS ARM B (primary contrast) | 80 | 19 | 4 / 7 | 0.5488 | 0.5488 |
| ARM C VS ARM A | 79 | 20 | 66 / 0 | 2.7105e-20 | 5.4210e-20 |

## 7. Vague intents (descriptive only)

> Deliberately vague intents; reported separately and never compared against the specified tiers.

| Arm | Cells | Pass | Rate |
| :--- | :---: | :---: | :---: |
| **ARM_A** | 9 | 0 | 0.0% |
| **ARM_B** | 9 | 6 | 66.7% |
| **ARM_C** | 9 | 4 | 44.4% |

## 8. Sensitivity: all cells including vague (not the primary analysis)

> SENSITIVITY ONLY: all cells including the vague intents; not the primary analysis

| Arm | Description | Cells | Pass@1 | Cell bootstrap 95% CI | Intent-cluster bootstrap 95% CI | Mean Tokens (ITT) | Mean Cost $ (ITT) |
| :--- | :--- | :---: | :---: | :---: | :---: | :---: | :---: |
| **ARM_A** | Arm A (Unconstrained Baseline) | 108 | **0.0%** | [0.000, 0.000] | [0.000, 0.000] | 3732 | $0.0039 |
| **ARM_B** | Arm B (Syntax + Structural Feedback Only) | 108 | **72.2%** | [0.639, 0.806] | [0.593, 0.833] | 60801 | $0.0253 |
| **ARM_C** | Arm C (BioTypes + Scientific Preflight + Deep-Check) | 108 | **69.4%** | [0.611, 0.778] | [0.556, 0.815] | 69263 | $0.0288 |

Paired tests over all cells:

McNemar's test is applied only after exact cell matching across all arms.
The exact two-sided McNemar is the **pre-registered primary** test; the
significance column below judges the Holm step-down adjusted exact
p-value over the fixed three-contrast family (raw values alongside).
The pre-registered primary contrast is **Arm C vs Arm B**.

| Contrast | Discordant (b/c) | Exact two-tailed p | Holm exact p | Significant (exact Holm, $\alpha=0.05$) |
| :--- | :---: | :---: | :---: | :---: |
| **ARM B VS ARM A** | 78 / 0 | 6.6174e-24 | 1.9852e-23 | **YES** (Holm exact p < 0.05) |
| **ARM C VS ARM B — PRE-REGISTERED PRIMARY** | 7 / 10 | 0.6291 | 0.6291 | NO |
| **ARM C VS ARM A** | 75 / 0 | 5.2940e-23 | 1.0588e-22 | **YES** (Holm exact p < 0.05) |

**Sensitivity — asymptotic Edwards continuity-corrected $\chi^2$ (Holm), explicitly NOT the primary test.** It is reported for continuity only and may disagree with the exact primary near the 0.05 boundary.

| Contrast | $\chi^2$ (df=1) | Edwards $p$ | Holm Edwards $p$ | Significant (asymptotic sensitivity) |
| :--- | :---: | :---: | :---: | :---: |
| ARM B VS ARM A | 76.0128 | 2.8560e-18 | 8.5681e-18 | yes (sensitivity only) |
| ARM C VS ARM B (primary contrast) | 0.2353 | 0.6276 | 0.6276 | no |
| ARM C VS ARM A | 73.0133 | 1.3040e-17 | 2.6080e-17 | yes (sensitivity only) |

## 9. Intent-level sensitivity (seed-clustered; primary population)

Descriptive sensitivity only: each `(model, intent)` cluster is
collapsed to one binary outcome across its seeds and the exact test
is repeated at N = number of clusters. `all` = passed every seed,
`any` = passed at least one, `majority` = passed more than half.
The cell-level exact test above remains the pre-registered primary.

| Rule | A vs B (b/c, exact p) | B vs C (b/c, exact p) | A vs C (b/c, exact p) |
| :--- | :---: | :---: | :---: |
| all | 18/0, 7.6294e-06 | 6/4, 0.7539 | 20/0, 1.9073e-06 |
| any | 28/0, 7.4506e-09 | 1/3, 0.6250 | 26/0, 2.9802e-08 |
| majority | 26/0, 2.9802e-08 | 0/1, 1.0000 | 25/0, 5.9605e-08 |

## 10. Limitations

- The 36 v2 intents are a corrected development set, not held out; no out-of-sample, confirmatory, or publication claim is made.
- Cells are (intent, seed) pairs. Repeated seeds of one intent are not independent units (PR-01 rule 2); the pre-registered primary is the cell-level exact test, with an intent-level collapse and an intent-cluster bootstrap as labeled sensitivities.
- The default percentile bootstrap resamples CELLS, so correlated seeds of one intent make it narrower than a cluster bootstrap; the intent-cluster CI is reported alongside as a sensitivity.
- Temperature is asymmetric by design: Arm A is pinned to 0.0 (where honored); Arms B/C inherit the provider default and are unpinned.
- The model alias and backend version are opaque; a change in the endpoint-reported identity is recorded, never normalized away.
- One host, one process, one provider: no parallel campaign processes, and provider-side routing or quantization may change without notice.
- Success layer (c) certifies gate-passing structure, named-tool presence, and absence of declared forbidden methods. It does not certify scientific, methodological, or execution correctness.
- The per-protocol exclusion is a closed, conservative text classification of recorded error strings; unrecognized DNS/TLS wordings stay in the analysis (never a false exclusion), and cells without generation metadata are not classified.
- No POSITIVE/NEGATIVE publication decision, peer review, or independent sign-off is claimed.

## 11. Interpretation

- Results are descriptive for the matched cells listed in the source files.
- Significance does not establish generalization beyond the sampled intents, models, seeds, and execution environment.
- Repair capability must be reported separately from static detection.
- Success layer (c) certifies gate-passing structure, named-tool presence, and absence of declared wrong methods. It does not certify scientific, methodological, or execution correctness.