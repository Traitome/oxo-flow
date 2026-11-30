# Synthetic Statistical Analysis Fixture (Non-Inferential)

> **NOT EXPERIMENTAL EVIDENCE.** This report was generated from a
> deterministic synthetic fixture to test the analysis code. It must
> not be cited as a benchmark result or used to claim superiority.

## 1. Analysis provenance and plan validation

| Item | Value |
| :--- | :--- |
| Plan status | not_applicable |
| Primary label | exploratory |
| Planned N | not applicable (no frozen v2 plan) |
| Actual paired N (primary population) | 36 |
| Actual cells per arm (all) | 36 |
| Seeds | — (declared count —) |
| Provider | — |
| Model | — |
| Run order | — |
| Execution profile | — |
| Attempts / max_retries | — / — |
| Budget env | — |
| Credentials source | — |
| Judge | — (primary layer —) |
| Arm A protocol (resolved) | — |
| Intent set | — |
| intents_sha256 | `—` |
| harness_sha256 | `—` |
| binary_sha256 | `—` |
| cell_plan_sha256 | `—` |
| Cell plan verification | — |
| Analysis instrument | `eval/frontier/statistical_report.py` sha256 `4de00d2b8b2f1fbb4955a8feefeb954cbd7345ac5aafac2e937f55ffce0c06e5` |

> Plan not validated (dataset carries no campaign metadata; caller-selected population or historical dataset): this report is **exploratory**, not a pre-registered analysis.

Exclusions:

- **primary** — intention-to-treat over every attempted specified cell: a zero-token transport/timeout/HTTP failure stays in N and counts as a failure; nothing is imputed or re-run
- **vague** — vague intents never enter the primary metrics, tier aggregates, or paired tests; they are reported descriptively and in the labeled all-cells sensitivity only
- **per_protocol** — secondary sensitivity only: a cell is excluded when generated=false, input_tokens=0, output_tokens=0, and its recorded error is a transport/timeout/HTTP-status string; content failures are never excluded, and a pair is dropped when either arm's cell is infrastructure
- **partial_datasets** — partial datasets are never combined: this instrument refuses multiple results.json files and any v2 dataset that does not match the frozen cell plan (missing/extra cells fail closed, never silently shrink N)

## 2. Primary analysis: arms & pass@1 (specified intents; vague excluded)

| Arm | Description | Cells | Pass@1 | Cell bootstrap 95% CI | Intent-cluster bootstrap 95% CI | Mean Tokens (ITT) | Mean Cost $ (ITT) |
| :--- | :--- | :---: | :---: | :---: | :---: | :---: | :---: |
| **ARM_A** | Arm A (Unconstrained Baseline) | 36 | **41.7%** | [0.250, 0.583] | [0.250, 0.583] | 1147 | $0.0029 |
| **ARM_B** | Arm B (Syntax + Structural Feedback Only) | 36 | **75.0%** | [0.611, 0.889] | [0.611, 0.889] | 5361 | $0.0134 |
| **ARM_C** | Arm C (BioTypes + Scientific Preflight + Deep-Check) | 36 | **97.2%** | [0.917, 1.000] | [0.917, 1.000] | 6705 | $0.0168 |

> Bootstrap unit: **cell** — one value per (model, intent, seed) cell; seeds of one intent are correlated, so this CI is narrower than a cluster bootstrap (pre-registered 2000 percentile resamples; RNG seed 42). The intent-cluster sensitivity resamples **model × intent (all seeds of a sampled intent)** (RNG seed 43).

## 3. Success decomposition (cumulative judge layers)

| Arm | (a) gates only | (b) gates + fidelity | (c) gates + fidelity + method guard | Guard-only blocks |
| :--- | :---: | :---: | :---: | :---: |
| **ARM_A** | 21/36 (58.3%) | 16/36 (44.4%) | 15/36 (41.7%) | 1 |
| **ARM_B** | 35/36 (97.2%) | 27/36 (75.0%) | 27/36 (75.0%) | 0 |
| **ARM_C** | 36/36 (100.0%) | 36/36 (100.0%) | 35/36 (97.2%) | 1 |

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
| **ARM B VS ARM A** | 16 / 4 | 0.0118 | 0.0236 | **YES** (Holm exact p < 0.05) |
| **ARM C VS ARM B — PRE-REGISTERED PRIMARY** | 9 / 1 | 0.0215 | 0.0236 | **YES** (Holm exact p < 0.05) |
| **ARM C VS ARM A** | 20 / 0 | 1.9073e-06 | 5.7220e-06 | **YES** (Holm exact p < 0.05) |

**Sensitivity — asymptotic Edwards continuity-corrected $\chi^2$ (Holm), explicitly NOT the primary test.** It is reported for continuity only and may disagree with the exact primary near the 0.05 boundary.

| Contrast | $\chi^2$ (df=1) | Edwards $p$ | Holm Edwards $p$ | Significant (asymptotic sensitivity) |
| :--- | :---: | :---: | :---: | :---: |
| ARM B VS ARM A | 6.05 | 0.0139 | 0.0278 | yes (sensitivity only) |
| ARM C VS ARM B (primary contrast) | 4.9 | 0.0269 | 0.0278 | yes (sensitivity only) |
| ARM C VS ARM A | 18.05 | 2.1532e-05 | 6.4597e-05 | yes (sensitivity only) |

## 5. Per-tier pass rates (specified intents; exploratory secondary)

| Arm | easy | hard | medium |
| :--- | :---: | :---: | :---: |
| **ARM_A** | 5/12 (41.7%) | 5/12 (41.7%) | 5/12 (41.7%) |
| **ARM_B** | 8/12 (66.7%) | 10/12 (83.3%) | 9/12 (75.0%) |
| **ARM_C** | 12/12 (100.0%) | 12/12 (100.0%) | 11/12 (91.7%) |

Counts are layer (c) passes over specified cells in each tier.

## 6. Per-protocol infrastructure sensitivity (secondary)

> Predicate: generated=false AND input_tokens=0 AND output_tokens=0 AND the recorded run/session error matches a transport, timeout, or HTTP-status string.
> Scope: closed, conservative text heuristic over the recorded error strings; unrecognized DNS/TLS wordings stay in the analysis rather than being excluded (never a false exclusion).
> Pairing rule: a (model, intent, seed) pair is dropped when either arm's cell is infrastructure-classified; content failures are never excluded.

| Arm | Infrastructure cells |
| :--- | :---: |
| **ARM_A** | 0 |
| **ARM_B** | 0 |
| **ARM_C** | 0 |

| Contrast | Paired cells | Dropped pairs | b / c | Exact p | Holm exact p (sensitivity) |
| :--- | :---: | :---: | :---: | :---: | :---: |
| ARM B VS ARM A | 36 | 0 | 16 / 4 | 0.0118 | 0.0236 |
| ARM C VS ARM B (primary contrast) | 36 | 0 | 9 / 1 | 0.0215 | 0.0236 |
| ARM C VS ARM A | 36 | 0 | 20 / 0 | 1.9073e-06 | 5.7220e-06 |

## 7. Intent-level sensitivity (seed-clustered; primary population)

Descriptive sensitivity only: each `(model, intent)` cluster is
collapsed to one binary outcome across its seeds and the exact test
is repeated at N = number of clusters. `all` = passed every seed,
`any` = passed at least one, `majority` = passed more than half.
The cell-level exact test above remains the pre-registered primary.

| Rule | A vs B (b/c, exact p) | B vs C (b/c, exact p) | A vs C (b/c, exact p) |
| :--- | :---: | :---: | :---: |
| all | 16/4, 0.0118 | 9/1, 0.0215 | 20/0, 1.9073e-06 |
| any | 16/4, 0.0118 | 9/1, 0.0215 | 20/0, 1.9073e-06 |
| majority | 16/4, 0.0118 | 9/1, 0.0215 | 20/0, 1.9073e-06 |

## 8. Limitations

- The 36 v2 intents are a corrected development set, not held out; no out-of-sample, confirmatory, or publication claim is made.
- Cells are (intent, seed) pairs. Repeated seeds of one intent are not independent units (PR-01 rule 2); the pre-registered primary is the cell-level exact test, with an intent-level collapse and an intent-cluster bootstrap as labeled sensitivities.
- The default percentile bootstrap resamples CELLS, so correlated seeds of one intent make it narrower than a cluster bootstrap; the intent-cluster CI is reported alongside as a sensitivity.
- Temperature is asymmetric by design: Arm A is pinned to 0.0 (where honored); Arms B/C inherit the provider default and are unpinned.
- The model alias and backend version are opaque; a change in the endpoint-reported identity is recorded, never normalized away.
- One host, one process, one provider: no parallel campaign processes, and provider-side routing or quantization may change without notice.
- Success layer (c) certifies gate-passing structure, named-tool presence, and absence of declared forbidden methods. It does not certify scientific, methodological, or execution correctness.
- The per-protocol exclusion is a closed, conservative text classification of recorded error strings; unrecognized DNS/TLS wordings stay in the analysis (never a false exclusion), and cells without generation metadata are not classified.
- No POSITIVE/NEGATIVE publication decision, peer review, or independent sign-off is claimed.

## 9. Interpretation

- Fixture-only output; no scientific conclusion is supported.