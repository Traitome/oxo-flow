# Synthetic Statistical Analysis Fixture (Non-Inferential)

> **NOT EXPERIMENTAL EVIDENCE.** This report was generated from a
> deterministic synthetic fixture to test the analysis code. It must
> not be cited as a benchmark result or used to claim superiority.

## 1. Primary analysis: arms & pass@1 (specified intents; vague excluded)

| Arm | Description | Total Samples | Pass@1 | 95% Bootstrap CI | Mean Tokens | Mean Cost ($) |
| :--- | :--- | :---: | :---: | :---: | :---: | :---: |
| **ARM_A** | Arm A (Unconstrained Baseline) | 36 | **41.7%** | [0.250, 0.583] | 1147 | $0.0029 |
| **ARM_B** | Arm B (Syntax + Structural Feedback Only) | 36 | **75.0%** | [0.611, 0.889] | 5361 | $0.0134 |
| **ARM_C** | Arm C (BioTypes + Scientific Preflight + Deep-Check) | 36 | **97.2%** | [0.917, 1.000] | 6705 | $0.0168 |

## 2. Success decomposition (cumulative judge layers)

| Arm | (a) gates only | (b) gates + fidelity | (c) gates + fidelity + method guard | Guard-only blocks |
| :--- | :---: | :---: | :---: | :---: |
| **ARM_A** | 21/36 (58.3%) | 16/36 (44.4%) | 15/36 (41.7%) | 1 |
| **ARM_B** | 35/36 (97.2%) | 27/36 (75.0%) | 27/36 (75.0%) | 0 |
| **ARM_C** | 36/36 (100.0%) | 36/36 (100.0%) | 35/36 (97.2%) | 1 |

The layers are cumulative: (b) includes (a), (c) includes (b). Layer (c) is the primary success outcome. `Guard-only blocks` counts cells that reach layer (b) but name a declared forbidden method — the only cells the v2 method guard can change relative to the historical v1 judge.

- **gates_only** — (a) gates only: validate, dry-run, and lint all exit 0. Certifies engine-acceptable structure; not tool choice or method.
- **gates_fidelity** — (b) gates + fidelity: (a) AND every `requires` entry is named in the artifact. Certifies the requested tool names appear; not that they are invoked correctly.
- **gates_fidelity_method_guard** — (c) gates + fidelity + method guard: (b) AND no declared `forbids` method is named. Certifies the specific audit-identified wrong methods are absent; not general scientific or execution correctness.

## 3. Primary paired hypothesis testing

McNemar's test is applied only after exact cell matching across all arms.
The exact two-sided test is the pre-registered primary (#1395); with few
discordant pairs the asymptotic chi-square is not trustworthy and is kept
only for continuity. The significance column judges the Holm step-down
adjusted EXACT p-value over the 3-contrast family (raw values shown
alongside) so the family-wise error rate stays at alpha=0.05.

| Contrast | Discordant (b/c) | Exact two-tailed $p$ | Holm exact $p$ | $\chi^2$ (df=1) | $\chi^2$ $p$ | Holm $\chi^2$ $p$ | Significant (exact Holm, $\alpha=0.05$) |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| **ARM B VS ARM A** | 16 / 4 | 0.0118 | 0.0236 | 6.05 | 0.0139 | 0.0278 | **YES** (exact Holm p < 0.05) |
| **ARM C VS ARM B** | 9 / 1 | 0.0215 | 0.0236 | 4.9 | 0.0269 | 0.0278 | **YES** (exact Holm p < 0.05) |
| **ARM C VS ARM A** | 20 / 0 | 1.9073e-06 | 6.0000e-06 | 18.05 | 2.1532e-05 | 6.5000e-05 | **YES** (exact Holm p < 0.05) |

## 4. Intent-level sensitivity (seed-clustered; primary population)

Descriptive sensitivity only: each intent is collapsed to one binary
outcome across its seeds and the exact test is repeated with N = number
of intents. `all` = passed every seed, `any` = passed at least one,
`majority` = passed more than half. The cell-level exact test above
remains the pre-registered primary.

| Rule | A vs B (b/c, exact p) | B vs C (b/c, exact p) | A vs C (b/c, exact p) |
| :--- | :---: | :---: | :---: |
| all | 16/4, 0.0118 | 9/1, 0.0215 | 20/0, 1.9073e-06 |
| any | 16/4, 0.0118 | 9/1, 0.0215 | 20/0, 1.9073e-06 |
| majority | 16/4, 0.0118 | 9/1, 0.0215 | 20/0, 1.9073e-06 |

## 5. Interpretation

- Fixture-only output; no scientific conclusion is supported.