#!/usr/bin/env python3
"""Paired statistical analysis for oxo-flow benchmark results.

The inferential path fails closed: it requires measured ``results.json`` files,
exactly matched cells for all three arms, and — for the frozen v2 campaign — a
dataset that matches the pre-registered plan (intent fixture and literal hash,
seeds, run order, single provider/model, and the frozen execution parameters:
``compact`` profile, one attempt, no retry override, the frozen token/timeout
budget, ``config`` credentials, judge v2). The harness records provenance
hashes as ``sha256:<hex>``; an optional prefix is accepted and normalized. A
deterministic synthetic fixture is available only behind
``--synthetic-fixture`` for testing the analysis code; fixture output is
explicitly non-inferential.

Pre-registered analysis (GOVERNED_CAMPAIGN_PRE_REGISTRATION_INTENTS_V2):

1. pass@k estimation (unbiased combinatorial estimator, Chen et al. HumanEval)
   and a cell-level percentile bootstrap CI. The bootstrap unit is stated in
   the artifacts; an intent-cluster bootstrap (resampling intents with all
   seeds preserved) is a labeled sensitivity because seeds of one intent are
   not independent units (PR-01 rule 2).
2. PRIMARY test: exact two-sided McNemar (binomial sign test, p = 0.5) with
   Holm step-down over the fixed three-contrast family, alpha = 0.05. The
   pre-registered primary contrast is Arm B vs Arm C.
3. SENSITIVITY: the continuity-corrected Edwards chi-square is reported only
   under an explicit asymptotic-sensitivity label. It never supplies the
   generic ``significant`` verdict.
4. Token expenditure, cache hit ratios, and amortized computational costs.
5. Cumulative success decomposition per arm: (a) gates only, (b) gates +
   named-tool fidelity, (c) gates + fidelity + the narrow wrong-method guard.
   Layer (c) is derived from its components and is the primary outcome; the
   redundant recorded ``success`` field stays visible and any disagreement is
   flagged. Legacy rows without a guard verdict are labeled as judge v1.
6. Per-tier descriptive pass rates over specified intents.
7. A per-protocol infrastructure sensitivity implementing the pre-registration
   §6 predicate exactly: ``generated = false``, zero input and output tokens,
   and a recorded transport/timeout/HTTP-status error. Content failures are
   never excluded; a pair is dropped when either arm's cell is classified as
   infrastructure.

Population handling (intent v2 reporting contract):
- The PRIMARY analysis covers specified intents only. The deliberately vague
  intents are reported descriptively (``vague_only``) and included only in
  the clearly labeled ``with_vague_sensitivity``; they never enter the
  primary metrics, tier aggregates, or paired tests.
- ``analyze_arms(..., exclude_vague=False)`` preserves the historical
  all-cells behavior for callers that select their own population
  (``posthoc_analysis.py``, historical re-analysis).

Comparison Arms (pre-registered matched ablation, plan:109-111):
- Arm A: unconstrained baseline (direct single-shot LLM generation, no compiler feedback).
- Arm B: PipelineGenAgent with TOML/DAG syntax + structural feedback only; BioTypes
  (``TYPE-*``), scientific preflight (``SCI-*``) and deep-check (``D00*``) feedback OFF.
- Arm C: PipelineGenAgent with BioTypes (``TYPE-*``) + scientific_preflight (``SCI-*``)
  + deep_check (``D00*``) feedback ON.

The harness records these as the variants ``unconstrained`` (arm_a), ``syntax-only``
(arm_b) and ``full-contract`` (arm_c); see ``run_eval.py --variants``.

Frozen plan families
--------------------
The instrument recognizes two frozen plan families and fails closed on any
dataset that does not match the family it declares:

- **v2** (``intents-v2.json``): the corrected development set. The primary
  success layer is (c) gates + fidelity + method guard, and the primary test
  is the exact two-sided McNemar with Holm step-down over the fixed
  three-contrast family. This path is byte-stable: the v2 analysis output is
  unchanged apart from the instrument's own identity hash.
- **v3** (``intents-v3.json``): the held-out set (L4 of #1445). The primary
  success layer is (d) gates + fidelity + method steps + method guard. The
  pre-registered provider family is the three REQUESTED model aliases
  ``DeepSeek``, ``GLM``, and ``Qwen``; the primary test is the per-provider
  Arm B vs C exact two-sided McNemar with Holm step-down over the three
  provider contrasts. A pooled exact sign test over the provider strata is
  the secondary analysis and the provider × arm interaction is exploratory.
  Cells are grouped by the requested alias (the harness ``model`` field).
  ``reported_model`` is recorded as evidence only: the endpoint's response
  ``model`` field is NOT a reliable identity discriminator (the GLM alias
  reports ``DeepSeek`` in that field), so the operator's service contract and
  the ``/models`` list — not the response field — define the three providers,
  and a backend substitution cannot be fully ruled out from the response
  alone. The harness ``est_cost_usd`` is a nominal price-table estimate, not
  a bill: the CSU model service is free to the operator, so the actual cash
  cost is $0 and tokens / wall time are the resource measures.

Usage:
  python3 eval/frontier/statistical_report.py --results-dir DIR [--out-json PATH] [--out-md PATH]
  python3 eval/frontier/statistical_report.py --synthetic-fixture  # test-double only
"""

from __future__ import annotations

import argparse
import hashlib
import json
import math
import random
import re
import sys
from fractions import Fraction
from pathlib import Path
from typing import Any, Dict, List, Optional, Tuple


class AnalysisError(ValueError):
    """Raised when an inferential report would be unsupported by the data."""


# ── Frozen plan constants ────────────────────────────────────────────────────
# These mirror the pre-registration; the intent fixture's SHA-256 is verified
# against the dataset's recorded value, and the fixture itself is the source of
# the intent ids/tiers/vague flags (never retyped here).
FROZEN_INTENTS_VERSION = "v2"
FROZEN_INTENTS_FILENAME = "intents-v2.json"
# Independent defense-in-depth pin of the intent fixture (the campaign's
# recorded hash is compared to this literal as well as to the local file).
FROZEN_INTENTS_SHA256 = (
    "11d4686e79689882e62382fa187617bdb3c125fabc7ae1798db7e8aad2cd4fe2"
)
# The data-collection harness is independently pinned too (§3): a dataset
# produced by a different harness is not the pre-registered campaign.
FROZEN_HARNESS_SHA256 = (
    "de71c53bef73e2a83ab59d0d73efd9efe33f229cef94069ef03a22759eae7a39"
)
FROZEN_SPECIFIED_INTENTS = 33
FROZEN_VAGUE_INTENTS = 3
FROZEN_SEEDS = (1, 2, 3)
FROZEN_RUN_ORDER = "interleaved"
# Frozen execution parameters (§2, §4). A dataset that ran a different
# profile, attempt count, retry override, token/timeout budget, credential
# source, or judge version is a different estimand and must fail closed.
FROZEN_PROFILE = "compact"
FROZEN_ATTEMPTS = 1
FROZEN_MAX_RETRIES = None  # no --ai-max-retries override
FROZEN_CREDS_SOURCE = "config"
FROZEN_JUDGE_VERSION = "v2"
FROZEN_JUDGE_PRIMARY_LAYER = "gates_fidelity_method_guard"
FROZEN_BUDGET_ENV = {
    "OXO_FLOW_AI_TIMEOUT_SECS": "600",
    "OXO_FLOW_AI_MAX_TOKENS": "16384",
}
FROZEN_BOOTSTRAP_ROUNDS = 2000
BOOTSTRAP_RNG_SEED = 42
INTENT_CLUSTER_BOOTSTRAP_RNG_SEED = 43
ALPHA = 0.05
PRIMARY_CONTRAST = "arm_c_vs_arm_b"
PRIMARY_TEST = "exact_two_sided_mcnemar_holm"
SENSITIVITY_TEST = "edwards_chi2_df1_holm_asymptotic_sensitivity"

ARMS = ("arm_a", "arm_b", "arm_c")
ARM_NAMES = {
    "arm_a": "Arm A (Unconstrained Baseline)",
    "arm_b": "Arm B (Syntax + Structural Feedback Only)",
    "arm_c": "Arm C (BioTypes + Scientific Preflight + Deep-Check)",
}
CONTRASTS = (
    # (comparison name, first arm, second arm); b favors the second arm.
    ("arm_b_vs_arm_a", "arm_a", "arm_b"),
    ("arm_c_vs_arm_b", "arm_b", "arm_c"),
    ("arm_c_vs_arm_a", "arm_a", "arm_c"),
)
FROZEN_INTENTS_PATH = Path(__file__).resolve().with_name(FROZEN_INTENTS_FILENAME)
REPO_ROOT = Path(__file__).resolve().parents[2]

# ── Frozen v3 plan constants (held-out campaign, L4 of #1445) ───────────────
# The v3 campaign selects its fixture explicitly with `--intents`, so the
# harness records `intents_version = "custom"`; identity is carried by the
# fixture hash, the judge version, and the frozen plan below.
FROZEN_V3_INTENTS_FILENAME = "intents-v3.json"
FROZEN_V3_INTENTS_SHA256 = (
    "5c7d882ab1a14f857214d72859542af973b4a986241339591c39b6e0f3cda954"
)
# run_eval.py at the v3 method-contract judge (layer (d)) plus the L4
# pre-data routing amendment (engine arms pin the per-cell requested alias).
FROZEN_V3_HARNESS_SHA256 = (
    "abd7b27afa08f6433e9945b54262de211e59cf6bfc378683037833b9db6d5edb"
)
FROZEN_V3_SPECIFIED_INTENTS = 33
FROZEN_V3_VAGUE_INTENTS = 3
# R = 2 (seeds 1 and 2). The v2 campaign used R = 3; v3 is an independent
# freeze with its own seed plan (never mixed with v2 cells).
FROZEN_V3_SEEDS = (1, 2)
# The three REQUESTED provider aliases, in the pre-registered campaign
# command's order. This order is part of the frozen cell plan.
FROZEN_V3_MODELS = ("DeepSeek", "GLM", "Qwen")
FROZEN_V3_RUN_ORDER = "interleaved"
FROZEN_V3_JUDGE_VERSION = "v3"
FROZEN_V3_PRIMARY_LAYER = "gates_fidelity_method_steps_method_guard"
FROZEN_V3_PRIMARY_TEST = "exact_two_sided_mcnemar_holm_per_provider"
FROZEN_V3_SECONDARY_TEST = "pooled_sign_test"
FROZEN_V3_SECONDARY_TEST_PREREGISTERED_LABEL = (
    "pooled_provider_stratified_exact_sign_test"
)
# The relabel was made after the campaign data existed: the implementation
# always pooled discordant pairs, while the frozen label implied a
# provider-stratified primary p-value. The computation and every p-value are
# unchanged, but the affected analysis must not be presented as the
# pre-registered stratified test. See the v3 note §18.
FROZEN_V3_SECONDARY_TEST_STATUS = "post_data_label_correction"
FROZEN_V3_INTERACTION_LABEL = "exploratory"
FROZEN_V3_INTENTS_PATH = Path(__file__).resolve().with_name(
    FROZEN_V3_INTENTS_FILENAME
)
# The controller's pre-freeze probe of the operator endpoint (2026-11-30).
# Recorded as evidence, never used as a fail-closed identity check: the
# endpoint's response `model` field is not a reliable identity discriminator
# (the GLM alias reports `DeepSeek` in that field). The `/models` list and the
# operator's service contract define the three providers; grouping is by the
# requested alias the harness records in `model`/`requested_model`.
FROZEN_V3_PROVIDER_PROBE = {
    "probe_date": "2026-11-30",
    "listed_models": ["DeepSeek", "GLM", "Qwen"],
    "reported_model_field": {
        "DeepSeek": "DeepSeek",
        "GLM": "DeepSeek",
        "Qwen": "Qwen",
    },
    "provider_family": ["DeepSeek", "GLM", "Qwen"],
    "grouping_key": "requested model alias (harness `model` field)",
    "reported_model_note": (
        "The endpoint's response `model` field is not a reliable identity "
        "discriminator: the GLM alias reports `DeepSeek` in that field. It is "
        "recorded as evidence only. The operator's service contract and the "
        "`/models` list (DeepSeek, GLM, Qwen) define the three providers, and "
        "a backend substitution cannot be fully ruled out from the response "
        "alone; a substitution would be a reported limitation, never "
        "silently normalized."
    ),
}
# The CSU model service is free to the operator. The harness est_cost_usd is
# a nominal price-table estimate; it is never a bill.
FROZEN_V3_RESOURCE_BASIS = {
    "actual_cash_cost_usd": 0.0,
    "cost_basis": (
        "The three requested models run on the CSU (school) free model "
        "service; the actual cash cost of the campaign is $0."
    ),
    "nominal_estimate_note": (
        "`est_cost_usd` (and every mean_cost_usd field) is a nominal "
        "price-table estimate produced by the harness, not a bill. Tokens "
        "and wall time are the pre-registered resource measures."
    ),
    "resource_measures": ["input_tokens", "output_tokens", "wall_s"],
}
INTERACTION_BOOTSTRAP_RNG_SEED = 44


# The §6 infrastructure-failure predicate. A content failure (no TOML, a gate
# failure, max-round exhaustion) must never match; a transport/timeout/
# HTTP-status string must.
_INFRASTRUCTURE_ERROR_RE = re.compile(
    r"(?:"
    r"\btimed?\s*out\b|\btimeout\b|\btime\s*out\b|"
    r"\btransport\b|\bnetwork(?:\s+error)?\b|"
    r"\bconnection\s+(?:reset|refused|closed|aborted|timed\s*out)\b|"
    r"\bremote\s+end\s+closed\b|\berror\s+sending\s+request\b|"
    r"\bbroken\s+pipe\b|\btls\s+handshake\b|\bunreachable\b|"
    r"\bhttp(?:\s*(?:status|error|code))?\s*[1-5]\d{2}\b|"
    r"\bstatus(?:\s*code)?\s*[45]\d{2}\b|"
    r"\btoo\s+many\s+requests\b|\brate[\s-]*limit\b|"
    r"\bservice\s+unavailable\b|\bbad\s+gateway\b|\bgateway\s+timeout\b"
    r")",
    re.IGNORECASE,
)
_URL_RE = re.compile(r"https?://[^\s\"']+")

EXCLUSION_POLICY = {
    "primary": (
        "intention-to-treat over every attempted specified cell: a "
        "zero-token transport/timeout/HTTP failure stays in N and counts as "
        "a failure; nothing is imputed or re-run"
    ),
    "vague": (
        "vague intents never enter the primary metrics, tier aggregates, or "
        "paired tests; they are reported descriptively and in the labeled "
        "all-cells sensitivity only"
    ),
    "per_protocol": (
        "secondary sensitivity only: a cell is excluded when generated=false, "
        "input_tokens=0, output_tokens=0, and its recorded error is a "
        "transport/timeout/HTTP-status string; content failures are never "
        "excluded, and a pair is dropped when either arm's cell is "
        "infrastructure"
    ),
    "partial_datasets": (
        "partial datasets are never combined: this instrument refuses multiple "
        "results.json files and any v2 dataset that does not match the frozen "
        "cell plan (missing/extra cells fail closed, never silently shrink N)"
    ),
}

# v3-only wording of the same policy (the v2 dict is frozen artifact text).
V3_EXCLUSION_POLICY = {
    **EXCLUSION_POLICY,
    "partial_datasets": (
        "partial datasets are never combined: this instrument refuses multiple "
        "results.json files and any v2 or v3 dataset that does not match its "
        "frozen cell plan (missing/extra cells fail closed, never silently "
        "shrink N)"
    ),
}

LIMITATIONS = (
    "The 36 v2 intents are a corrected development set, not held out; no "
    "out-of-sample, confirmatory, or publication claim is made.",
    "Cells are (intent, seed) pairs. Repeated seeds of one intent are not "
    "independent units (PR-01 rule 2); the pre-registered primary is the "
    "cell-level exact test, with an intent-level collapse and an "
    "intent-cluster bootstrap as labeled sensitivities.",
    "The default percentile bootstrap resamples CELLS, so correlated seeds of "
    "one intent make it narrower than a cluster bootstrap; the "
    "intent-cluster CI is reported alongside as a sensitivity.",
    "Temperature is asymmetric by design: Arm A is pinned to 0.0 (where "
    "honored); Arms B/C inherit the provider default and are unpinned.",
    "The model alias and backend version are opaque; a change in the "
    "endpoint-reported identity is recorded, never normalized away.",
    "One host, one process, one provider: no parallel campaign processes, and "
    "provider-side routing or quantization may change without notice.",
    "Success layer (c) certifies gate-passing structure, named-tool presence, "
    "and absence of declared forbidden methods. It does not certify "
    "scientific, methodological, or execution correctness.",
    "The per-protocol exclusion is a closed, conservative text "
    "classification of recorded error strings; unrecognized DNS/TLS wordings "
    "stay in the analysis (never a false exclusion), and cells without "
    "generation metadata are not classified.",
    "No POSITIVE/NEGATIVE publication decision, peer review, or independent "
    "sign-off is claimed.",
)

# v3 (held-out, three requested provider aliases). Kept separate from the
# frozen v2 text so the v2 report stays byte-identical.
V3_LIMITATIONS = (
    "The 36 v3 intents were authored before any v3 campaign and independently "
    "audited (docs/superpowers/audits/data/intents-v3-audit-2026-11-30.md); "
    "held-out status is time-sensitive because publishing the fixture "
    "exposes it, and no confirmatory or publication claim is made.",
    "Cells are (model, intent, seed) pairs. Repeated seeds of one intent are "
    "not independent units (PR-01 rule 2); the pre-registered primary is the "
    "per-provider cell-level exact test, with an intent-level collapse and an "
    "intent-cluster bootstrap as labeled sensitivities.",
    "The default percentile bootstrap resamples CELLS, so correlated seeds of "
    "one intent make it narrower than a cluster bootstrap; the "
    "intent-cluster CI is reported alongside as a sensitivity.",
    "Temperature is asymmetric by design: Arm A is pinned to 0.0 (where "
    "honored); Arms B/C inherit the provider default and are unpinned.",
    "Provider identity is the REQUESTED model alias recorded by the harness "
    "(model/requested_model); the endpoint's response `model` field is not a "
    "reliable identity discriminator (the GLM alias reports `DeepSeek` in "
    "that field). The operator's service contract and the `/models` list "
    "define the three providers; a backend substitution cannot be fully "
    "ruled out from the response alone and would be a reported limitation.",
    "One host, one process; the campaign's requests go to the operator's "
    "single proxy, whose routing or quantization may change without notice.",
    "Success layer (d) certifies gate-passing structure, named-tool presence, "
    "absence of declared forbidden methods, and presence of each declared "
    "method step's keyword. It is a text proxy and does not certify "
    "scientific, methodological, or execution correctness.",
    "The per-protocol exclusion is a closed, conservative text "
    "classification of recorded error strings; unrecognized DNS/TLS wordings "
    "stay in the analysis (never a false exclusion), and cells without "
    "generation metadata are not classified.",
    "The harness `est_cost_usd` is a nominal price-table estimate, not a "
    "bill: the CSU model service is free to the operator, so the actual cash "
    "cost is $0 and tokens / wall time are the resource measures. Cost is "
    "never an exclusion criterion.",
    "The pooled exact sign test over provider strata is a secondary analysis "
    "and a post-data label correction: the frozen label implied a stratified "
    "primary p-value, but the implementation pooled discordant pairs. The "
    "computation and p-values are unchanged; the pre-registered label is "
    "retained for audit, and any stratified interpretation is exploratory. "
    "It does not replace the per-provider primary contrasts, and the provider "
    "× arm interaction is exploratory (no p-value, no directional claim).",
    "No POSITIVE/NEGATIVE publication decision, peer review, or independent "
    "sign-off is claimed; PR-05 remains pending.",
)


def pass_at_k(n: int, c: int, k: int) -> float:
    """Computes unbiased pass@k estimator (Chen et al. (HumanEval)).

    pass@k = 1 - prod_{i=1}^k (n - c - i + 1) / (n - i + 1)

    Degenerate inputs fail closed: an empty set (n <= 0) or k > n cannot
    draw k samples, so the estimate is 0.0. That domain guard must run
    before the `n - c < k` shortcut, or pass_at_k(0, 0, 1) would return 1.0.
    """
    if k > n or n <= 0:
        return 0.0
    if n - c < k:
        return 1.0
    product = 1.0
    for i in range(1, k + 1):
        product *= (n - c - i + 1) / (n - i + 1)
    return 1.0 - product


def _percentile_bounds(values: List[float], alpha: float,
                       rounds: int) -> Tuple[float, float]:
    """Percentile indices for a sorted bootstrap distribution (shared policy)."""
    low_idx = int((alpha / 2.0) * rounds)
    high_idx = int((1.0 - alpha / 2.0) * rounds)
    low_idx = max(0, min(low_idx, rounds - 1))
    high_idx = max(0, min(high_idx, rounds - 1))
    return values[low_idx], values[high_idx]


def bootstrap_ci(
    data: List[float],
    rounds: int = FROZEN_BOOTSTRAP_ROUNDS,
    alpha: float = 0.05,
    seed: int = BOOTSTRAP_RNG_SEED,
) -> Tuple[float, Optional[float], Optional[float]]:
    """Cell-level percentile bootstrap CI (resampling unit: one cell).

    ``rounds == 0`` means "skip": the mean is still returned and the bounds
    are None, never a crash. Negative rounds are a usage error. The resampling
    unit is the per-cell value; correlated seeds of one intent are the reason
    ``intent_cluster_bootstrap_ci`` exists as a labeled sensitivity.
    """
    if rounds < 0:
        raise AnalysisError("bootstrap rounds must be >= 0")
    if not data:
        return 0.0, 0.0, 0.0
    n = len(data)
    mean_val = sum(data) / n
    if n == 1:
        return mean_val, mean_val, mean_val
    if rounds == 0:
        return mean_val, None, None

    rng = random.Random(seed)
    boot_means = []
    for _ in range(rounds):
        sample = [rng.choice(data) for _ in range(n)]
        boot_means.append(sum(sample) / n)

    boot_means.sort()
    low, high = _percentile_bounds(boot_means, alpha, rounds)
    return mean_val, low, high


def intent_cluster_bootstrap_ci(
    rows: List[Dict[str, Any]],
    rounds: int = FROZEN_BOOTSTRAP_ROUNDS,
    alpha: float = 0.05,
    seed: int = INTENT_CLUSTER_BOOTSTRAP_RNG_SEED,
) -> Tuple[float, Optional[float], Optional[float]]:
    """Intent-cluster percentile bootstrap of the primary pass rate.

    Resampling unit: a ``(model, intent)`` cluster. Every seed of a sampled
    intent travels with it, preserving within-intent dependence. This is a
    labeled sensitivity; the pre-registered primary remains the cell-level
    exact test.
    """
    if rounds < 0:
        raise AnalysisError("bootstrap rounds must be >= 0")
    if not rows:
        return 0.0, 0.0, 0.0
    groups: Dict[Tuple[Any, Any], List[float]] = {}
    for row in rows:
        key = (row.get("model"), row.get("intent_id"))
        groups.setdefault(key, []).append(
            1.0 if _row_primary_pass(row) else 0.0
        )
    cluster_keys = sorted(groups, key=lambda k: (str(k[0]), str(k[1])))
    cluster_means = [sum(groups[k]) / len(groups[k]) for k in cluster_keys]
    mean_val = sum(cluster_means) / len(cluster_means)
    if rounds == 0 or len(cluster_keys) == 1:
        return mean_val, mean_val if rounds else None, mean_val if rounds else None

    rng = random.Random(seed)
    boot_means = []
    for _ in range(rounds):
        chosen = [cluster_keys[rng.randrange(len(cluster_keys))]
                  for _ in range(len(cluster_keys))]
        values = [v for key in chosen for v in groups[key]]
        boot_means.append(sum(values) / len(values))
    boot_means.sort()
    low, high = _percentile_bounds(boot_means, alpha, rounds)
    return mean_val, low, high


def erfc_approx(x: float) -> float:
    """Complementary error function approximation (Abramowitz & Stegun 7.1.26)."""
    if x < 0:
        return 2.0 - erfc_approx(-x)
    p = 0.3275911
    a1 = 0.254829592
    a2 = -0.284496736
    a3 = 1.421413741
    a4 = -1.453152027
    a5 = 1.061405429
    t = 1.0 / (1.0 + p * x)
    poly = t * (a1 + t * (a2 + t * (a3 + t * (a4 + t * a5))))
    return poly * math.exp(-x * x)


def chi2_p_value_df1(chi2_stat: float) -> float:
    """Computes two-tailed p-value for 1 degree-of-freedom chi-squared statistic."""
    if chi2_stat <= 0:
        return 1.0
    # For df=1, chi-square p-value equals erfc(sqrt(chi2 / 2))
    return erfc_approx(math.sqrt(chi2_stat / 2.0))


def mcnemar_test(arm1_passes: List[bool], arm2_passes: List[bool]) -> Dict[str, Any]:
    """Edwards continuity-corrected McNemar chi-square (asymptotic sensitivity).

    Contingency matrix:
      b: arm1=False, arm2=True (discordant in favor of arm2)
      c: arm1=True, arm2=False (discordant in favor of arm1)

    This is the ASYMPTOTIC sensitivity primitive; the pre-registered primary
    test is ``mcnemar_exact``. The raw (uncorrected, unadjusted) Edwards flag
    is named ``significant_chi2_raw`` so no caller can mistake it for the
    primary verdict; report surfaces never consume it as one.
    """
    assert len(arm1_passes) == len(arm2_passes), "Arm sample lengths must match"
    a = b = c = d = 0
    for p1, p2 in zip(arm1_passes, arm2_passes):
        if p1 and p2:
            a += 1
        elif not p1 and p2:
            b += 1
        elif p1 and not p2:
            c += 1
        else:
            d += 1

    discordant = b + c
    if discordant == 0:
        return {
            "a": a,
            "b": b,
            "c": c,
            "d": d,
            "chi2": 0.0,
            "p_value": 1.0,
            "odds_ratio": 1.0,
            # Raw Edwards flag: named so no generic key can be read as the
            # pre-registered primary (the exact test supplies that).
            "significant_chi2_raw": False,
        }

    # Edwards continuity correction
    chi2 = ((abs(b - c) - 1.0) ** 2) / discordant
    p_val = chi2_p_value_df1(chi2)
    odds_ratio = (b / c) if c > 0 else float("inf")

    return {
        "a": a,
        "b": b,
        "c": c,
        "d": d,
        "chi2": round(chi2, 4),
        "p_value": p_val,
        "odds_ratio": round(odds_ratio, 3) if odds_ratio != float("inf") else "inf",
        "significant_chi2_raw": p_val < 0.05,
    }


def exact_two_sided_binomial_p(b: int, c: int) -> float:
    """Two-sided exact binomial p for ``b`` successes in ``b + c`` fair trials.

    This is the shared tail computation for McNemar's exact test (paired
    discordant signs) and the stratified sign test: ``2 * P(X <= min(b, c))``
    capped at 1 (the doubled tail can exceed it when ``b == c``).
    """
    discordant = b + c
    if discordant == 0:
        return 1.0
    tail = sum(math.comb(discordant, i)
               for i in range(min(b, c) + 1)) / (2.0 ** discordant)
    return min(1.0, 2.0 * tail)


def mcnemar_exact(arm1_passes: List[bool], arm2_passes: List[bool]) -> Dict[str, Any]:
    """Exact two-sided McNemar test (binomial sign test, p=0.5).

    The governed campaign pre-registers this exact test (#1395): with few
    discordant pairs the asymptotic chi-square p-value is not trustworthy.
    """
    assert len(arm1_passes) == len(arm2_passes), "Arm sample lengths must match"
    a = b = c = d = 0
    for p1, p2 in zip(arm1_passes, arm2_passes):
        if p1 and p2:
            a += 1
        elif not p1 and p2:
            b += 1
        elif p1 and not p2:
            c += 1
        else:
            d += 1

    discordant = b + c
    return {
        "a": a,
        "b": b,
        "c": c,
        "d": d,
        "discordant": discordant,
        "p_value_exact": exact_two_sided_binomial_p(b, c),
    }


def holm_adjust_p_values(comparisons: Dict[str, Dict[str, Any]],
                         p_key: str = "p_value_exact",
                         out_key: str = "p_value_holm",
                         significance_key: str = "significant",
                         alpha: float = ALPHA) -> None:
    """Adds Holm step-down adjusted p-values to a fixed family of tests.

    The adjusted value is stored unrounded (a p-value below 5e-7 must never be
    recorded as an exact 0.0), and the significance verdict is computed from
    the unrounded running maximum, so a value that displays as 0.05 cannot be
    silently called non-significant.
    """
    m = len(comparisons)
    ordered = sorted(comparisons.items(), key=lambda kv: kv[1][p_key])
    running_max = 0.0
    for rank, (_name, res) in enumerate(ordered):
        adjusted = min(1.0, (m - rank) * res[p_key])
        running_max = max(running_max, adjusted)  # enforce monotonicity
        res[out_key] = running_max
        if significance_key is not None:
            res[significance_key] = running_max < alpha


def _validate_stratum(label: Any, b: Any, c: Any,
                      context: str) -> Tuple[str, int, int]:
    """Validate one (provider, b, c) stratified sign-test stratum."""
    if not isinstance(label, str) or not label:
        raise AnalysisError(f"{context}: stratum label must be a non-empty string")
    for name, value in (("b", b), ("c", c)):
        if isinstance(value, bool) or not isinstance(value, int) or value < 0:
            raise AnalysisError(
                f"{context}: stratum {label!r} {name} must be a non-negative "
                f"integer, got {value!r}"
            )
    return label, b, c


def pooled_sign_test(
    strata: List[Tuple[str, int, int]],
    alpha: float = ALPHA,
) -> Dict[str, Any]:
    """Exact pooled sign test over provider-stratified discordant counts.

    ``strata`` is a list of ``(provider, b, c)`` entries, where ``b`` counts
    discordant pairs where the first arm failed and the second passed, and
    ``c`` the reverse.

    The pre-registered null is marginal homogeneity within each provider:
    conditional on each provider's discordant total ``n_i = b_i + c_i``,
    every discordant pair favors either arm with probability 1/2. With an
    equal weight per discordant pair the pooled statistic is
    ``B = sum b_i`` and, under the null, ``B ~ Binomial(sum n_i, 1/2)``
    because the sum of independent ``Binomial(n_i, 1/2)`` variables is
    binomial. The exact two-sided p-value is the shared McNemar tail
    computation (``2 * P(X <= min(B, C))``, capped at 1). The per-provider
    discordance volumes are displayed in ``strata``, but with equal weights
    the reported statistic is the pooled binomial: this is numerically the
    unstratified pooled exact sign test, not a separate stratified primary
    p-value. The van Elteren sensitivity reweights providers.

    Two companion quantities are reported, never substituted for the exact
    p-value:

    - ``asymptotic``: the uncorrected Mantel–Haenszel paired score
      ``(B - C)^2 / (B + C) ~ chi2_1``; listed as an asymptotic sensitivity.
    - ``van_elteren_sensitivity``: an exact two-sided test of the
      stratum-weighted sign statistic ``sum w_i (b_i - c_i)`` with the
      van Elteren weight ``w_i = 1 / (n_i + 1)``. Its null distribution is
      the exact convolution of the per-stratum sign-flip distributions
      (integer counts over ``Fraction`` statistics), so it gives each
      provider comparable influence instead of each discordant pair. It is
      labeled a robustness sensitivity, not a pre-registered endpoint.
    """
    entries = [_validate_stratum(label, b, c, "stratified test")
               for label, b, c in strata]
    if not entries:
        raise AnalysisError("stratified test: at least one stratum is required")
    total_b = sum(b for _, b, _ in entries)
    total_c = sum(c for _, _, c in entries)
    discordant = total_b + total_c

    # Equal-weight exact pooled sign test over provider strata: the null
    # distribution of the pooled number of "second-arm favored" discordant
    # pairs is binomial over the summed discordant total.
    p_exact = exact_two_sided_binomial_p(total_b, total_c)

    chi2 = ((total_b - total_c) ** 2 / discordant) if discordant else 0.0
    asymptotic = {
        "test": "uncorrected_mantel_haenszel_paired_chi2_df1",
        "chi2": round(chi2, 4),
        "p_value": chi2_p_value_df1(chi2),
        "note": "asymptotic sensitivity only; the pooled exact sign-test p-value is primary",
    }

    # van Elteren-weighted exact robustness sensitivity. The null is the
    # convolution of independent sign flips within each provider.
    null: Dict[Fraction, int] = {Fraction(0): 1}
    observed = Fraction(0)
    for _label, b, c in entries:
        n = b + c
        weight = Fraction(1, n + 1)
        distribution: Dict[Fraction, int] = {}
        for x in range(n + 1):
            statistic = weight * (2 * x - n)
            distribution[statistic] = (distribution.get(statistic, 0)
                                       + math.comb(n, x))
        merged: Dict[Fraction, int] = {}
        for left, left_count in null.items():
            for right, right_count in distribution.items():
                key = left + right
                merged[key] = merged.get(key, 0) + left_count * right_count
        null = merged
        observed += weight * (b - c)
    total_weight = sum(null.values())
    weighted_tail = sum(
        count for statistic, count in null.items()
        if abs(statistic) >= abs(observed)
    )
    p_weighted = (weighted_tail / total_weight) if total_weight else 1.0

    return {
        "test": "pooled_sign_test",
        "test_description": (
            "Pooled exact paired sign test over provider-stratified discordant "
            "pairs. Conditional on each provider's discordant total, every "
            "discordant pair favors either arm with probability 1/2 under the "
            "null; with equal per-pair weights the pooled count is Binomial "
            "over the summed discordant total. Two-sided exact p. This is "
            "numerically the pooled unstratified binomial; the provider-"
            "stratified conditioning is described by the strata and the "
            "van Elteren sensitivity, not by a separate stratified primary p."
        ),
        "independence_note": (
            "Discordant pairs are pooled across providers. Multiple pairs can "
            "come from the same task across provider aliases, so the pooled "
            "binomial independence assumption is approximate; the van Elteren "
            "sensitivity reweights providers but does not model within-task "
            "correlation."
        ),
        "strata": [
            {"provider": label, "b": b, "c": c, "discordant": b + c}
            for label, b, c in entries
        ],
        "b": total_b,
        "c": total_c,
        "discordant": discordant,
        "p_value_exact": p_exact,
        "alpha": alpha,
        "significant": p_exact < alpha,
        "asymptotic": asymptotic,
        "van_elteren_sensitivity": {
            "test": "exact_van_elteren_weighted_sign_test",
            "weights": "1 / (stratum discordant total + 1)",
            "statistic": float(observed),
            "p_value_exact": p_weighted,
            "note": (
                "robustness sensitivity only: each provider contributes with "
                "comparable influence instead of each discordant pair; not a "
                "pre-registered endpoint"
            ),
        },
    }


def provider_arm_interaction(
    dataset: Dict[str, Any],
    rounds: int = FROZEN_BOOTSTRAP_ROUNDS,
    alpha: float = ALPHA,
    seed: int = INTERACTION_BOOTSTRAP_RNG_SEED,
) -> Dict[str, Any]:
    """Exploratory provider × arm interaction (difference in differences).

    For every requested provider alias, the Arm B and Arm C pass rates are
    summarized by their difference ``C - B`` (the primary contrast direction
    on the pass-rate scale). The interaction contrasts are the pairwise
    differences of those differences. Because seeds of one intent are
    correlated, the percentile CI resamples provider-specific
    ``(model, intent)`` clusters with all seeds of a resampled intent
    travelling together.

    This is EXPLORATORY: no p-value, no directional claim, and no change to
    the per-provider primary contrasts.
    """
    if rounds < 0:
        raise AnalysisError("interaction bootstrap rounds must be >= 0")
    providers = _observed_models(dataset)
    if len(providers) < 2:
        return {
            "status": "unavailable",
            "reason": "fewer than two providers; an interaction is undefined",
            "label": FROZEN_V3_INTERACTION_LABEL,
        }

    # Per-provider, per-arm pass counts at the (model, intent) cluster level.
    clusters: Dict[str, Dict[str, Dict[str, List[bool]]]] = {}
    for provider in providers:
        cluster_map: Dict[str, Dict[str, List[bool]]] = {}
        for arm in ARMS:
            for row in dataset[arm]:
                if row.get("model") != provider:
                    continue
                cluster = cluster_map.setdefault(str(row.get("intent_id")), {
                    "intent_id": row.get("intent_id"),
                })
                cluster.setdefault(arm, []).append(_row_primary_pass(row))
        clusters[provider] = cluster_map

    def rates_from(cluster_map: Dict[str, Dict[str, List[bool]]],
                   chosen: Optional[List[str]] = None
                   ) -> Tuple[Dict[str, Optional[float]], Dict[str, Dict[str, int]]]:
        keys = chosen if chosen is not None else sorted(cluster_map)
        counts = {arm: {"pass": 0, "total": 0} for arm in ARMS}
        for key in keys:
            for arm in ARMS:
                outcomes = cluster_map[key].get(arm, [])
                counts[arm]["pass"] += sum(1 for value in outcomes if value)
                counts[arm]["total"] += len(outcomes)
        rates: Dict[str, Optional[float]] = {}
        for arm in ARMS:
            total = counts[arm]["total"]
            rates[arm] = (counts[arm]["pass"] / total) if total else None
        return rates, counts

    point_rates: Dict[str, Dict[str, Optional[float]]] = {}
    point_counts: Dict[str, Dict[str, Dict[str, int]]] = {}
    for provider in providers:
        point_rates[provider], point_counts[provider] = rates_from(
            clusters[provider]
        )

    def b_minus_c(rates: Dict[str, Optional[float]]) -> Optional[float]:
        if rates["arm_b"] is None or rates["arm_c"] is None:
            return None
        return rates["arm_c"] - rates["arm_b"]

    point_diff = {provider: b_minus_c(point_rates[provider])
                  for provider in providers}

    boot: Dict[str, List[float]] = {provider: [] for provider in providers}
    boot_dod: Dict[Tuple[str, str], List[float]] = {}
    pairs = [(providers[i], providers[j])
             for i in range(len(providers))
             for j in range(i + 1, len(providers))]
    for pair in pairs:
        boot_dod[pair] = []
    if rounds > 0:
        rng = random.Random(seed)
        for _ in range(rounds):
            iteration_rates: Dict[str, Dict[str, Optional[float]]] = {}
            for provider in providers:
                keys = sorted(clusters[provider])
                chosen = [keys[rng.randrange(len(keys))]
                          for _ in range(len(keys))] if keys else []
                iteration_rates[provider], _ = rates_from(
                    clusters[provider], chosen
                )
            iteration_diff = {}
            for provider in providers:
                value = b_minus_c(iteration_rates[provider])
                iteration_diff[provider] = value
                if value is not None:
                    boot[provider].append(value)
            for first, second in pairs:
                if iteration_diff[first] is None or iteration_diff[second] is None:
                    continue
                boot_dod[(first, second)].append(
                    iteration_diff[first] - iteration_diff[second]
                )

    def bounds(values: List[float]) -> Optional[List[Optional[float]]]:
        if rounds == 0 or len(values) < 2:
            return None
        ordered = sorted(values)
        low, high = _percentile_bounds(ordered, alpha, len(ordered))
        return [round(low, 4), round(high, 4)]

    return {
        "status": "computed",
        "label": FROZEN_V3_INTERACTION_LABEL,
        "test": "provider_x_arm_interaction_difference_in_differences",
        "description": (
            "Exploratory pairwise difference in the Arm C - Arm B pass-rate "
            "difference across requested provider aliases. No p-value and no "
            "directional claim; the per-provider primary contrasts are "
            "unchanged."
        ),
        "bootstrap_unit": (
            "provider-specific (model, intent) cluster; every seed of a "
            "resampled intent travels with it"
        ),
        "rounds": rounds,
        "rng_seed": seed,
        "providers": {
            provider: {
                "pass_rates": point_rates[provider],
                "counts": point_counts[provider],
                "b_minus_c": {
                    "estimate": (round(point_diff[provider], 4)
                                 if point_diff[provider] is not None else None),
                    "ci95": bounds(boot[provider]),
                },
            }
            for provider in providers
        },
        "pairwise_difference_in_differences": [
            {
                "providers": [first, second],
                "difference_in_differences": (
                    round(point_diff[first] - point_diff[second], 4)
                    if (point_diff[first] is not None
                        and point_diff[second] is not None) else None
                ),
                "ci95": bounds(boot_dod[(first, second)]),
            }
            for first, second in pairs
        ],
    }


def _observed_models(dataset: Dict[str, Any]) -> List[str]:
    """Observed requested provider aliases in the frozen plan's order.

    The frozen three-provider order comes first; any unexpected extra alias
    (only reachable on a non-strict, programmatic dataset) is appended in
    sorted order so the analysis never drops cells silently.
    """
    observed = {
        row.get("model") for arm in ARMS for row in dataset.get(arm, [])
        if isinstance(row.get("model"), str) and row.get("model")
    }
    ordered = [model for model in FROZEN_V3_MODELS if model in observed]
    ordered.extend(sorted(observed - set(ordered)))
    return ordered


def generate_synthetic_benchmark_dataset(n_intents: int = 36) -> Dict[str, Any]:
    """Generate a deterministic test-double dataset for analysis-code tests."""
    rng = random.Random(12345)

    arm_a_results = []  # Arm A: unconstrained baseline
    arm_b_results = []  # Arm B: syntax + structural feedback only
    arm_c_results = []  # Arm C: BioTypes + scientific preflight + deep-check

    def layers(gates_rate: float, fidelity_rate: float,
               guard_rate: float = 0.98) -> dict:
        """A coherent cumulative layer triple (pass = gates & fidelity & guard)."""
        gates = rng.random() < gates_rate
        fidelity = gates and rng.random() < fidelity_rate
        guard = fidelity and rng.random() < guard_rate
        return {
            "gates_pass": gates,
            "fidelity_pass": fidelity,
            "method_guard_pass": guard,
            "method_guard_reported": True,
            "pass": guard,
        }

    for i in range(n_intents):
        # Arm A: ~30% pass rate (frequent syntax / biological typing errors)
        arm_a = layers(0.45, 0.68)
        tokens_a = rng.randint(800, 1600)
        cost_a = (tokens_a / 1_000_000) * 2.50

        # Arm B: ~75% pass rate (syntax is fixed, but contract checks are off)
        arm_b = layers(0.92, 0.86)
        tokens_b = rng.randint(3500, 8000)
        cost_b = (tokens_b / 1_000_000) * 2.50

        # Arm C fixture: high pass rate to exercise a three-arm comparison.
        arm_c = layers(0.99, 0.99)
        tokens_c = rng.randint(4000, 9500)
        cost_c = (tokens_c / 1_000_000) * 2.50

        cell = {
            "intent_id": f"synthetic-{i:03d}",
            "seed": 1,
            "model": "synthetic-fixture",
            "tier": ("easy", "medium", "hard")[i % 3],
            "vague": False,
            "generated": True,
            "error": None,
            "session_error": None,
        }
        arm_a_results.append({**cell, **arm_a, "tokens": tokens_a,
                              "input_tokens": tokens_a, "output_tokens": 0,
                              "cost": cost_a})
        arm_b_results.append({**cell, **arm_b, "tokens": tokens_b,
                              "input_tokens": tokens_b, "output_tokens": 0,
                              "cost": cost_b})
        arm_c_results.append({**cell, **arm_c, "tokens": tokens_c,
                              "input_tokens": tokens_c, "output_tokens": 0,
                              "cost": cost_c})

    return {
        "arm_a": arm_a_results,
        "arm_b": arm_b_results,
        "arm_c": arm_c_results,
        "evidence_mode": "synthetic_fixture",
        "inferential": False,
        "source_files": [],
        "interpretation": (
            "Deterministic test double only. These values were generated to "
            "exercise the analysis code and are not experimental evidence."
        ),
    }


# ── Input validation helpers ─────────────────────────────────────────────────

_REQUIRED = object()


def _require_bool(mapping: Dict[str, Any], key: str, context: str,
                  default: Any = _REQUIRED) -> Optional[bool]:
    """Read a JSON boolean, refusing truthy strings (``"false"`` != a pass)."""
    if key not in mapping:
        if default is _REQUIRED:
            raise AnalysisError(f"{context}: missing required boolean {key!r}")
        return default
    value = mapping[key]
    if not isinstance(value, bool):
        raise AnalysisError(
            f"{context}: {key!r} must be a JSON boolean, got {value!r}"
        )
    return value


def _require_nonneg_int(mapping: Dict[str, Any], key: str, context: str,
                        default: Any = _REQUIRED) -> Optional[int]:
    """Read a non-negative JSON integer; ``bool`` is not accepted as ``int``."""
    if key not in mapping:
        if default is _REQUIRED:
            raise AnalysisError(f"{context}: missing required integer {key!r}")
        return default
    value = mapping[key]
    if isinstance(value, bool) or not isinstance(value, int) or value < 0:
        raise AnalysisError(
            f"{context}: {key!r} must be a non-negative JSON integer, "
            f"got {value!r}"
        )
    return value


def _require_number(mapping: Dict[str, Any], key: str, context: str,
                    default: Any = _REQUIRED) -> Optional[float]:
    if key not in mapping:
        if default is _REQUIRED:
            raise AnalysisError(f"{context}: missing required number {key!r}")
        return default
    value = mapping[key]
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        raise AnalysisError(
            f"{context}: {key!r} must be a JSON number, got {value!r}"
        )
    if not math.isfinite(float(value)):
        raise AnalysisError(
            f"{context}: {key!r} must be a finite number, got {value!r}"
        )
    return float(value)


def _strip_sha256_prefix(value: Any) -> Any:
    """Strip at most ONE run_eval ``sha256:`` prefix (its recorded format).

    Called exactly once, when campaign metadata is loaded. A double prefix is
    therefore not normalized away and later fails the bare-hex check.
    """
    if isinstance(value, str) and value.startswith("sha256:"):
        return value[len("sha256:"):]
    return value


def _require_hex64(mapping: Dict[str, Any], key: str, context: str) -> str:
    """Require a bare 64-hex digest (campaign fields are normalized on load)."""
    recorded = mapping.get(key)
    if not isinstance(recorded, str) or not re.fullmatch(r"[0-9a-f]{64}",
                                                        recorded):
        raise AnalysisError(
            f"{context}: {key!r} must be a recorded SHA-256 (bare 64-hex "
            f"after one optional 'sha256:' prefix), got {mapping.get(key)!r}"
        )
    return recorded


def _display_path(path: Path) -> str:
    """Repo-relative when possible; a bare name otherwise (never a host path)."""
    try:
        return str(Path(path).resolve().relative_to(REPO_ROOT))
    except ValueError:
        return Path(path).name


def sanitize_error(value: Any, limit: int = 240) -> Optional[str]:
    """Strip provider endpoints and bound the length of recorded error text."""
    if value is None:
        return None
    text = _URL_RE.sub("<provider-endpoint>", str(value))
    return text[:limit]


# ── Frozen plan and dataset loading ─────────────────────────────────────────

def load_frozen_plan() -> Dict[str, Any]:
    """Read the frozen v2 intent fixture (source of ids, tiers, vague flags)."""
    path = FROZEN_INTENTS_PATH
    if not path.is_file():
        raise AnalysisError(
            f"frozen intent fixture not found at {_display_path(path)}; the "
            "pre-registered v2 plan cannot be verified"
        )
    raw = path.read_bytes()
    try:
        payload = json.loads(raw.decode("utf-8"))
    except (UnicodeDecodeError, json.JSONDecodeError) as exc:
        raise AnalysisError(f"frozen intent fixture is not valid JSON: {exc}") from exc
    intents = payload.get("intents")
    if not isinstance(intents, list) or not intents:
        raise AnalysisError("frozen intent fixture has no 'intents' list")
    specified = [i["id"] for i in intents if not i.get("vague", False)]
    vague = [i["id"] for i in intents if i.get("vague", False)]
    if len(specified) != FROZEN_SPECIFIED_INTENTS:
        raise AnalysisError(
            f"frozen intent fixture has {len(specified)} specified intents; "
            f"the pre-registration fixes {FROZEN_SPECIFIED_INTENTS}"
        )
    if len(vague) != FROZEN_VAGUE_INTENTS:
        raise AnalysisError(
            f"frozen intent fixture has {len(vague)} vague intents; "
            f"the pre-registration fixes {FROZEN_VAGUE_INTENTS}"
        )
    sha = hashlib.sha256(raw).hexdigest()
    # Defense-in-depth: the local fixture must match the literal frozen in
    # the pre-registration, not merely whatever file sits beside this script.
    if sha != FROZEN_INTENTS_SHA256:
        raise AnalysisError(
            "frozen intent fixture has drifted from the pre-registered pin "
            f"(local {sha}, pinned {FROZEN_INTENTS_SHA256})"
        )
    return {
        "path": f"eval/frontier/{FROZEN_INTENTS_FILENAME}",
        "sha256": sha,
        "intents": intents,
        "all_ids": [i["id"] for i in intents],
        "specified_ids": specified,
        "vague_ids": vague,
        "tier": {i["id"]: i.get("tier") for i in intents},
        "vague": {i["id"]: bool(i.get("vague", False)) for i in intents},
    }


def load_frozen_v3_plan() -> Dict[str, Any]:
    """Read the frozen held-out v3 intent fixture (L4 of #1445).

    The fixture's literal SHA-256 is pinned; it is additionally re-validated
    through the harness's own shape / duplicate-recipe / requires-alignment /
    method-guard validators, so the frozen bytes the judge reads are the
    audited contract. Returns the intent ids/tiers/vague flags plus the
    declared method steps and forbids (the source of the recorded judge
    metadata).
    """
    path = FROZEN_V3_INTENTS_PATH
    if not path.is_file():
        raise AnalysisError(
            f"frozen v3 intent fixture not found at {_display_path(path)}; "
            "the pre-registered v3 plan cannot be verified"
        )
    raw = path.read_bytes()
    try:
        payload = json.loads(raw.decode("utf-8"))
    except (UnicodeDecodeError, json.JSONDecodeError) as exc:
        raise AnalysisError(
            f"frozen v3 intent fixture is not valid JSON: {exc}"
        ) from exc
    sha = hashlib.sha256(raw).hexdigest()
    if sha != FROZEN_V3_INTENTS_SHA256:
        raise AnalysisError(
            "frozen v3 intent fixture has drifted from the pre-registered "
            f"pin (local {sha}, pinned {FROZEN_V3_INTENTS_SHA256})"
        )
    # Reuse the harness's own validators (shape, duplicate recipes,
    # requires/text alignment, forbid scope): the instrument and the judge
    # must agree on what the frozen fixture means. Shape validation runs
    # before any row indexing, so a corrupt payload fails as an
    # AnalysisError, never a KeyError.
    try:
        import run_eval
    except ImportError as exc:  # pragma: no cover - repo checkout has it
        raise AnalysisError(
            "cannot validate the frozen v3 intent fixture: "
            "eval/frontier/run_eval.py is unavailable"
        ) from exc
    try:
        intents = run_eval.validate_intents_payload(
            payload, forbid_duplicate_recipes=True
        )
    except ValueError as exc:
        raise AnalysisError(
            f"frozen v3 intent fixture is not shape-valid: {exc}"
        ) from exc
    coherence = (run_eval.validate_requires_alignment(intents)
                 + run_eval.validate_forbidden_methods(intents))
    if coherence:
        raise AnalysisError(
            "frozen v3 intent fixture is internally incoherent: "
            + "; ".join(coherence)
        )
    specified = [i["id"] for i in intents if not i.get("vague", False)]
    vague = [i["id"] for i in intents if i.get("vague", False)]
    if len(specified) != FROZEN_V3_SPECIFIED_INTENTS:
        raise AnalysisError(
            f"frozen v3 intent fixture has {len(specified)} specified "
            f"intents; the pre-registration fixes {FROZEN_V3_SPECIFIED_INTENTS}"
        )
    if len(vague) != FROZEN_V3_VAGUE_INTENTS:
        raise AnalysisError(
            f"frozen v3 intent fixture has {len(vague)} vague intents; the "
            f"pre-registration fixes {FROZEN_V3_VAGUE_INTENTS}"
        )
    return {
        "path": f"eval/frontier/{FROZEN_V3_INTENTS_FILENAME}",
        "sha256": sha,
        "intents": intents,
        "all_ids": [i["id"] for i in intents],
        "specified_ids": specified,
        "vague_ids": vague,
        "tier": {i["id"]: i.get("tier") for i in intents},
        "vague": {i["id"]: bool(i.get("vague", False)) for i in intents},
        "forbids": {i["id"]: list(i.get("forbids", [])) for i in intents},
        "method_steps": {
            i["id"]: [step["id"] for step in i.get("method_steps", [])]
            for i in intents
        },
    }


def _extract_campaign(payload: Dict[str, Any]) -> Optional[Dict[str, Any]]:
    """Read the campaign-level metadata run_eval writes beside ``runs``.

    Returns None when the payload carries no campaign identity at all (a
    caller-selected population or a historical/sanitized dataset), so the
    plan guard can distinguish "not a pre-registered v2 campaign" from
    "a v2 campaign with a missing field".
    """
    fields = (
        "stamp", "generated_at", "provider", "default_model",
        "arm_a_protocol", "seeds", "run_order", "intents_version",
        "intents_sha256", "harness_sha256", "binary_sha256", "binary",
        "cell_plan_sha256", "campaign_note", "multi_model_label",
        "profile", "attempts", "max_retries", "budget_env", "creds_source",
        "judge", "intents_file",
    )
    if not any(field in payload for field in fields):
        return None
    seeds_count = payload.get("seeds")
    if isinstance(seeds_count, bool) or not isinstance(seeds_count, int):
        seeds_count = None
    label = payload.get("multi_model_label")
    if not isinstance(label, str) or not label.strip():
        label = None
    return {
        "stamp": payload.get("stamp"),
        "generated_at": payload.get("generated_at"),
        "provider": payload.get("provider"),
        "default_model": payload.get("default_model"),
        "arm_a_protocol": payload.get("arm_a_protocol"),
        "seeds_count": seeds_count,
        "run_order": payload.get("run_order"),
        "intents_version": payload.get("intents_version"),
        # run_eval records these as ``sha256:<hex>``; accept either form so a
        # genuine campaign payload is analyzable, and normalize to bare hex.
        "intents_sha256": _strip_sha256_prefix(payload.get("intents_sha256")),
        "harness_sha256": _strip_sha256_prefix(payload.get("harness_sha256")),
        "binary_sha256": _strip_sha256_prefix(payload.get("binary_sha256")),
        "binary": Path(str(payload.get("binary"))).name
        if payload.get("binary") else None,
        "intents_file": payload.get("intents_file"),
        "cell_plan_sha256": _strip_sha256_prefix(payload.get("cell_plan_sha256")),
        "campaign_note": payload.get("campaign_note"),
        "multi_model_label": label,
        "profile": payload.get("profile"),
        "attempts": payload.get("attempts"),
        "max_retries": payload.get("max_retries"),
        # run_eval always records the key; an ABSENT key is not the frozen
        # explicit null and must be distinguishable from it.
        "max_retries_present": "max_retries" in payload,
        "budget_env": payload.get("budget_env"),
        "creds_source": payload.get("creds_source"),
        "judge": payload.get("judge"),
    }


def _session_error_for(root: Path, run: Dict[str, Any],
                       seeds_count: Optional[int]) -> Optional[str]:
    """Best-effort read of the archived session error for a run cell."""
    row_error = run.get("session_error")
    if isinstance(row_error, str) and row_error:
        return row_error
    model = run.get("model")
    variant = run.get("variant", "")
    intent = run.get("intent_id")
    seed = run.get("seed")
    if not isinstance(model, str) or not isinstance(intent, str):
        return None
    tags = [""]
    if seeds_count != 1:
        tags.append(f"__s{seed}")
    for tag in dict.fromkeys(tags):
        session = root / f"{model}__{variant}__{intent}{tag}" / "session.json"
        if not session.is_file():
            continue
        try:
            payload = json.loads(session.read_text())
        except (OSError, json.JSONDecodeError):
            continue
        error = payload.get("error")
        if isinstance(error, str) and error:
            return error
    return None


def load_benchmark_results(results_dir: Path) -> Dict[str, Any]:
    """Load real benchmark results produced by run_eval.py.

    Reads the campaign's ``results.json`` and maps each run's ``variant`` to
    an arm:

    - ``unconstrained`` -> arm_a  (unconstrained baseline, plan:109-111)
    - ``syntax-only``   -> arm_b  (syntax/structural feedback only)
    - ``full-contract`` -> arm_c  (BioTypes + scientific preflight + deep-check)

    Runs whose variant is not recognised **fail loudly** (``AnalysisError``).
    The primary outcome is derived from the cumulative layers: layer (c) =
    gates AND fidelity AND method guard for v2/legacy rows, layer (d) =
    gates AND fidelity AND method steps AND method guard for v3 rows. The
    recorded ``success`` field is kept as ``recorded_success`` for a
    consistency check.

    Multiple ``results.json`` files fail closed: the pre-registration forbids
    combining partial datasets.
    """
    VARIANT_MAP = {
        "unconstrained": "arm_a",
        "syntax-only": "arm_b",
        "full-contract": "arm_c",
    }

    results_files = sorted(Path(results_dir).rglob("results.json"))
    if not results_files:
        raise FileNotFoundError(
            f"No results.json files found under {results_dir}. "
            "Run eval/frontier/run_eval.py first or pass --results-dir."
        )
    if len(results_files) > 1:
        raise AnalysisError(
            "multiple results.json files found ("
            + ", ".join(_display_path(p) for p in results_files)
            + "); partial datasets are never combined"
        )

    rfile = results_files[0]
    try:
        payload = json.loads(rfile.read_text())
    except (OSError, json.JSONDecodeError) as exc:
        raise AnalysisError(
            f"{_display_path(rfile)} is not readable JSON: {exc}"
        ) from exc
    if not isinstance(payload, dict):
        raise AnalysisError(f"{_display_path(rfile)}: root must be a JSON object")
    runs = payload.get("runs")
    if not isinstance(runs, list) or not runs:
        raise AnalysisError(f"{_display_path(rfile)}: 'runs' must be a non-empty list")

    campaign = _extract_campaign(payload)
    dataset: Dict[str, Any] = {
        "arm_a": [],
        "arm_b": [],
        "arm_c": [],
        "evidence_mode": "measured_results",
        "inferential": True,
        "source_files": [_display_path(rfile)],
        "campaign": campaign,
    }

    for index, run in enumerate(runs):
        if not isinstance(run, dict):
            raise AnalysisError(f"run #{index} is not a JSON object")
        context = f"run #{index}"
        variant = run.get("variant", "")
        arm = VARIANT_MAP.get(variant)
        if arm is None:
            raise AnalysisError(
                f"unknown variant {variant!r} in {_display_path(rfile)}; "
                f"expected one of {sorted(VARIANT_MAP)}"
            )
        seed = run.get("seed")
        if isinstance(seed, bool) or not isinstance(seed, int):
            raise AnalysisError(f"{context}: seed must be a JSON integer, got {seed!r}")
        success = _require_bool(run, "success", context)
        gates = _require_bool(run, "all_gates_pass", context)
        fidelity = _require_bool(run, "fidelity_pass", context)
        guard_reported = "method_guard_pass" in run
        guard = _require_bool(run, "method_guard_pass", context, default=True)
        input_tokens = _require_nonneg_int(run, "input_tokens", context, default=0)
        output_tokens = _require_nonneg_int(run, "output_tokens", context, default=0)
        cost = _require_number(run, "est_cost_usd", context, default=0.0)
        generated = _require_bool(run, "generated", context, default=None)
        vague = _require_bool(run, "vague", context, default=False)
        forbidden = run.get("method_forbidden") or []
        if not isinstance(forbidden, list):
            raise AnalysisError(f"{context}: method_forbidden must be a list")
        # v3 method-step verdicts (absent on v1/v2 rows). Present rows are
        # validated; an absent verdict is rendered as "legacy row" by the
        # layer helpers, never treated as a pass on a v3 campaign (the v3
        # plan guard requires the keys on every row).
        method_steps_reported = "method_steps_pass" in run
        method_steps_pass = _require_bool(
            run, "method_steps_pass", context, default=None
        )
        method_steps_missing = run.get("method_steps_missing")
        if method_steps_missing is None:
            method_steps_missing = []
        if not isinstance(method_steps_missing, list) or not all(
            isinstance(step, str) and step for step in method_steps_missing
        ):
            raise AnalysisError(
                f"{context}: method_steps_missing must be a list of "
                "non-empty step ids"
            )
        reported_model = run.get("reported_model")
        if reported_model is not None and not isinstance(reported_model, str):
            raise AnalysisError(
                f"{context}: reported_model must be a string or null"
            )
        if isinstance(reported_model, str):
            # A provider response field could contain a URL; no report
            # surface may leak an endpoint. Bound the length too.
            reported_model = sanitize_error(reported_model, limit=120)
        requested_model = run.get("requested_model")
        if requested_model is not None and not isinstance(requested_model, str):
            raise AnalysisError(
                f"{context}: requested_model must be a string or null"
            )
        if isinstance(requested_model, str):
            requested_model = sanitize_error(requested_model, limit=120)
        wall_s = run.get("wall_s")
        if wall_s is not None:
            if (isinstance(wall_s, bool)
                    or not isinstance(wall_s, (int, float))
                    or not math.isfinite(float(wall_s))
                    or wall_s < 0):
                raise AnalysisError(
                    f"{context}: wall_s must be a non-negative number or "
                    f"null, got {wall_s!r}"
                )
            wall_s = float(wall_s)

        tier = run.get("tier")
        row: Dict[str, Any] = {
            "intent_id": run.get("intent_id"),
            "seed": seed,
            "model": run.get("model"),
            "requested_model": requested_model,
            "reported_model": reported_model,
            "wall_s": wall_s,
            "tier": tier if isinstance(tier, str) else None,
            "domain": run.get("domain"),
            "profile": run.get("profile"),
            # Primary pass: layer (d) for v3 rows, layer (c) for v2/legacy
            # rows; the recorded field is kept beside it so a contradiction
            # can be reported, never hidden.
            "pass": bool(gates and fidelity and guard
                         and (method_steps_pass if method_steps_reported
                              else True)),
            "recorded_success": success,
            "gates_pass": gates,
            "fidelity_pass": fidelity,
            "method_guard_pass": guard,
            "method_guard_reported": guard_reported,
            "method_steps_reported": method_steps_reported,
            "method_steps_missing": list(method_steps_missing),
            "method_forbidden": list(forbidden),
            "vague": vague,
            "generated": generated,
            "error": sanitize_error(run.get("error")),
            "session_error": sanitize_error(
                _session_error_for(rfile.parent, run,
                                   (campaign or {}).get("seeds_count"))
            ),
            "tokens": input_tokens + output_tokens,
            "input_tokens": input_tokens,
            "output_tokens": output_tokens,
            "cost": cost,
        }
        # Only a row that actually carries a step verdict is judged at layer
        # (d); an absent verdict must not masquerade as a failing step.
        if method_steps_reported:
            row["method_steps_pass"] = method_steps_pass
        dataset[arm].append(row)

    return dataset


def _pair_key(row: Dict[str, Any]) -> Tuple[str, str, int]:
    model = row.get("model")
    intent_id = row.get("intent_id")
    seed = row.get("seed")
    if not isinstance(model, str) or not model:
        raise AnalysisError(f"row is missing model identity: {row}")
    if not isinstance(intent_id, str) or not intent_id:
        raise AnalysisError(f"row is missing intent_id: {row}")
    if isinstance(seed, bool) or not isinstance(seed, int):
        raise AnalysisError(f"row is missing integer seed: {row}")
    return model, intent_id, seed


def validate_paired_dataset(dataset: Dict[str, Any]) -> List[Tuple[str, str, int]]:
    """Require identical, unique ``(model, intent, seed)`` cells in every arm."""
    expected: Optional[set[Tuple[str, str, int]]] = None
    for arm in ARMS:
        rows = dataset.get(arm, [])
        if not rows:
            raise AnalysisError(f"{arm} has no benchmark runs")
        keys: set[Tuple[str, str, int]] = set()
        for row in rows:
            key = _pair_key(row)
            if key in keys:
                raise AnalysisError(f"duplicate paired cell in {arm}: {key}")
            keys.add(key)
        if expected is None:
            expected = keys
        elif keys != expected:
            missing = sorted(expected - keys)
            extra = sorted(keys - expected)
            raise AnalysisError(
                f"{arm} is not paired with arm_a; missing={missing}, extra={extra}"
            )
    return sorted(expected or set())


def _expected_cell_plan_sha(plan: Dict[str, Any], model: str) -> str:
    """Recompute the frozen v2 cell-plan digest through the harness's helper.

    Reusing ``run_eval.planned_cells``/``cell_plan_digest`` keeps the planner
    and its canonicalization single-sourced; a hand-copied digest would drift
    from the harness the pre-registration pins.
    """
    return _expected_cell_plan_sha_for(
        plan, [model], len(FROZEN_SEEDS), FROZEN_RUN_ORDER,
    )


def _expected_cell_plan_sha_for(plan: Dict[str, Any], models: List[str],
                                seeds: int, order: str) -> str:
    """Recompute a cell-plan digest through the harness's own helpers."""
    try:
        import run_eval
    except ImportError as exc:  # pragma: no cover - repo checkout always has it
        raise AnalysisError(
            "cannot recompute cell_plan_sha256: eval/frontier/run_eval.py is "
            "unavailable"
        ) from exc
    cells = run_eval.planned_cells(
        list(models), list(run_eval.ARMS), plan["intents"], seeds, order,
    )
    return _strip_sha256_prefix(run_eval.cell_plan_digest(cells))


def _validate_frozen_execution(
    campaign: Dict[str, Any],
    provider: str,
    *,
    judge_version: str = FROZEN_JUDGE_VERSION,
    judge_primary_layer: str = FROZEN_JUDGE_PRIMARY_LAYER,
) -> None:
    """Fail closed unless the recorded execution parameters are the frozen ones.

    A different profile, attempt count, retry override, token/timeout budget,
    credential source, judge version, or resolved Arm A protocol is a
    different estimand (and repeats the historical `--profile full`
    masquerade), so it is never analyzed as the pre-registered campaign.
    The judge identity defaults to the v2 constants; the v3 plan passes its
    own (version ``v3``, layer (d) primary).
    """
    profile = campaign.get("profile")
    if profile != FROZEN_PROFILE:
        raise AnalysisError(
            f"campaign profile {profile!r} is not the frozen "
            f"{FROZEN_PROFILE!r}"
        )
    attempts = campaign.get("attempts")
    if (isinstance(attempts, bool) or not isinstance(attempts, int)
            or attempts != FROZEN_ATTEMPTS):
        raise AnalysisError(
            f"campaign attempts {attempts!r} is not the frozen "
            f"{FROZEN_ATTEMPTS!r}"
        )
    if not campaign.get("max_retries_present"):
        raise AnalysisError(
            "campaign max_retries key is missing; the frozen harness records "
            "it explicitly as null (no --ai-max-retries override)"
        )
    if campaign.get("max_retries") is not None:
        raise AnalysisError(
            f"campaign max_retries {campaign.get('max_retries')!r} is not the "
            "frozen null (no --ai-max-retries override)"
        )
    budget = campaign.get("budget_env")
    if budget != FROZEN_BUDGET_ENV:
        raise AnalysisError(
            "campaign budget_env is not the frozen token/timeout budget "
            f"(recorded {budget!r}, expected {FROZEN_BUDGET_ENV!r})"
        )
    if campaign.get("creds_source") != FROZEN_CREDS_SOURCE:
        raise AnalysisError(
            f"campaign creds_source {campaign.get('creds_source')!r} is not "
            f"the frozen {FROZEN_CREDS_SOURCE!r}"
        )
    judge = campaign.get("judge")
    if not isinstance(judge, dict):
        raise AnalysisError("campaign judge metadata is missing")
    if judge.get("version") != judge_version:
        raise AnalysisError(
            f"campaign judge version {judge.get('version')!r} is not the "
            f"frozen {judge_version!r}"
        )
    if judge.get("primary_layer") != judge_primary_layer:
        raise AnalysisError(
            f"campaign judge primary_layer {judge.get('primary_layer')!r} is "
            f"not {judge_primary_layer!r}"
        )
    # run_eval records only the resolved protocol; `auto` resolves to the
    # Anthropic Messages protocol for a Claude provider and OpenAI-compatible
    # chat completions otherwise (§4).
    expected_protocol = "anthropic" if provider == "claude" else "openai"
    if campaign.get("arm_a_protocol") != expected_protocol:
        raise AnalysisError(
            f"campaign arm_a_protocol {campaign.get('arm_a_protocol')!r} is "
            f"not the frozen auto resolution {expected_protocol!r} for "
            f"provider {provider!r}"
        )



def _dataset_plan_family(campaign: Dict[str, Any]) -> str:
    """Classify a campaign as the v2 or v3 frozen plan.

    The v3 campaign selects its fixture with ``--intents``, so the harness
    records ``intents_version = "custom"``; v3 identity therefore comes from
    the judge version (the v3 judge always records one), the v3 fixture
    filename, or the pinned v3 fixture hash. Any of those routes the dataset
    to the v3 guard — where a missing/incorrect judge field fails closed with
    a v3 diagnostic rather than silently falling back to the v2 plan.
    """
    judge = campaign.get("judge")
    if isinstance(judge, dict) and judge.get("version") == FROZEN_V3_JUDGE_VERSION:
        return "v3"
    if campaign.get("intents_version") == "v3":
        return "v3"
    if campaign.get("intents_file") == FROZEN_V3_INTENTS_FILENAME:
        return "v3"
    if campaign.get("intents_sha256") == FROZEN_V3_INTENTS_SHA256:
        return "v3"
    return "v2"


def _expected_v3_judge_metadata(plan: Dict[str, Any]) -> Dict[str, Any]:
    """Recompute the v3 judge's declared scope through the harness helper."""
    try:
        import run_eval
    except ImportError as exc:  # pragma: no cover - repo checkout has it
        raise AnalysisError(
            "cannot recompute v3 judge metadata: eval/frontier/run_eval.py "
            "is unavailable"
        ) from exc
    return run_eval.judge_metadata(plan["intents"], method_steps_declared=True)


def _validate_v3_dataset_plan(dataset: Dict[str, Any],
                              campaign: Dict[str, Any]) -> Dict[str, Any]:
    """Validate that a measured dataset is the pre-registered v3 cell plan.

    Fail-closed checks: the fixture literal SHA-256, the harness literal
    SHA-256, the recomputed cell plan (three requested aliases in the frozen
    order, seeds 1-2, interleaved), the judge identity (version ``v3``,
    four layers, layer (d) primary, the fixture's method-step/method-guard
    scope), the frozen execution parameters, and the complete per-arm cell
    set. Cells are grouped by the requested model alias (``model`` /
    ``requested_model``); ``reported_model`` is never used as an identity
    key.
    """
    plan = load_frozen_v3_plan()
    context = "campaign"
    if campaign.get("intents_sha256") != plan["sha256"]:
        raise AnalysisError(
            "campaign intents_sha256 does not match the frozen v3 fixture "
            f"(recorded {campaign.get('intents_sha256')!r}, "
            f"expected {plan['sha256']})"
        )
    harness_sha = _require_hex64(campaign, "harness_sha256", context)
    binary_sha = _require_hex64(campaign, "binary_sha256", context)
    cell_plan_sha = _require_hex64(campaign, "cell_plan_sha256", context)
    provider = campaign.get("provider")
    if not isinstance(provider, str) or not provider.strip():
        raise AnalysisError("campaign: provider must be a non-empty string")
    if campaign.get("run_order") != FROZEN_V3_RUN_ORDER:
        raise AnalysisError(
            f"campaign run_order {campaign.get('run_order')!r} is not the "
            f"frozen {FROZEN_V3_RUN_ORDER!r} order"
        )
    _validate_frozen_execution(
        campaign, provider,
        judge_version=FROZEN_V3_JUDGE_VERSION,
        judge_primary_layer=FROZEN_V3_PRIMARY_LAYER,
    )
    # The judge's declared scope is the fixture itself: version, layers,
    # primary layer, method-guard and method-step maps must equal the
    # recomputed metadata byte for byte (a different scope is a different
    # judge contract).
    expected_judge = _expected_v3_judge_metadata(plan)
    recorded_judge = campaign.get("judge")
    if recorded_judge != expected_judge:
        raise AnalysisError(
            "campaign judge metadata does not match the frozen v3 fixture "
            "(version/layers/primary_layer/method_guard/method_steps differ)"
        )
    # The harness itself is frozen: the same cells produced by a different
    # harness are not the pre-registered campaign.
    if harness_sha != FROZEN_V3_HARNESS_SHA256:
        raise AnalysisError(
            "campaign harness_sha256 does not match the frozen v3 harness "
            f"(recorded {harness_sha}, pinned {FROZEN_V3_HARNESS_SHA256})"
        )
    recomputed_cell_plan = _expected_cell_plan_sha_for(
        plan, list(FROZEN_V3_MODELS), len(FROZEN_V3_SEEDS),
        FROZEN_V3_RUN_ORDER,
    )
    if cell_plan_sha != recomputed_cell_plan:
        raise AnalysisError(
            "campaign cell_plan_sha256 does not match the frozen v3 cell "
            f"plan (recorded {cell_plan_sha}, recomputed "
            f"{recomputed_cell_plan})"
        )

    rows = [row for arm in ARMS for row in dataset.get(arm, [])]
    if not rows:
        raise AnalysisError("campaign dataset has no rows")
    family = list(FROZEN_V3_MODELS)
    for row in rows:
        model = row.get("model")
        if not isinstance(model, str) or not model:
            raise AnalysisError("campaign row is missing model identity")
        if model not in family:
            raise AnalysisError(
                f"campaign row model {model!r} is not one of the "
                f"pre-registered requested aliases {family}"
            )
        requested = row.get("requested_model")
        if requested != model:
            raise AnalysisError(
                f"cell {row.get('intent_id')!r} seed {row.get('seed')}: "
                f"requested_model {requested!r} does not equal the grouping "
                f"alias model {model!r}"
            )
        intent_id = row.get("intent_id")
        if not isinstance(intent_id, str) or not intent_id:
            raise AnalysisError("campaign row is missing intent_id")
        if intent_id not in plan["vague"]:
            raise AnalysisError(
                f"campaign row intent {intent_id!r} is not in the frozen v3 "
                "fixture"
            )
        if (isinstance(row.get("seed"), bool)
                or not isinstance(row.get("seed"), int)):
            raise AnalysisError("campaign row is missing integer seed")
        if row.get("profile") != FROZEN_PROFILE:
            raise AnalysisError(
                f"cell {intent_id!r} seed {row.get('seed')}: profile "
                f"{row.get('profile')!r} is not the frozen {FROZEN_PROFILE!r}"
            )
        if not row.get("method_guard_reported"):
            raise AnalysisError(
                f"cell {intent_id!r} seed {row.get('seed')}: no method-guard "
                "verdict; the frozen v3 judge always records one"
            )
        if not row.get("method_steps_reported"):
            raise AnalysisError(
                f"cell {intent_id!r} seed {row.get('seed')}: no method-step "
                "verdict; the frozen v3 judge always records one"
            )
        missing_steps = row.get("method_steps_missing", [])
        declared_steps = set(plan["method_steps"].get(intent_id, []))
        unknown_steps = sorted(set(missing_steps) - declared_steps)
        if unknown_steps:
            raise AnalysisError(
                f"cell {intent_id!r} seed {row.get('seed')}: undeclared "
                f"method step(s) {unknown_steps} in method_steps_missing"
            )
        if bool(row.get("method_steps_pass")) != (not missing_steps):
            raise AnalysisError(
                f"cell {intent_id!r} seed {row.get('seed')}: "
                "method_steps_pass disagrees with method_steps_missing"
            )

    seed_values = sorted({row.get("seed") for row in rows})
    if (campaign.get("seeds_count") != len(FROZEN_V3_SEEDS)
            or seed_values != list(FROZEN_V3_SEEDS)):
        raise AnalysisError(
            "campaign is not the pre-registered v3 seed plan: "
            f"declared count {campaign.get('seeds_count')!r}, "
            f"observed seed values {seed_values!r}; expected "
            f"{len(FROZEN_V3_SEEDS)} seeds {list(FROZEN_V3_SEEDS)}"
        )
    models = sorted({row.get("model") for row in rows})
    if models != sorted(family):
        raise AnalysisError(
            f"dataset models {models} are not the pre-registered v3 "
            f"provider family {sorted(family)}"
        )

    expected = {(model, intent, seed)
                for model in family
                for intent in plan["all_ids"]
                for seed in FROZEN_V3_SEEDS}
    missing: Dict[str, List[Tuple[str, str, int]]] = {}
    extra: Dict[str, List[Tuple[str, str, int]]] = {}
    for arm in ARMS:
        present = {(row.get("model"), row.get("intent_id"), row.get("seed"))
                   for row in dataset.get(arm, [])}
        missing[arm] = sorted(expected - present)
        extra[arm] = sorted(present - expected)
    if any(missing.values()) or any(extra.values()):
        raise AnalysisError(
            "dataset is not the frozen v3 cell plan: "
            f"missing={ {k: v for k, v in missing.items() if v} }, "
            f"extra={ {k: v for k, v in extra.items() if v} }"
        )

    for row in rows:
        intent = row.get("intent_id")
        if row.get("vague") is not plan["vague"][intent]:
            raise AnalysisError(
                f"cell {intent!r} seed {row.get('seed')}: vague flag does not "
                "match the frozen fixture"
            )
        if row.get("tier") != plan["tier"][intent]:
            raise AnalysisError(
                f"cell {intent!r} seed {row.get('seed')}: tier "
                f"{row.get('tier')!r} does not match the frozen fixture "
                f"({plan['tier'][intent]!r})"
            )

    per_provider_primary = (len(plan["specified_ids"])
                            * len(FROZEN_V3_SEEDS))
    planned_primary = per_provider_primary * len(family)
    planned_all = len(plan["all_ids"]) * len(FROZEN_V3_SEEDS) * len(family)
    return {
        "status": "validated",
        "primary_label": "pre-registered",
        "intent_fixture": plan["path"],
        "intents_version": "v3",
        "intents_sha256": plan["sha256"],
        "harness_sha256": harness_sha,
        "binary_sha256": binary_sha,
        "cell_plan_sha256": cell_plan_sha,
        "cell_plan_verification": "verified",
        "specified_intents": len(plan["specified_ids"]),
        "vague_intents": len(plan["vague_ids"]),
        "seeds": list(FROZEN_V3_SEEDS),
        "run_order": campaign.get("run_order"),
        "provider": provider,
        "models": family,
        "provider_family": family,
        "provider_probe": FROZEN_V3_PROVIDER_PROBE,
        "model_order_verification": "verified",
        "multi_model": True,
        "multi_model_label": campaign.get("multi_model_label"),
        "primary_layer": FROZEN_V3_PRIMARY_LAYER,
        "primary_test": FROZEN_V3_PRIMARY_TEST,
        "secondary_test": FROZEN_V3_SECONDARY_TEST,
        "secondary_test_preregistered_label": (
            FROZEN_V3_SECONDARY_TEST_PREREGISTERED_LABEL
        ),
        "secondary_test_status": FROZEN_V3_SECONDARY_TEST_STATUS,
        "planned_cells_per_arm": {
            "primary_specified": planned_primary,
            "primary_specified_per_provider": per_provider_primary,
            "vague": len(plan["vague_ids"]) * len(FROZEN_V3_SEEDS) * len(family),
            "all": planned_all,
        },
        "planned_total_cells": planned_all * len(ARMS),
        "actual_cells_per_arm": planned_all,
        "actual_primary_paired_cells": planned_primary,
        "missing_cells": missing,
        "extra_cells": extra,
    }


def validate_dataset_plan(dataset: Dict[str, Any], *,
                          strict: bool) -> Dict[str, Any]:
    """Validate that a measured dataset is a pre-registered frozen cell plan.

    The v3 plan is detected first (judge version / fixture identity) and
    validated by ``_validate_v3_dataset_plan``; otherwise the v2 rules below
    apply unchanged.

    ``strict`` decides what happens when the dataset carries no campaign
    metadata or declares a different intent set: fail closed (CLI) or mark the
    analysis exploratory (programmatic historical/post-hoc re-analysis). A
    dataset that DOES declare ``intents_version = v2`` is always validated in
    full — missing/extra cells, wrong seeds, a foreign fixture hash, mixed
    judge versions, or multiple models without an explicit label all raise.
    """
    campaign = dataset.get("campaign") or {}
    if not campaign:
        if strict:
            raise AnalysisError(
                "dataset carries no campaign metadata; only a pre-registered "
                "v2 campaign (intents-v2.json, seeds 1..3, interleaved, one "
                "provider/model) or v3 campaign (intents-v3.json, three "
                "requested aliases, seeds 1..2) is analyzable by this "
                "instrument"
            )
        return {
            "status": "not_applicable",
            "primary_label": "exploratory",
            "reason": "dataset carries no campaign metadata; caller-selected "
                      "population or historical dataset",
        }
    if _dataset_plan_family(campaign) == "v3":
        return _validate_v3_dataset_plan(dataset, campaign)
    if campaign.get("intents_version") != FROZEN_INTENTS_VERSION:
        if strict:
            raise AnalysisError(
                f"intent set {campaign.get('intents_version')!r} is not the "
                f"frozen {FROZEN_INTENTS_VERSION} plan"
            )
        return {
            "status": "not_frozen_v2",
            "primary_label": "exploratory",
            "reason": f"intent set {campaign.get('intents_version')!r} is not "
                      "the frozen v2 plan",
        }

    plan = load_frozen_plan()
    context = "campaign"
    if campaign.get("intents_sha256") != plan["sha256"]:
        raise AnalysisError(
            "campaign intents_sha256 does not match the frozen v2 fixture "
            f"(recorded {campaign.get('intents_sha256')!r}, "
            f"expected {plan['sha256']})"
        )
    harness_sha = _require_hex64(campaign, "harness_sha256", context)
    binary_sha = _require_hex64(campaign, "binary_sha256", context)
    cell_plan_sha = _require_hex64(campaign, "cell_plan_sha256", context)
    provider = campaign.get("provider")
    if not isinstance(provider, str) or not provider.strip():
        raise AnalysisError("campaign: provider must be a non-empty string")
    if campaign.get("run_order") != FROZEN_RUN_ORDER:
        raise AnalysisError(
            f"campaign run_order {campaign.get('run_order')!r} is not the "
            f"frozen {FROZEN_RUN_ORDER!r} order"
        )
    _validate_frozen_execution(campaign, provider)

    rows = [row for arm in ARMS for row in dataset.get(arm, [])]
    if not rows:
        raise AnalysisError("campaign dataset has no rows")
    for row in rows:
        if not isinstance(row.get("model"), str) or not row.get("model"):
            raise AnalysisError("campaign row is missing model identity")
        if not isinstance(row.get("intent_id"), str) or not row.get("intent_id"):
            raise AnalysisError("campaign row is missing intent_id")
        if (isinstance(row.get("seed"), bool)
                or not isinstance(row.get("seed"), int)):
            raise AnalysisError("campaign row is missing integer seed")
        if row.get("method_steps_reported"):
            # Fail closed: the frozen v2 judge has no layer (d). A v2
            # campaign carrying step verdicts is not the pre-registered
            # dataset, and accepting it would silently re-score the cells at
            # the v3 primary layer.
            raise AnalysisError(
                f"cell {row.get('intent_id')!r} seed {row.get('seed')}: "
                "carries a method-step verdict; the frozen v2 plan has no "
                "layer (d)"
            )
        if row.get("profile") != FROZEN_PROFILE:
            raise AnalysisError(
                f"cell {row.get('intent_id')!r} seed {row.get('seed')}: "
                f"profile {row.get('profile')!r} is not the frozen "
                f"{FROZEN_PROFILE!r}"
            )
    seed_values = sorted({row.get("seed") for row in rows})
    if (campaign.get("seeds_count") != len(FROZEN_SEEDS)
            or seed_values != list(FROZEN_SEEDS)):
        raise AnalysisError(
            "campaign is not the pre-registered seed plan: "
            f"declared count {campaign.get('seeds_count')!r}, "
            f"observed seed values {seed_values!r}; expected "
            f"{len(FROZEN_SEEDS)} seeds {list(FROZEN_SEEDS)}"
        )
    models = sorted({row.get("model") for row in rows})
    multi_model_label = campaign.get("multi_model_label")
    if len(models) != 1 and not multi_model_label:
        raise AnalysisError(
            f"dataset pools models {models} without an explicit "
            "multi_model_label; the frozen v2 plan is single-model"
        )
    # The harness itself is frozen (§3): same cells from a different harness
    # is not the pre-registered campaign.
    if harness_sha != FROZEN_HARNESS_SHA256:
        raise AnalysisError(
            "campaign harness_sha256 does not match the frozen harness "
            f"(recorded {harness_sha}, pinned {FROZEN_HARNESS_SHA256})"
        )
    # Recompute the cell-plan digest from the frozen fixture and model. A
    # labeled multi-model dataset has no single frozen plan order to
    # reconstruct, so verification is explicitly skipped and labeled.
    if len(models) == 1:
        recomputed_cell_plan = _expected_cell_plan_sha(plan, models[0])
        if cell_plan_sha != recomputed_cell_plan:
            raise AnalysisError(
                "campaign cell_plan_sha256 does not match the frozen cell "
                f"plan (recorded {cell_plan_sha}, recomputed "
                f"{recomputed_cell_plan})"
            )
        cell_plan_verification = "verified"
    else:
        cell_plan_verification = "skipped (labeled multi-model dataset)"

    expected = {(intent, seed) for intent in plan["all_ids"]
                for seed in FROZEN_SEEDS}
    missing: Dict[str, List[Tuple[str, int]]] = {}
    extra: Dict[str, List[Tuple[str, int]]] = {}
    for arm in ARMS:
        present = {(row.get("intent_id"), row.get("seed"))
                   for row in dataset.get(arm, [])}
        missing[arm] = sorted(expected - present)
        extra[arm] = sorted(present - expected)
    if any(missing.values()) or any(extra.values()):
        raise AnalysisError(
            "dataset is not the frozen v2 cell plan: "
            f"missing={ {k: v for k, v in missing.items() if v} }, "
            f"extra={ {k: v for k, v in extra.items() if v} }"
        )

    for row in rows:
        intent = row.get("intent_id")
        if row.get("vague") is not plan["vague"][intent]:
            raise AnalysisError(
                f"cell {intent!r} seed {row.get('seed')}: vague flag does not "
                "match the frozen fixture"
            )
        if row.get("tier") != plan["tier"][intent]:
            raise AnalysisError(
                f"cell {intent!r} seed {row.get('seed')}: tier "
                f"{row.get('tier')!r} does not match the frozen fixture "
                f"({plan['tier'][intent]!r})"
            )
        if not row.get("method_guard_reported"):
            raise AnalysisError(
                f"cell {intent!r} seed {row.get('seed')}: no method-guard "
                "verdict; the frozen v2 judge always records one"
            )

    return {
        "status": "validated",
        "primary_label": "pre-registered",
        "intent_fixture": plan["path"],
        "intents_version": FROZEN_INTENTS_VERSION,
        "intents_sha256": plan["sha256"],
        "harness_sha256": harness_sha,
        "binary_sha256": binary_sha,
        "cell_plan_sha256": cell_plan_sha,
        "cell_plan_verification": cell_plan_verification,
        "specified_intents": len(plan["specified_ids"]),
        "vague_intents": len(plan["vague_ids"]),
        "seeds": list(FROZEN_SEEDS),
        "run_order": campaign.get("run_order"),
        "provider": provider,
        "models": models,
        "multi_model": len(models) > 1,
        "multi_model_label": multi_model_label,
        "planned_cells_per_arm": {
            "primary_specified": len(plan["specified_ids"]) * len(FROZEN_SEEDS),
            "vague": len(plan["vague_ids"]) * len(FROZEN_SEEDS),
            "all": len(plan["all_ids"]) * len(FROZEN_SEEDS),
        },
        "planned_total_cells": len(plan["all_ids"]) * len(FROZEN_SEEDS) * len(ARMS),
        "actual_cells_per_arm": len(plan["all_ids"]) * len(FROZEN_SEEDS),
        "actual_primary_paired_cells": len(plan["specified_ids"]) * len(FROZEN_SEEDS),
        "missing_cells": missing,
        "extra_cells": extra,
    }


def _filter_dataset(dataset: Dict[str, Any], *, vague: Optional[bool],
                    model: Optional[str] = None) -> Dict[str, Any]:
    """Return a dataset copy carrying only the selected rows.

    ``vague=False`` keeps specified cells, ``vague=True`` keeps only the
    deliberately vague ones, and ``vague=None`` keeps both (the all-cells
    view). ``model`` additionally restricts to one requested provider alias.
    """
    filtered: Dict[str, Any] = {
        "evidence_mode": dataset["evidence_mode"],
        "inferential": dataset["inferential"],
        "source_files": dataset.get("source_files", []),
        "interpretation": dataset.get("interpretation"),
        "campaign": dataset.get("campaign"),
    }
    for arm in ARMS:
        rows = dataset[arm]
        if vague is not None:
            rows = [
                row for row in rows
                if bool(row.get("vague", False)) is vague
            ]
        if model is not None:
            rows = [row for row in rows if row.get("model") == model]
        filtered[arm] = rows
    return filtered



def _empty_population(dataset: Dict[str, Any], reason: str) -> Dict[str, Any]:
    """A report shape for a population that carries no scored cells."""
    return {
        "evidence_mode": dataset["evidence_mode"],
        "inferential": bool(dataset["inferential"]),
        "source_files": dataset.get("source_files", []),
        "paired_cells": 0,
        "interpretation": dataset.get("interpretation"),
        "metrics": {},
        "comparisons": {},
        "intent_level_sensitivity": {},
        "primary_unavailable": reason,
    }


JUDGE_LAYER_DESCRIPTIONS = {
    "gates_only": (
        "(a) gates only: validate, dry-run, and lint all exit 0. Certifies "
        "engine-acceptable structure; not tool choice or method."
    ),
    "gates_fidelity": (
        "(b) gates + fidelity: (a) AND every `requires` entry is named in "
        "the artifact. Certifies the requested tool names appear; not that "
        "they are invoked correctly."
    ),
    "gates_fidelity_method_guard": (
        "(c) gates + fidelity + method guard: (b) AND no declared `forbids` "
        "method is named. Certifies the specific audit-identified wrong "
        "methods are absent; not general scientific or execution correctness."
    ),
    "gates_fidelity_method_steps_method_guard": (
        "(d) gates + fidelity + method steps + method guard: (c) AND every "
        "declared `method_steps` entry has one of its `any_of` spellings "
        "named in the artifact. Certifies the declared method keywords appear; "
        "it is a text proxy, not execution or scientific proof."
    ),
}

# Frozen ordered layer lists (a v2 report never mentions layer (d)).
V2_JUDGE_LAYERS = (
    "gates_only", "gates_fidelity", "gates_fidelity_method_guard",
)
V3_JUDGE_LAYERS = V2_JUDGE_LAYERS + (
    "gates_fidelity_method_steps_method_guard",
)


def _row_gates_pass(row: Dict[str, Any]) -> bool:
    """Layer (a): all three static gates passed."""
    return bool(row.get("gates_pass", row.get("pass", False)))


def _row_gates_fidelity_pass(row: Dict[str, Any]) -> bool:
    """Layer (b): gates passed AND every required tool name is present."""
    return _row_gates_pass(row) and bool(
        row.get("fidelity_pass", row.get("pass", False))
    )


def _row_method_guard_layer(row: Dict[str, Any]) -> bool:
    """Layer (c): (b) AND no declared forbidden method is present.

    Legacy rows have no ``method_guard_pass``; the judge that produced them
    had no guard, so the absent field counts as a pass. That keeps layer (c)
    equal to layer (b) for historical data instead of retroactively failing
    it.
    """
    return _row_gates_fidelity_pass(row) and bool(
        row.get("method_guard_pass", True)
    )


def _row_method_steps_layer(row: Dict[str, Any]) -> bool:
    """Layer (d): (c) AND every declared method step's keyword is present.

    A row without ``method_steps_pass`` (v1/v2 data) counts as a pass, so
    layer (d) equals layer (c) for fixtures that declare no method steps.
    """
    return _row_method_guard_layer(row) and bool(
        row.get("method_steps_pass", True)
    )


def _row_primary_pass(row: Dict[str, Any]) -> bool:
    """Primary pass: derive the dataset's primary layer from the components.

    Datasets built directly by callers (test fixtures, post-hoc subsets) may
    carry only a pre-computed ``pass``; loader-produced rows always carry the
    components, and the primary layer is recomputed from them — the redundant
    ``success`` field never supplies the primary verdict. A row carrying an
    explicit ``method_steps_pass`` verdict is judged at layer (d); otherwise
    the row is judged at layer (c) (v2 and older data).
    """
    if "gates_pass" in row and "fidelity_pass" in row:
        if "method_steps_pass" in row:
            return _row_method_steps_layer(row)
        return _row_method_guard_layer(row)
    return bool(row.get("pass", False))


def dataset_primary_layer(dataset: Dict[str, Any]) -> str:
    """The primary layer for a dataset: (d) if any row declares method steps."""
    for arm in ARMS:
        for row in dataset.get(arm, []):
            if "method_steps_pass" in row:
                return "gates_fidelity_method_steps_method_guard"
    return "gates_fidelity_method_guard"


def success_decomposition(rows: List[Dict[str, Any]]) -> Dict[str, Any]:
    """Per-arm success under the cumulative judge layers (L3b/L4 of #1445).

    The layers are nested: (b) includes (a), (c) includes (b), and (d)
    includes (c). Layer (c) is the primary success outcome for intent v2;
    layer (d) (method steps) is the primary outcome for intent v3. The
    ``method_guard_blocked`` count isolates cells that reach layer (b) but
    fail only the guard; ``method_steps_blocked`` isolates cells that reach
    layer (c) but fail only the method steps. The (d)/step keys appear only
    when at least one row carries a step verdict, so a v2 report is
    unchanged.
    """
    total = len(rows)
    gates = sum(_row_gates_pass(row) for row in rows)
    fidelity = sum(_row_gates_fidelity_pass(row) for row in rows)
    guard = sum(_row_method_guard_layer(row) for row in rows)
    blocked = sum(
        _row_gates_fidelity_pass(row) and not bool(row.get("method_guard_pass", True))
        for row in rows
    )
    steps_reported = any("method_steps_pass" in row for row in rows)
    steps = sum(_row_method_steps_layer(row) for row in rows) if steps_reported else 0
    steps_blocked = sum(
        _row_method_guard_layer(row) and not bool(row.get("method_steps_pass", True))
        for row in rows
    ) if steps_reported else 0

    def layer(pass_count: int) -> Dict[str, Any]:
        return {
            "pass_count": pass_count,
            "total_samples": total,
            "pass_rate": round(pass_count / total, 4) if total else None,
        }

    layers = {
        "gates_only": layer(gates),
        "gates_fidelity": layer(fidelity),
        "gates_fidelity_method_guard": layer(guard),
    }
    decomposition: Dict[str, Any] = {
        "layers": layers,
        "method_guard_blocked": blocked,
        "method_guard_reported": sum(
            1 for row in rows if row.get("method_guard_reported", False)
        ),
        "forbidden_tools": sorted({
            tool for row in rows for tool in row.get("method_forbidden", [])
        }),
    }
    if steps_reported:
        layers["gates_fidelity_method_steps_method_guard"] = layer(steps)
        decomposition["method_steps_blocked"] = steps_blocked
        decomposition["method_steps_reported"] = sum(
            1 for row in rows if "method_steps_pass" in row
        )
        decomposition["method_steps_missing"] = sorted({
            step_id
            for row in rows for step_id in row.get("method_steps_missing", [])
        })
    return decomposition



def _judge_consistency(dataset: Dict[str, Any]) -> Dict[str, Any]:
    """Compare the recorded ``success`` field with the derived primary layer."""
    rows = [row for arm in ARMS for row in dataset.get(arm, [])]
    with_recorded = [row for row in rows if "recorded_success" in row]
    steps_reported = any("method_steps_pass" in row for row in rows)
    disagreements = []
    for arm in ARMS:
        for row in dataset.get(arm, []):
            if "recorded_success" not in row:
                continue
            derived = _row_primary_pass(row)
            recorded = bool(row["recorded_success"])
            if recorded != derived:
                entry = {
                    "arm": arm,
                    "model": row.get("model"),
                    "intent_id": row.get("intent_id"),
                    "seed": row.get("seed"),
                    "recorded_success": recorded,
                    "layer_c": _row_method_guard_layer(row),
                    "gates_pass": bool(row.get("gates_pass", False)),
                    "fidelity_pass": bool(row.get("fidelity_pass", False)),
                    "method_guard_pass": bool(row.get("method_guard_pass", True)),
                }
                if steps_reported:
                    entry["layer_d"] = derived
                    entry["method_steps_pass"] = bool(
                        row.get("method_steps_pass", True)
                    )
                disagreements.append(entry)
    return {
        "primary_pass_source": "layer_d" if steps_reported else "layer_c",
        "rows_with_recorded_success": len(with_recorded),
        "recorded_success_agrees": not disagreements,
        "disagreement_count": len(disagreements),
        "disagreements": disagreements,
    }


def is_infrastructure_failure(row: Dict[str, Any]) -> bool:
    """Pre-registration §6 infrastructure-failure predicate.

    True only when ALL hold: ``generated`` is exactly false, both token
    counts are zero, and the recorded run/session error matches a
    transport/timeout/HTTP-status string. Content failures (no extractable
    TOML, gate/fidelity misses, max-round exhaustion) never match.

    The error match is a deliberately CLOSED, CONSERVATIVE heuristic: it
    accepts the transport/timeout/HTTP-status families the pre-registration
    names (timeouts, connection resets/refusals, "remote end closed",
    "error sending request", HTTP 4xx/5xx statuses, rate-limit/gateway
    phrases). DNS/TLS wordings outside that set (e.g. "Name or service not
    known", "certificate verify failed") do NOT match, so such a failure
    stays in the analysis rather than being excluded — the conservative
    direction, never a false exclusion.
    """
    if row.get("generated") is not False:
        return False
    try:
        input_tokens = int(row.get("input_tokens") or 0)
        output_tokens = int(row.get("output_tokens") or 0)
    except (TypeError, ValueError) as exc:
        raise AnalysisError(
            f"cell {row.get('intent_id')!r} seed {row.get('seed')}: token "
            "counts must be integers"
        ) from exc
    if input_tokens != 0:
        return False
    if output_tokens != 0:
        return False
    text = " ".join(
        str(value) for value in (row.get("error"), row.get("session_error"))
        if value
    )
    return bool(_INFRASTRUCTURE_ERROR_RE.search(text))


def _has_generation_metadata(dataset: Dict[str, Any]) -> bool:
    rows = [row for arm in ARMS for row in dataset.get(arm, [])]
    return bool(rows) and all(
        "generated" in row and row.get("generated") is not None for row in rows
    )


def _cell_label(row: Dict[str, Any]) -> Dict[str, Any]:
    return {
        "model": row.get("model"),
        "intent_id": row.get("intent_id"),
        "seed": row.get("seed"),
        "reason": sanitize_error(row.get("error") or row.get("session_error")),
    }


def per_protocol_sensitivity(dataset: Dict[str, Any]) -> Dict[str, Any]:
    """Per-protocol infrastructure sensitivity over the primary population.

    Pairs are matched on ``(model, intent, seed)``; a pair is dropped when
    either arm's cell is an infrastructure failure (the recommended rule —
    the alternative of keeping a half-pair would fabricate a comparison).
    Content failures stay in. Raw exact p-values are reported with a Holm
    step-down over the same three-contrast family, labeled as sensitivity.
    """
    if not _has_generation_metadata(dataset):
        return {
            "status": "unavailable",
            "reason": "cells carry no generation metadata (generated/tokens); "
                      "the §6 predicate cannot be evaluated",
        }
    pair_keys = validate_paired_dataset(dataset)
    by_key = {arm: {_pair_key(row): row for row in dataset[arm]} for arm in ARMS}

    infrastructure: Dict[str, Dict[str, Any]] = {}
    for arm in ARMS:
        cells = [row for row in dataset[arm] if is_infrastructure_failure(row)]
        infrastructure[arm] = {
            "count": len(cells),
            "cells": [_cell_label(row) for row in cells],
        }

    comparisons: Dict[str, Dict[str, Any]] = {}
    for name, first_arm, second_arm in CONTRASTS:
        usable = []
        dropped = []
        for key in pair_keys:
            first = by_key[first_arm][key]
            second = by_key[second_arm][key]
            infra_arms = [
                arm for arm, row in ((first_arm, first), (second_arm, second))
                if is_infrastructure_failure(row)
            ]
            if infra_arms:
                dropped.append({
                    "model": key[0],
                    "intent_id": key[1],
                    "seed": key[2],
                    "infrastructure_arms": infra_arms,
                })
                continue
            usable.append(key)
        first_passes = [_row_primary_pass(by_key[first_arm][k]) for k in usable]
        second_passes = [_row_primary_pass(by_key[second_arm][k]) for k in usable]
        exact = mcnemar_exact(first_passes, second_passes)
        comparisons[name] = {
            **exact,
            "paired_cells": len(usable),
            "dropped_pairs": len(dropped),
            "dropped": dropped,
            "is_primary_contrast": name == PRIMARY_CONTRAST,
        }
    holm_adjust_p_values(
        comparisons,
        p_key="p_value_exact",
        out_key="p_value_holm",
        significance_key="significant_sensitivity",
    )
    return {
        "status": "computed",
        "population": "specified intents (primary population)",
        "predicate": (
            "generated=false AND input_tokens=0 AND output_tokens=0 AND the "
            "recorded run/session error matches a transport, timeout, or "
            "HTTP-status string"
        ),
        "predicate_scope": (
            "closed, conservative text heuristic over the recorded error "
            "strings; unrecognized DNS/TLS wordings stay in the analysis "
            "rather than being excluded (never a false exclusion)"
        ),
        "pairing_rule": (
            "a (model, intent, seed) pair is dropped when either arm's cell "
            "is infrastructure-classified; content failures are never excluded"
        ),
        "infrastructure_cells": infrastructure,
        "comparisons": comparisons,
    }


def per_tier_rates(rows_by_arm: Dict[str, List[Dict[str, Any]]]) -> Dict[str, Any]:
    """Per-tier pass counts/rates over the rows supplied (specified only)."""
    tiers = sorted({
        row.get("tier") for arm in ARMS for row in rows_by_arm.get(arm, [])
        if isinstance(row.get("tier"), str) and row.get("tier")
    })
    if not tiers:
        return {
            "status": "unavailable",
            "reason": "rows carry no tier metadata",
        }
    table: Dict[str, Any] = {"status": "computed", "tiers": tiers, "arms": {}}
    for arm in ARMS:
        counts = {}
        for tier in tiers:
            rows = [row for row in rows_by_arm.get(arm, [])
                    if row.get("tier") == tier]
            passed = sum(1 for row in rows if _row_primary_pass(row))
            counts[tier] = {
                "pass_count": passed,
                "total_samples": len(rows),
                "pass_rate": round(passed / len(rows), 4) if rows else None,
            }
        table["arms"][arm] = counts
    return table


def intent_level_sensitivity(dataset: Dict[str, Any]) -> Dict[str, Any]:
    """Seed-clustered sensitivity analysis at the (model, intent) level.

    The cell-level McNemar treats ``(intent, seed)`` cells as exchangeable,
    which understates variance when seeds of the same intent are correlated.
    This collapses each ``(model, intent)`` to one binary outcome under three
    fixed rules and repeats the exact test with N = number of clusters:

    - ``all``      — passed in every seed (stringent)
    - ``any``      — passed in at least one seed (lenient)
    - ``majority`` — passed in more than half of the seeds

    Descriptive sensitivity only; the cell-level exact test remains the
    pre-registered primary.
    """
    grouped: Dict[Tuple[str, str], Dict[str, List[bool]]] = {}
    for arm in ARMS:
        for row in dataset[arm]:
            grouped.setdefault((row["model"], row["intent_id"]), {}) \
                .setdefault(arm, []).append(_row_primary_pass(row))

    rules = {
        "all": all,
        "any": any,
        "majority": lambda outcomes: sum(outcomes) * 2 > len(outcomes),
    }
    out: Dict[str, Any] = {}
    for rule_name, rule in rules.items():
        arm_passes = {arm: [] for arm in ARMS}
        for key in sorted(grouped):
            for arm in arm_passes:
                arm_passes[arm].append(bool(rule(grouped[key][arm])))
        out[rule_name] = {
            "arm_b_vs_arm_a": mcnemar_exact(arm_passes["arm_a"], arm_passes["arm_b"]),
            "arm_c_vs_arm_b": mcnemar_exact(arm_passes["arm_b"], arm_passes["arm_c"]),
            "arm_c_vs_arm_a": mcnemar_exact(arm_passes["arm_a"], arm_passes["arm_c"]),
        }
    return out


def _build_comparisons(passes: Dict[str, List[bool]],
                       test_family: str = "primary") -> Dict[str, Dict[str, Any]]:
    """Build the exact-primary + Edwards-sensitivity comparison records.

    ``test_family`` labels the role of this comparison block: ``primary`` for
    the v2 exact Holm family, ``descriptive_pooled_across_providers`` for the
    v3 pooled (non-primary) view, and ``secondary_within_provider`` for the
    per-provider A/B/C contrasts. The label is recorded so a JSON consumer
    cannot mistake a pooled or within-provider block for the pre-registered
    v3 primary family.
    """
    comparisons: Dict[str, Dict[str, Any]] = {}
    for name, first_arm, second_arm in CONTRASTS:
        exact = mcnemar_exact(passes[first_arm], passes[second_arm])
        edwards = mcnemar_test(passes[first_arm], passes[second_arm])
        comparisons[name] = {
            "a": exact["a"],
            "b": exact["b"],
            "c": exact["c"],
            "d": exact["d"],
            "discordant": exact["discordant"],
            "p_value_exact": exact["p_value_exact"],
            "chi2": edwards["chi2"],
            "odds_ratio": edwards["odds_ratio"],
            "p_value_chi2": edwards["p_value"],
            "test": "exact_two_sided_mcnemar",
            "test_family": test_family,
            "sensitivity_test": "edwards_chi2_df1",
            "is_primary_contrast": name == PRIMARY_CONTRAST,
        }
    # Exact Holm is the primary family: it writes the ONLY generic
    # p_value_holm/significant keys. The Edwards family is explicitly named.
    holm_adjust_p_values(comparisons)
    holm_adjust_p_values(
        comparisons,
        p_key="p_value_chi2",
        out_key="p_value_holm_chi2",
        significance_key="significant_chi2_sensitivity",
    )
    for result in comparisons.values():
        # Backward-compatible exact aliases; both name the same exact family.
        result["p_value_holm_exact"] = result["p_value_holm"]
        result["significant_exact"] = result["significant"]
    return comparisons


def _population_report(dataset: Dict[str, Any],
                       bootstrap_rounds: int, *,
                       primary_layer: str = FROZEN_JUDGE_PRIMARY_LAYER,
                       include_wall_time: bool = False,
                       comparison_family: str = "primary") -> Dict[str, Any]:
    """Full paired analysis over one explicitly selected population.

    ``primary_layer`` is the judge layer the pre-registered plan scores
    (layer (c) for v2, layer (d) for v3); it is recorded on every metric and
    in the judge block, and the judge block lists only the layers the plan
    uses, so a v2 report is unchanged. ``include_wall_time`` adds
    ``mean_wall_s`` (v3 resource measure) without touching v2 metrics.
    ``comparison_family`` labels the A/B/C comparison block's role (see
    ``_build_comparisons``); the default keeps the v2 primary label.
    """
    pair_keys = validate_paired_dataset(dataset)
    metrics = {}
    for arm in ARMS:
        data = dataset[arm]
        passes = [1.0 if _row_primary_pass(x) else 0.0 for x in data]
        tokens = [float(x["tokens"]) for x in data]
        costs = [float(x["cost"]) for x in data]
        wall_values = [float(x["wall_s"]) for x in data
                       if x.get("wall_s") is not None]

        p_mean, p_low, p_high = bootstrap_ci(passes, rounds=bootstrap_rounds)
        t_mean, t_low, t_high = bootstrap_ci(tokens, rounds=bootstrap_rounds)
        c_mean, c_low, c_high = bootstrap_ci(costs, rounds=bootstrap_rounds)
        icl_mean, icl_low, icl_high = intent_cluster_bootstrap_ci(
            data, rounds=bootstrap_rounds
        )

        pass_count = sum(1 for x in data if _row_primary_pass(x))
        total = len(data)

        def ci(bounds: Tuple[Optional[float], Optional[float]]
               ) -> Optional[List[Optional[float]]]:
            return None if bounds[0] is None else [round(bounds[0], 4),
                                                   round(bounds[1], 4)]

        metrics[arm] = {
            "name": ARM_NAMES[arm],
            "total_samples": total,
            "pass_count": pass_count,
            "pass_rate": round(pass_count / total, 4),
            "pass_at_1": round(pass_at_k(total, pass_count, 1), 4),
            "primary_pass_layer": primary_layer,
            "pass_rate_95_ci": ci((p_low, p_high)),
            "intent_cluster_pass_rate_95_ci": ci((icl_low, icl_high)),
            "mean_tokens": round(t_mean, 1),
            "tokens_95_ci": ci((t_low, t_high)),
            "mean_cost_usd": round(c_mean, 5),
            "cost_95_ci": ci((c_low, c_high)),
            "success_decomposition": success_decomposition(data),
            "bootstrap_unit": "cell",
            "mean_pass_rate_intent_cluster": round(icl_mean, 4),
        }
        if include_wall_time:
            metrics[arm]["mean_wall_s"] = (
                round(sum(wall_values) / len(wall_values), 1)
                if wall_values else None
            )
            metrics[arm]["wall_samples"] = len(wall_values)

    guardian_cells = sum(
        metrics[arm]["success_decomposition"]["method_guard_reported"]
        for arm in ARMS
    )
    steps_cells = sum(
        metrics[arm]["success_decomposition"].get("method_steps_reported", 0)
        for arm in ARMS
    )
    layer_keys = (V3_JUDGE_LAYERS if primary_layer
                  == FROZEN_V3_PRIMARY_LAYER else V2_JUDGE_LAYERS)
    judge = {
        "layers": list(layer_keys),
        "descriptions": {key: JUDGE_LAYER_DESCRIPTIONS[key]
                         for key in layer_keys},
        "primary_layer": primary_layer,
        "method_guard_reported_cells": guardian_cells,
        "method_guard_unreported_cells": len(pair_keys) * len(ARMS) - guardian_cells,
    }
    if primary_layer == FROZEN_V3_PRIMARY_LAYER:
        judge["method_steps_reported_cells"] = steps_cells
        judge["method_steps_unreported_cells"] = (
            len(pair_keys) * len(ARMS) - steps_cells
        )

    by_key = {
        arm: {_pair_key(row): row for row in dataset[arm]}
        for arm in ARMS
    }
    passes = {
        arm: [_row_primary_pass(by_key[arm][key]) for key in pair_keys]
        for arm in ARMS
    }

    return {
        "evidence_mode": dataset["evidence_mode"],
        "inferential": bool(dataset["inferential"]),
        "source_files": dataset.get("source_files", []),
        "paired_cells": len(pair_keys),
        "interpretation": dataset.get("interpretation"),
        "judge": judge,
        "metrics": metrics,
        "comparisons": _build_comparisons(
            passes, test_family=comparison_family
        ),
        "intent_level_sensitivity": intent_level_sensitivity(dataset),
    }



def _vague_descriptives(dataset: Dict[str, Any]) -> Optional[Dict[str, Any]]:
    """Per-arm pass counts over the vague cells only (no comparisons)."""
    rows_by_arm = {arm: dataset[arm] for arm in ARMS}
    if not any(rows_by_arm.values()):
        return None
    return {
        "description": (
            "Deliberately vague intents; reported separately and never "
            "compared against the specified tiers."
        ),
        "arms": {
            arm: {
                "total_samples": len(rows),
                "pass_count": sum(1 for row in rows if _row_primary_pass(row)),
                "pass_rate": round(
                    sum(1 for row in rows if _row_primary_pass(row)) / len(rows), 4
                ) if rows else None,
            }
            for arm, rows in rows_by_arm.items()
        },
    }


def _bootstrap_metadata(rounds: int) -> Dict[str, Any]:
    if rounds == 0:
        note = ("--bootstrap-rounds 0: resampling skipped; no CI bounds are "
                "reported")
    elif rounds == FROZEN_BOOTSTRAP_ROUNDS:
        note = "pre-registered 2000 percentile resamples"
    else:
        note = (f"{rounds} resamples (NOT the pre-registered 2000; "
                "exploratory only)")
    return {
        "unit": "cell",
        "unit_description": (
            "one value per (model, intent, seed) cell; seeds of one intent "
            "are correlated, so this CI is narrower than a cluster bootstrap"
        ),
        "rounds": rounds,
        "rng_seed": BOOTSTRAP_RNG_SEED,
        "intent_cluster_unit": "model × intent (all seeds of a sampled intent)",
        "intent_cluster_rng_seed": INTENT_CLUSTER_BOOTSTRAP_RNG_SEED,
        "note": note,
    }


def _campaign_for_report(dataset: Dict[str, Any]) -> Optional[Dict[str, Any]]:
    campaign = dataset.get("campaign")
    if not campaign:
        return None
    seed_values = sorted({
        row.get("seed") for arm in ARMS for row in dataset.get(arm, [])
        if isinstance(row.get("seed"), int) and not isinstance(row.get("seed"), bool)
    })
    models = sorted({
        row.get("model") for arm in ARMS for row in dataset.get(arm, [])
        if isinstance(row.get("model"), str)
    })
    judge = campaign.get("judge")
    return {
        "stamp": campaign.get("stamp"),
        "generated_at": campaign.get("generated_at"),
        "provider": campaign.get("provider"),
        "models": models,
        "model": models[0] if len(models) == 1 else None,
        "multi_model_label": campaign.get("multi_model_label"),
        "arm_a_protocol": campaign.get("arm_a_protocol"),
        "profile": campaign.get("profile"),
        "attempts": campaign.get("attempts"),
        "max_retries": campaign.get("max_retries"),
        "budget_env": campaign.get("budget_env"),
        "creds_source": campaign.get("creds_source"),
        "judge_version": judge.get("version") if isinstance(judge, dict) else None,
        "judge_primary_layer": (
            judge.get("primary_layer") if isinstance(judge, dict) else None
        ),
        "seeds": {
            "declared_count": campaign.get("seeds_count"),
            "values": seed_values,
        },
        "run_order": campaign.get("run_order"),
        "intents_version": campaign.get("intents_version"),
        "intents_sha256": campaign.get("intents_sha256"),
        "harness_sha256": campaign.get("harness_sha256"),
        "binary_sha256": campaign.get("binary_sha256"),
        "binary": campaign.get("binary"),
        "cell_plan_sha256": campaign.get("cell_plan_sha256"),
        "campaign_note": campaign.get("campaign_note"),
    }


def _instrument_identity() -> Dict[str, str]:
    path = Path(__file__).resolve()
    return {
        "path": _display_path(path),
        "sha256": hashlib.sha256(path.read_bytes()).hexdigest(),
    }


def _reported_model_evidence(dataset: Dict[str, Any],
                             provider: str) -> Dict[str, Any]:
    """Record the endpoint-reported model values for one requested alias.

    Evidence only: the provider is grouped by the requested alias, never by
    this field (the GLM alias reports ``DeepSeek`` in the endpoint's response
    ``model`` field). A heterogeneity here is a stated limitation, not a
    reason to relabel cells.
    """
    counts: Dict[str, int] = {}
    for arm in ARMS:
        for row in dataset.get(arm, []):
            if row.get("model") != provider:
                continue
            value = row.get("reported_model")
            key = value if isinstance(value, str) and value else "(unreported)"
            counts[key] = counts.get(key, 0) + 1
    return {
        "grouped_by": "requested model alias (harness `model` field)",
        "reported_models": dict(sorted(counts.items())),
        "note": FROZEN_V3_PROVIDER_PROBE["reported_model_note"],
    }


def analyze_providers(dataset: Dict[str, Any], specified: Dict[str, Any],
                      bootstrap_rounds: int,
                      primary_layer: str, *,
                      pre_registered: bool) -> Dict[str, Any]:
    """v3 provider-family analysis (pre-registered primary + secondaries).

    The pre-registered provider family is the three REQUESTED aliases
    ``DeepSeek``, ``GLM``, and ``Qwen``. Within each provider the primary
    outcome is layer (d) over the specified-intent population, and the
    primary contrast is Arm C vs Arm B; the raw exact two-sided McNemar
    p-values are Holm-adjusted across the fixed three-provider family. A
    pooled exact sign test over the provider strata is the secondary analysis,
    the provider × arm interaction is exploratory, and the within-provider
    A/B/C contrasts (Holm over three) are secondary descriptions.
    """
    providers = _observed_models(dataset)
    entries: Dict[str, Any] = {}
    family: Dict[str, Dict[str, Any]] = {}

    for provider in providers:
        provider_specified = _filter_dataset(
            specified, vague=False, model=provider
        )
        provider_all = _filter_dataset(dataset, vague=None, model=provider)
        provider_vague = _filter_dataset(dataset, vague=True, model=provider)
        entry: Dict[str, Any] = {
            "requested_alias": provider,
            "reported_model_evidence": _reported_model_evidence(
                dataset, provider
            ),
        }
        if not any(provider_specified[arm] for arm in ARMS):
            entry.update({
                "status": "unavailable",
                "reason": "no specified cells for this provider",
            })
            entries[provider] = entry
            continue
        report = _population_report(
            provider_specified, bootstrap_rounds,
            primary_layer=primary_layer, include_wall_time=True,
            comparison_family="secondary_within_provider",
        )
        all_report = (
            _population_report(
                provider_all, bootstrap_rounds,
                primary_layer=primary_layer, include_wall_time=True,
                comparison_family="secondary_within_provider",
            )
            if any(provider_all[arm] for arm in ARMS) else None
        )
        comparison = report["comparisons"][PRIMARY_CONTRAST]
        family[provider] = {"p_value_exact": comparison["p_value_exact"]}
        entry.update({
            "status": "computed",
            "paired_cells": report["paired_cells"],
            "all_cells_per_arm": (
                all_report["paired_cells"] if all_report else None
            ),
            "judge": report["judge"],
            "metrics": report["metrics"],
            "comparisons": report["comparisons"],
            "comparisons_note": (
                "within-provider A/B/C contrasts with Holm over three are "
                "secondary; the pre-registered primary is the per-provider "
                "Arm C vs Arm B contrast with Holm over the three PROVIDERS"
            ),
            "intent_level_sensitivity": report["intent_level_sensitivity"],
            "per_tier_rates": per_tier_rates(
                {arm: provider_specified[arm] for arm in ARMS}
            ),
            "per_protocol": per_protocol_sensitivity(provider_specified),
            "vague_only": _vague_descriptives(provider_vague),
            "all_cells_sensitivity": ({
                "description": (
                    "SENSITIVITY ONLY: all cells of this provider including "
                    "the vague intents; not the primary analysis"
                ),
                "paired_cells": all_report["paired_cells"],
                "metrics": all_report["metrics"],
                "comparisons": all_report["comparisons"],
                "intent_level_sensitivity":
                    all_report["intent_level_sensitivity"],
            } if all_report else None),
        })
        entries[provider] = entry

    if family:
        holm_adjust_p_values(
            family,
            p_key="p_value_exact",
            out_key="p_value_holm",
            significance_key="significant",
        )
        for provider in providers:
            if provider not in family:
                continue
            comparison = entries[provider]["comparisons"][PRIMARY_CONTRAST]
            entries[provider]["primary"] = {
                "contrast": PRIMARY_CONTRAST,
                "test": "exact_two_sided_mcnemar",
                "b": comparison["b"],
                "c": comparison["c"],
                "discordant": comparison["discordant"],
                "p_value_exact": comparison["p_value_exact"],
                "p_value_holm": family[provider]["p_value_holm"],
                "significant": family[provider]["significant"],
                "holm_family_size": len(family),
                "alpha": ALPHA,
            }

    primary_providers = [provider for provider in providers
                         if "primary" in entries.get(provider, {})]
    strata = [
        (provider,
         entries[provider]["primary"]["b"],
         entries[provider]["primary"]["c"])
        for provider in primary_providers
    ]
    if strata:
        pooled = pooled_sign_test(strata)
        pooled["role"] = "secondary"
    else:
        pooled = {
            "status": "unavailable",
            "reason": "no provider yielded a primary contrast",
        }

    interaction = provider_arm_interaction(
        specified, rounds=bootstrap_rounds
    ) if any(specified[arm] for arm in ARMS) else {
        "status": "unavailable", "reason": "no specified cells"
    }

    return {
        "status": "computed" if primary_providers else "unavailable",
        "provider_family": providers,
        "provider_probe": FROZEN_V3_PROVIDER_PROBE,
        "primary": {
            "test": FROZEN_V3_PRIMARY_TEST,
            "label": ("pre-registered" if pre_registered else "exploratory"),
            "contrast": PRIMARY_CONTRAST,
            "holm_family_size": len(family),
            "alpha": ALPHA,
            "by_provider": {
                provider: entries[provider]["primary"]
                for provider in primary_providers
            },
            "significant_providers": [
                provider for provider in primary_providers
                if entries[provider]["primary"]["significant"]
            ],
            "any_significant": any(
                entries[provider]["primary"]["significant"]
                for provider in primary_providers
            ),
            "all_significant": (
                bool(primary_providers)
                and all(entries[provider]["primary"]["significant"]
                        for provider in primary_providers)
            ),
            "note": (
                "Per-provider exact two-sided McNemar on the specified-intent "
                "layer-(d) outcome; Holm step-down across the fixed "
                "three-provider family. The pooled row below is secondary."
            ),
        },
        "pooled_provider_stratified": pooled,
        "interaction": interaction,
        "providers": entries,
    }


def analyze_arms(dataset: Dict[str, Any],
                 bootstrap_rounds: int = FROZEN_BOOTSTRAP_ROUNDS,
                 exclude_vague: bool = True,
                 require_plan: Optional[bool] = None) -> Dict[str, Any]:
    """Performs full statistical evaluation across arms.

    By default the primary analysis covers **specified intents only**:
    the three deliberately vague intents are excluded from every metric,
    tier aggregate, and paired test, matching the reporting contract the
    README states. They are reported descriptively in ``vague_only`` and
    included only in the clearly labeled ``with_vague_sensitivity``.

    For a v3 dataset the primary success layer is (d) and the report gains
    a ``provider_analysis`` block whose pre-registered primary is the
    per-provider Arm C vs Arm B exact McNemar with Holm over the fixed
    three-provider family; the pooled comparisons in this report are then
    descriptive. v2 datasets are unchanged (no provider block, layer (c)).

    ``exclude_vague=False`` preserves the historical behavior for callers
    that select their own population explicitly (``posthoc_analysis.py``,
    whose ``vague3`` subset would otherwise be empty).

    ``require_plan``: ``None`` validates whenever the dataset declares the
    frozen v2 plan or a v3 plan identity; ``True`` also refuses datasets
    without the frozen campaign metadata (the CLI); ``False`` permits
    programmatic historical/post-hoc re-analysis (labeled exploratory).
    """
    if bootstrap_rounds < 0:
        raise AnalysisError("--bootstrap-rounds must be >= 0")
    if require_plan is None:
        campaign = dataset.get("campaign") or {}
        require_plan = (
            campaign.get("intents_version") == FROZEN_INTENTS_VERSION
            or _dataset_plan_family(campaign) == "v3"
        )
    plan = validate_dataset_plan(dataset, strict=bool(require_plan))
    if plan.get("status") == "validated" and bootstrap_rounds not in (
            0, FROZEN_BOOTSTRAP_ROUNDS):
        raise AnalysisError(
            f"--bootstrap-rounds {bootstrap_rounds} is not the pre-registered "
            f"{FROZEN_BOOTSTRAP_ROUNDS} (0 means explicitly skip)"
        )
    plan_validated = plan.get("status") == "validated"
    if plan_validated:
        # A validated frozen plan decides the family, never the row keys: a
        # v2 campaign with injected step verdicts must not be re-scored as
        # v3 (the v2 guard also rejects those rows).
        is_v3 = plan.get("intents_version") == "v3"
    else:
        is_v3 = dataset_primary_layer(dataset) == FROZEN_V3_PRIMARY_LAYER
    primary_layer = (FROZEN_V3_PRIMARY_LAYER if is_v3
                     else FROZEN_JUDGE_PRIMARY_LAYER)
    comparison_family = ("descriptive_pooled_across_providers" if is_v3
                         else "primary")

    full_pair_keys = validate_paired_dataset(dataset)

    if exclude_vague:
        primary = _filter_dataset(dataset, vague=False)
        vague = _filter_dataset(dataset, vague=True)
        if any(primary[arm] for arm in ARMS):
            report = _population_report(
                primary, bootstrap_rounds, primary_layer=primary_layer,
                include_wall_time=is_v3,
                comparison_family=comparison_family,
            )
        else:
            report = _empty_population(
                dataset,
                "no specified cells: a vague-only dataset cannot support "
                "the primary analysis",
            )
        report["exclude_vague"] = True
        report["primary_population"] = {
            "description": "specified intents; vague excluded",
            "paired_cells": report["paired_cells"],
            "vague_cells_per_arm": len(vague["arm_a"]),
        }
        report["vague_only"] = _vague_descriptives(vague)
        if any(vague[arm] for arm in ARMS):
            sensitivity = _population_report(
                dataset, bootstrap_rounds, primary_layer=primary_layer,
                include_wall_time=is_v3,
                comparison_family=comparison_family,
            )
            report["with_vague_sensitivity"] = {
                "description": (
                    "SENSITIVITY ONLY: all cells including the vague intents; "
                    "not the primary analysis"
                ),
                "paired_cells": sensitivity["paired_cells"],
                "metrics": sensitivity["metrics"],
                "comparisons": sensitivity["comparisons"],
                "intent_level_sensitivity":
                    sensitivity["intent_level_sensitivity"],
            }
        else:
            report["with_vague_sensitivity"] = None
    else:
        primary = dataset
        report = _population_report(
            dataset, bootstrap_rounds, primary_layer=primary_layer,
            include_wall_time=is_v3,
            comparison_family=comparison_family,
        )
        report["exclude_vague"] = False
        report["primary_population"] = {
            "description": "caller-selected population; no vague filtering",
            "paired_cells": report["paired_cells"],
            "vague_cells_per_arm": sum(
                1 for row in dataset["arm_a"] if row.get("vague")
            ),
        }
        report["vague_only"] = None
        report["with_vague_sensitivity"] = None

    # `full_pair_keys` are distinct (model, intent, seed) cells, so this is
    # already the per-arm cell count for the whole campaign.
    report["all_cells_per_arm"] = len(full_pair_keys)
    report["primary_test"] = (
        FROZEN_V3_PRIMARY_TEST if is_v3 else PRIMARY_TEST
    )
    report["primary_contrast"] = PRIMARY_CONTRAST
    report["sensitivity_test"] = SENSITIVITY_TEST
    report["alpha"] = ALPHA
    report["primary_label"] = plan.get("primary_label", "exploratory")
    report["plan"] = plan
    report["campaign"] = _campaign_for_report(dataset)
    report["instrument"] = _instrument_identity()
    report["judge_consistency"] = _judge_consistency(dataset)
    report["exclusions"] = (
        dict(V3_EXCLUSION_POLICY) if is_v3 else EXCLUSION_POLICY
    )
    report["limitations"] = list(V3_LIMITATIONS if is_v3 else LIMITATIONS)
    report["bootstrap"] = _bootstrap_metadata(bootstrap_rounds)
    report["per_tier_rates"] = per_tier_rates(
        {arm: primary[arm] for arm in ARMS}
    ) if any(primary[arm] for arm in ARMS) else {
        "status": "unavailable", "reason": "no primary-population rows"
    }
    report["per_protocol"] = (
        per_protocol_sensitivity(primary)
        if any(primary[arm] for arm in ARMS)
        else {"status": "unavailable", "reason": "no primary-population rows"}
    )
    if is_v3:
        # v3-only surfaces: the pre-registered primary is per provider, the
        # pooled tests above are descriptive, and the nominal cost estimate
        # is flagged as not a bill.
        report["primary_layer"] = primary_layer
        report["secondary_test"] = FROZEN_V3_SECONDARY_TEST
        report["secondary_test_preregistered_label"] = (
            FROZEN_V3_SECONDARY_TEST_PREREGISTERED_LABEL
        )
        report["secondary_test_status"] = FROZEN_V3_SECONDARY_TEST_STATUS
        if any(primary[arm] for arm in ARMS):
            report["provider_analysis"] = analyze_providers(
                dataset, primary, bootstrap_rounds, primary_layer,
                pre_registered=plan_validated,
            )
        else:
            report["provider_analysis"] = {
                "status": "unavailable",
                "reason": "no specified cells: the provider analysis "
                          "requires the primary population",
            }
        report["resource_basis"] = dict(FROZEN_V3_RESOURCE_BASIS)
        if report.get("campaign") is not None:
            campaign = dataset.get("campaign") or {}
            report["campaign"]["intents_plan"] = "v3"
            report["campaign"]["intents_file"] = campaign.get("intents_file")
    return report


# ── Markdown rendering ──────────────────────────────────────────────────────

def _fmt_p(value: Optional[float]) -> str:
    if value is None:
        return "—"
    return f"{value:.4e}" if value < 0.001 else f"{value:.4f}"


def _fmt_ci(bounds: Optional[List[Optional[float]]]) -> str:
    if not bounds or bounds[0] is None:
        return "skipped (0 resamples)"
    return f"[{bounds[0]:.3f}, {bounds[1]:.3f}]"


def _arm_table(md: List[str], metrics: Dict[str, Any]) -> None:
    has_wall = any("mean_wall_s" in info for info in metrics.values())
    header = ("| Arm | Description | Cells | Pass@1 | Cell bootstrap 95% CI | "
              "Intent-cluster bootstrap 95% CI | Mean Tokens (ITT) | "
              "Mean Cost $ (ITT) |")
    separator = ("| :--- | :--- | :---: | :---: | :---: | :---: | :---: | "
                 ":---: |")
    if has_wall:
        header += " Mean Wall s (completed) |"
        separator += " :---: |"
    md.extend([header, separator])
    for arm_id in ARMS:
        info = metrics[arm_id]
        row = (
            f"| **{arm_id.upper()}** | {info['name']} | {info['total_samples']} | "
            f"**{info['pass_at_1']*100:.1f}%** | "
            f"{_fmt_ci(info['pass_rate_95_ci'])} | "
            f"{_fmt_ci(info['intent_cluster_pass_rate_95_ci'])} | "
            f"{info['mean_tokens']:.0f} | ${info['mean_cost_usd']:.4f} |"
        )
        if has_wall:
            wall = info.get("mean_wall_s")
            row += f" {'—' if wall is None else f'{wall:.0f}'} |"
        md.append(row)


def _decomposition_table(md: List[str], metrics: Dict[str, Any],
                         judge: Dict[str, Any]) -> None:
    """Cumulative judge-layer table; (c) is the v2 primary, (d) the v3 one."""
    has_steps = any(
        "gates_fidelity_method_steps_method_guard"
        in ((metrics[arm].get("success_decomposition") or {}).get("layers") or {})
        for arm in ARMS
    )
    if has_steps:
        md.extend([
            "| Arm | (a) gates only | (b) gates + fidelity | (c) gates + "
            "fidelity + method guard | (d) gates + fidelity + method steps + "
            "method guard | Guard-only blocks | Step-only blocks |",
            "| :--- | :---: | :---: | :---: | :---: | :---: | :---: |",
        ])
    else:
        md.extend([
            "| Arm | (a) gates only | (b) gates + fidelity | (c) gates + "
            "fidelity + method guard | Guard-only blocks |",
            "| :--- | :---: | :---: | :---: | :---: |",
        ])

    def cell(layers: Dict[str, Any], key: str) -> str:
        info = layers.get(key) or {}
        total = info.get("total_samples", 0)
        count = info.get("pass_count", 0)
        rate = info.get("pass_rate")
        return f"{count}/{total}" + (f" ({rate * 100:.1f}%)" if rate is not None else "")

    for arm_id in ARMS:
        decomposition = metrics[arm_id].get("success_decomposition") or {}
        layers = decomposition.get("layers") or {}
        if has_steps:
            md.append(
                f"| **{arm_id.upper()}** | {cell(layers, 'gates_only')} | "
                f"{cell(layers, 'gates_fidelity')} | "
                f"{cell(layers, 'gates_fidelity_method_guard')} | "
                f"{cell(layers, 'gates_fidelity_method_steps_method_guard')} | "
                f"{decomposition.get('method_guard_blocked', 0)} | "
                f"{decomposition.get('method_steps_blocked', 0)} |"
            )
        else:
            md.append(
                f"| **{arm_id.upper()}** | {cell(layers, 'gates_only')} | "
                f"{cell(layers, 'gates_fidelity')} | "
                f"{cell(layers, 'gates_fidelity_method_guard')} | "
                f"{decomposition.get('method_guard_blocked', 0)} |"
            )

    if has_steps:
        md.extend([
            "",
            "The layers are cumulative: (b) includes (a), (c) includes (b), "
            "and (d) includes (c). Layer (d) is the primary success outcome "
            "for intent set v3, derived from gates ∧ fidelity ∧ method steps "
            "∧ method guard. `Guard-only blocks` counts cells that reach "
            "layer (b) but name a declared forbidden method; `Step-only "
            "blocks` counts cells that reach layer (c) but miss a declared "
            "method step. Neither layer is a scientific judge.",
        ])
    else:
        md.extend([
            "",
            "The layers are cumulative: (b) includes (a), (c) includes (b). "
            "Layer (c) is the primary success outcome, derived from gates ∧ "
            "fidelity ∧ method guard. `Guard-only blocks` counts cells that reach "
            "layer (b) but name a declared forbidden method — the only cells the "
            "v2 method guard can change relative to the historical v1 judge.",
        ])
    if judge.get("method_guard_reported_cells", 0) == 0:
        md.extend([
            "",
            "> No cell carries an explicit method-guard verdict (legacy "
            "judge v1 data: gates + fidelity); layer (c) equals layer (b).",
        ])
    elif judge.get("method_guard_unreported_cells", 0) > 0:
        md.extend([
            "",
            f"> {judge['method_guard_unreported_cells']} cell verdict(s) carry "
            "no explicit method-guard verdict (mixed legacy/v2 rows); for "
            "those cells layer (c) equals layer (b).",
        ])
    if has_steps:
        if judge.get("method_steps_reported_cells", 0) == 0:
            md.extend([
                "",
                "> No cell carries an explicit method-step verdict; layer (d) "
                "equals layer (c) for every cell.",
            ])
        elif judge.get("method_steps_unreported_cells", 0) > 0:
            md.extend([
                "",
                f"> {judge['method_steps_unreported_cells']} cell verdict(s) "
                "carry no explicit method-step verdict (legacy rows); for those "
                "cells layer (d) equals layer (c).",
            ])


def _exact_table(md: List[str], comparisons: Dict[str, Any],
                 primary_note: str = "— PRE-REGISTERED PRIMARY") -> None:
    md.extend([
        "| Contrast | Discordant (b/c) | Exact two-tailed p | Holm exact p | "
        "Significant (exact Holm, $\\alpha=0.05$) |",
        "| :--- | :---: | :---: | :---: | :---: |",
    ])
    for pair, res in comparisons.items():
        label = pair.replace("_", " ").upper()
        if res.get("is_primary_contrast"):
            label += f" {primary_note}"
        sig = "**YES** (Holm exact p < 0.05)" if res["significant"] else "NO"
        md.append(
            f"| **{label}** | {res['b']} / {res['c']} | "
            f"{_fmt_p(res['p_value_exact'])} | {_fmt_p(res['p_value_holm'])} | "
            f"{sig} |"
        )


def _edwards_table(md: List[str], comparisons: Dict[str, Any],
                   primary_note: str = " (primary contrast)") -> None:
    md.extend([
        "| Contrast | $\\chi^2$ (df=1) | Edwards $p$ | Holm Edwards $p$ | "
        "Significant (asymptotic sensitivity) |",
        "| :--- | :---: | :---: | :---: | :---: |",
    ])
    for pair, res in comparisons.items():
        label = pair.replace("_", " ").upper()
        if res.get("is_primary_contrast"):
            label += primary_note
        sig = "yes (sensitivity only)" if res["significant_chi2_sensitivity"] else "no"
        md.append(
            f"| {label} | {res['chi2']} | {_fmt_p(res['p_value_chi2'])} | "
            f"{_fmt_p(res['p_value_holm_chi2'])} | {sig} |"
        )


def _tier_table(md: List[str], tier_rates: Dict[str, Any]) -> None:
    tiers = tier_rates.get("tiers", [])
    md.extend([
        "| Arm | " + " | ".join(tiers) + " |",
        "| :--- | " + " | ".join(":---:" for _ in tiers) + " |",
    ])
    for arm in ARMS:
        cells = []
        for tier in tiers:
            info = tier_rates["arms"][arm][tier]
            rate = ("—" if info["pass_rate"] is None
                    else f"{info['pass_rate']*100:.1f}%")
            cells.append(f"{info['pass_count']}/{info['total_samples']} ({rate})")
        md.append(f"| **{arm.upper()}** | " + " | ".join(cells) + " |")


def _provenance_section(md: List[str], report: Dict[str, Any]) -> None:
    plan = report.get("plan") or {}
    campaign = report.get("campaign") or {}
    instrument = report.get("instrument") or {}
    planned = plan.get("planned_cells_per_arm") or {}
    is_v3 = (plan.get("intents_version") == "v3"
             or report.get("primary_layer") == FROZEN_V3_PRIMARY_LAYER)
    if plan.get("status") == "validated" and is_v3:
        planned_line = (
            f"{plan.get('specified_intents')} specified intents × "
            f"{len(plan.get('seeds') or [])} seeds × "
            f"{len(plan.get('provider_family') or [])} requested aliases = "
            f"{planned.get('primary_specified')} primary paired cells/arm "
            f"({planned.get('primary_specified_per_provider')} per provider); "
            f"{planned.get('all')} all-cells/arm; "
            f"{plan.get('planned_total_cells')} campaign cells"
        )
    elif plan.get("status") == "validated":
        planned_line = (
            f"{plan.get('specified_intents')} specified intents × "
            f"{len(plan.get('seeds') or [])} seeds = "
            f"{planned.get('primary_specified')} primary paired cells/arm; "
            f"{planned.get('all')} all-cells/arm; "
            f"{plan.get('planned_total_cells')} campaign cells"
        )
    else:
        planned_line = ("not applicable (no frozen plan)" if is_v3
                        else "not applicable (no frozen v2 plan)")
    md.extend([
        "| Item | Value |",
        "| :--- | :--- |",
        f"| Plan status | {plan.get('status', 'unknown')} |",
        f"| Primary label | {report.get('primary_label')} |",
        f"| Planned N | {planned_line} |",
        f"| Actual paired N (primary population) | {report.get('paired_cells', 0)} |",
        f"| Actual cells per arm (all) | {report.get('all_cells_per_arm', '—')} |",
        f"| Seeds | {(campaign.get('seeds') or {}).get('values', '—')} "
        f"(declared count {(campaign.get('seeds') or {}).get('declared_count', '—')}) |",
        f"| Provider | {campaign.get('provider') or '—'} |",
        f"| Model | {campaign.get('model') or campaign.get('models') or '—'} |",
        f"| Run order | {campaign.get('run_order') or '—'} |",
        f"| Execution profile | {campaign.get('profile') or '—'} |",
        f"| Attempts / max_retries | {campaign.get('attempts', '—')} / "
        f"{campaign.get('max_retries', '—')} |",
        f"| Budget env | "
        f"{'; '.join(f'{k}={v}' for k, v in sorted((campaign.get('budget_env') or {}).items())) or '—'} |",
        f"| Credentials source | {campaign.get('creds_source') or '—'} |",
        f"| Judge | {campaign.get('judge_version') or '—'} "
        f"(primary layer {campaign.get('judge_primary_layer') or '—'}) |",
        f"| Arm A protocol (resolved) | {campaign.get('arm_a_protocol') or '—'} |",
        f"| Intent set | {campaign.get('intents_version') or '—'} |",
        f"| intents_sha256 | `{campaign.get('intents_sha256') or '—'}` |",
        f"| harness_sha256 | `{campaign.get('harness_sha256') or '—'}` |",
        f"| binary_sha256 | `{campaign.get('binary_sha256') or '—'}` |",
        f"| cell_plan_sha256 | `{campaign.get('cell_plan_sha256') or '—'}` |",
        f"| Cell plan verification | "
        f"{plan.get('cell_plan_verification', '—')} |",
        f"| Analysis instrument | `{instrument.get('path', '—')}` sha256 "
        f"`{instrument.get('sha256', '—')}` |",
    ])
    if is_v3:
        provider_analysis = report.get("provider_analysis") or {}
        family = (provider_analysis.get("provider_family")
                  or plan.get("provider_family") or [])
        probe = (plan.get("provider_probe")
                 or provider_analysis.get("provider_probe") or {})
        resource_basis = report.get("resource_basis") or {}
        md.extend([
            f"| Provider family | "
            f"{', '.join(family)} (requested aliases) |",
            f"| Provider grouping | "
            f"{probe.get('grouping_key', 'requested model alias')} |",
            f"| Primary layer | {report.get('primary_layer') or '—'} |",
            f"| Primary test | {report.get('primary_test') or '—'} |",
            f"| Secondary test | {report.get('secondary_test') or '—'} |",
            f"| Secondary test status | "
            f"{report.get('secondary_test_status') or '—'} |",
            f"| Resource basis | "
            f"actual cash cost ${resource_basis.get('actual_cash_cost_usd', 0):.2f}"
            f" — {resource_basis.get('cost_basis', '—')} |",
        ])
    if plan.get("status") != "validated":
        md.extend([
            "",
            f"> Plan not validated ({plan.get('reason', 'no frozen plan record')}): "
            "this report is **exploratory**, not a pre-registered analysis.",
        ])


def _render_pair_sections(md: List[str], report: Dict[str, Any],
                          comparisons: Dict[str, Any],
                          primary_note: str = "— PRE-REGISTERED PRIMARY",
                          edwards_note: str = " (primary contrast)",
                          intro: Optional[List[str]] = None) -> None:
    if intro is None:
        intro = [
            "McNemar's test is applied only after exact cell matching across all arms.",
            "The exact two-sided McNemar is the **pre-registered primary** test; the",
            "significance column below judges the Holm step-down adjusted exact",
            "p-value over the fixed three-contrast family (raw values alongside).",
            "The pre-registered primary contrast is **Arm C vs Arm B**.",
        ]
    md.extend(intro + [""])
    _exact_table(md, comparisons, primary_note=primary_note)
    md.extend([
        "",
        "**Sensitivity — asymptotic Edwards continuity-corrected $\\chi^2$ "
        "(Holm), explicitly NOT the primary test.** It is reported for "
        "continuity only and may disagree with the exact primary near the "
        "0.05 boundary.",
        "",
    ])
    _edwards_table(md, comparisons, primary_note=edwards_note)


def _render_provider_section(md: List[str], report: Dict[str, Any],
                             heading) -> None:
    """v3 provider-family section: primary, pooled secondary, exploratory."""
    provider_analysis = report.get("provider_analysis") or {}
    if provider_analysis.get("status") != "computed":
        heading("Provider analysis (unavailable)")
        md.append(f"> {provider_analysis.get('reason', 'not computed')}")
        return
    probe = provider_analysis.get("provider_probe") or {}
    family = provider_analysis.get("provider_family") or []
    primary_block = provider_analysis.get("primary") or {}
    heading_label = (
        "PRE-REGISTERED PRIMARY"
        if primary_block.get("label") == "pre-registered"
        else "EXPLORATORY (no validated frozen plan)"
    )
    heading(f"Provider analysis — {heading_label} "
            "(per-provider Arm B vs Arm C, exact McNemar + Holm)")
    md.extend([
        f"> Provider family (requested aliases): **{', '.join(family)}**. Cells "
        "are grouped by the requested alias the harness records (`model` / "
        "`requested_model`). The endpoint's response `model` field is evidence "
        "only, never an identity key.",
        "",
        f"> Pre-freeze probe ({probe.get('probe_date', '—')}): the service's "
        f"`/models` list names {', '.join(probe.get('listed_models') or [])}; "
        f"the response `model` field reported "
        f"{probe.get('reported_model_field')}. "
        f"{probe.get('reported_model_note', '')}",
        "",
        "| Provider (requested alias) | Specified cells | b / c | Exact "
        "two-tailed p | Holm p (3-provider family) | Significant |",
        "| :--- | :---: | :---: | :---: | :---: | :---: |",
    ])
    for provider in family:
        entry = (provider_analysis.get("providers") or {}).get(provider) or {}
        primary = (primary_block.get("by_provider") or {}).get(provider)
        if not primary:
            md.append(f"| **{provider}** | — | — | — | — | unavailable |")
            continue
        sig = "**YES**" if primary["significant"] else "NO"
        md.append(
            f"| **{provider}** | {entry.get('paired_cells', '—')} | "
            f"{primary['b']} / {primary['c']} | "
            f"{_fmt_p(primary['p_value_exact'])} | "
            f"{_fmt_p(primary['p_value_holm'])} | {sig} |"
        )
    md.extend([
        "",
        f"> {primary_block.get('note', '')} "
        f"alpha = {primary_block.get('alpha', ALPHA)}; Holm family size = "
        f"{primary_block.get('holm_family_size', '—')}.",
    ])

    pooled = provider_analysis.get("pooled_provider_stratified") or {}
    md.extend([
        "",
        "**Secondary — pooled exact sign test (equal-weight provider strata).**",
    ])
    if pooled.get("test"):
        van_elteren = pooled.get("van_elteren_sensitivity") or {}
        asymptotic = pooled.get("asymptotic") or {}
        md.extend([
            f"> {pooled.get('test_description', '')}",
            "",
            "| Stratum | b | c | Discordant |",
            "| :--- | :---: | :---: | :---: |",
        ])
        for stratum in pooled.get("strata", []):
            md.append(
                f"| {stratum['provider']} | {stratum['b']} | {stratum['c']} | "
                f"{stratum['discordant']} |"
            )
        md.extend([
            "",
            "| Pooled result | Value |",
            "| :--- | :--- |",
            f"| Pooled b / c | {pooled['b']} / {pooled['c']} "
            f"({pooled['discordant']} discordant) |",
            f"| Exact two-sided p (equal per-pair weight) | "
            f"{_fmt_p(pooled['p_value_exact'])} |",
            f"| van Elteren weighted exact p (sensitivity) | "
            f"{_fmt_p(van_elteren.get('p_value_exact'))} |",
            f"| Asymptotic paired chi-square p (sensitivity) | "
            f"{_fmt_p(asymptotic.get('p_value'))} |",
        ])
    else:
        md.append(f"> Unavailable: {pooled.get('reason', 'not computed')}")

    interaction = provider_analysis.get("interaction") or {}
    md.extend(["", "**Exploratory — provider × arm interaction "
                   "(difference in differences).**"])
    if interaction.get("status") == "computed":
        md.extend([
            f"> {interaction.get('description', '')} The percentile CI "
            f"resamples {interaction.get('bootstrap_unit', 'clusters')} "
            f"({interaction.get('rounds')} resamples, RNG seed "
            f"{interaction.get('rng_seed')}).",
            "",
            "| Provider pair | Difference in differences (C−B) | 95% CI |",
            "| :--- | :---: | :---: |",
        ])
        for pair in interaction.get("pairwise_difference_in_differences", []):
            estimate = pair.get("difference_in_differences")
            md.append(
                f"| {' vs '.join(pair['providers'])} | "
                f"{'—' if estimate is None else f'{estimate:+.3f}'} | "
                f"{_fmt_ci(pair.get('ci95'))} |"
            )
        rates = []
        for provider in family:
            info = (interaction.get("providers") or {}).get(provider) or {}
            b_minus_c = info.get("b_minus_c") or {}
            estimate = b_minus_c.get("estimate")
            rates.append(
                f"{provider}: C−B "
                f"{'—' if estimate is None else f'{estimate:+.3f}'} "
                f"(CI {_fmt_ci(b_minus_c.get('ci95'))})"
            )
        if rates:
            md.extend(["", "> Per-provider C−B: " + "; ".join(rates) + "."])
    else:
        md.append(f"> Unavailable: {interaction.get('reason', 'not computed')}")

    for provider in family:
        entry = (provider_analysis.get("providers") or {}).get(provider) or {}
        md.extend(["", f"### Provider {provider}", ""])
        if entry.get("status") != "computed":
            md.append(f"> Unavailable: {entry.get('reason', 'not computed')}")
            continue
        evidence = entry.get("reported_model_evidence") or {}
        md.extend([
            f"> Requested alias **{provider}**; endpoint-reported `model` "
            f"values: {evidence.get('reported_models', {})}. "
            f"Grouping is by the requested alias: {evidence.get('note', '')}",
            "",
        ])
        _arm_table(md, entry["metrics"])
        md.extend(["", "Within-provider A/B/C contrasts (secondary; Holm over "
                       "the three contrasts):", ""])
        _render_pair_sections(
            md, report, entry["comparisons"],
            primary_note="(secondary within-provider)",
            edwards_note=" (secondary within-provider)",
            intro=[
                "These within-provider contrasts are secondary descriptions.",
                "The pre-registered primary is the per-provider Arm C vs Arm B",
                "contrast in the provider table above; this table's Holm",
                "adjustment is over the three within-provider contrasts.",
            ],
        )
        md.extend(["", "Success decomposition (cumulative judge layers):", ""])
        _decomposition_table(md, entry["metrics"], entry.get("judge") or {})
        tier_rates = entry.get("per_tier_rates") or {}
        if tier_rates.get("status") == "computed":
            md.extend(["", "Per-tier pass rates (specified intents, layer (d)):", ""])
            _tier_table(md, tier_rates)
        per_protocol = entry.get("per_protocol") or {}
        if per_protocol.get("status") == "computed":
            counts = per_protocol["infrastructure_cells"]
            comparison = per_protocol["comparisons"][PRIMARY_CONTRAST]
            md.extend([
                "",
                "Per-protocol infrastructure sensitivity: "
                + ", ".join(f"{arm} {counts[arm]['count']}" for arm in ARMS)
                + f"; B vs C N={comparison['paired_cells']} "
                f"dropped={comparison['dropped_pairs']} "
                f"b/c={comparison['b']}/{comparison['c']} "
                f"p={_fmt_p(comparison['p_value_exact'])}.",
            ])
        vague = entry.get("vague_only")
        if vague:
            md.extend([
                "",
                "Vague intents (descriptive only): "
                + ", ".join(
                    f"{arm} {vague['arms'][arm]['pass_count']}/"
                    f"{vague['arms'][arm]['total_samples']}"
                    for arm in ARMS
                ) + ".",
            ])
        all_cells = entry.get("all_cells_sensitivity")
        if all_cells:
            rates = ", ".join(
                f"{arm} {all_cells['metrics'][arm]['pass_count']}/"
                f"{all_cells['metrics'][arm]['total_samples']}"
                for arm in ARMS
            )
            md.extend([
                "",
                f"All-cells sensitivity (vague included; "
                f"{all_cells['paired_cells']} paired cells/arm): {rates}.",
            ])


def render_markdown_report(report: Dict[str, Any]) -> str:
    """Render a report whose evidence status and primary test are unambiguous."""
    metrics = report.get("metrics") or {}
    comparisons = report.get("comparisons") or {}
    synthetic = report["evidence_mode"] == "synthetic_fixture"
    primary = report.get("primary_population") or {}
    is_v3 = "provider_analysis" in report
    section = 1


    md = [
        (
            "# Synthetic Statistical Analysis Fixture (Non-Inferential)"
            if synthetic
            else "# Paired Statistical Benchmark Report"
        ),
        "",
    ]

    def heading(title: str) -> None:
        nonlocal section
        md.extend([f"## {section}. {title}", ""])
        section += 1

    if synthetic:
        md.extend([
            "> **NOT EXPERIMENTAL EVIDENCE.** This report was generated from a",
            "> deterministic synthetic fixture to test the analysis code. It must",
            "> not be cited as a benchmark result or used to claim superiority.",
            "",
        ])
    else:
        md.extend([
            f"> Primary population: {primary.get('description', 'unspecified')}. "
            f"Paired cells: {report.get('paired_cells', 0)}. Source files: "
            f"{len(report.get('source_files', []))}.",
            "",
        ])
    if report.get("exclude_vague", False) and report.get("vague_only"):
        md.extend([
            "> The deliberately vague intents are EXCLUDED from the primary",
            "> metrics, every tier aggregate, and every paired test in this report.",
            "> They are reported descriptively and included only in the labeled",
            "> all-cells sensitivity; they are never compared against the",
            "> specified tiers.",
            "",
        ])
    if is_v3:
        provider_analysis = report.get("provider_analysis") or {}
        family = provider_analysis.get("provider_family") or []
        resource_basis = report.get("resource_basis") or {}
        md.extend([
            f"> **v3 held-out campaign.** Pre-registered provider family: "
            f"{', '.join(family)} (requested aliases, grouped by the harness "
            "`model` field). Primary outcome: layer (d); primary test: "
            "per-provider Arm B vs Arm C exact McNemar, Holm over the provider "
            "family. The endpoint's response `model` field is evidence only "
            "(the GLM alias reports `DeepSeek` in it).",
            "",
            f"> **Resource basis.** Actual cash cost: "
            f"${resource_basis.get('actual_cash_cost_usd', 0):.2f} — "
            f"{resource_basis.get('cost_basis', '')} "
            f"{resource_basis.get('nominal_estimate_note', '')}",
            "",
        ])

    heading("Analysis provenance and plan validation")
    _provenance_section(md, report)
    md.extend(["", "Exclusions:", ""])
    md.extend([f"- **{key}** — {value}"
               for key, value in report.get("exclusions", {}).items()])

    if is_v3:
        md.append("")
        _render_provider_section(md, report, heading)

    population_label = primary.get("description", "population")
    md.append("")
    if is_v3:
        heading("Pooled analysis across requested aliases (descriptive; NOT "
                "the pre-registered primary)")
    else:
        heading(f"Primary analysis: arms & pass@1 ({population_label})")
    if metrics:
        _arm_table(md, metrics)
        bootstrap = report.get("bootstrap") or {}
        md.extend([
            "",
            f"> Bootstrap unit: **{bootstrap.get('unit')}** — "
            f"{bootstrap.get('unit_description')} ({bootstrap.get('note')}; "
            f"RNG seed {bootstrap.get('rng_seed')}). The intent-cluster "
            f"sensitivity resamples **{bootstrap.get('intent_cluster_unit')}** "
            f"(RNG seed {bootstrap.get('intent_cluster_rng_seed')}).",
        ])
        md.append("")
        heading("Success decomposition (cumulative judge layers)")
        _decomposition_table(md, metrics, report.get("judge") or {})
        judge = report.get("judge") or {}
        descriptions = judge.get("descriptions") or {}
        if descriptions:
            md.append("")
            for key in judge.get("layers", []):
                md.append(f"- **{key}** — {descriptions[key]}")
    else:
        md.append(
            f"> **Primary analysis unavailable:** "
            f"{report.get('primary_unavailable', 'no scored specified cells')}"
        )

    md.append("")
    if is_v3:
        heading("Pooled paired McNemar tests (descriptive; NOT the "
                "pre-registered primary)")
    else:
        heading("Primary paired hypothesis testing (exact McNemar + Holm)")
    if comparisons:
        if is_v3:
            _render_pair_sections(
                md, report, comparisons,
                primary_note="(pooled descriptive; per-provider is primary)",
                edwards_note=" (pre-registered contrast; pooled)",
                intro=[
                    "These paired tests pool all requested aliases; they are",
                    "descriptive, not the pre-registered primary analysis. The",
                    "pre-registered primary is the per-provider Arm C vs Arm B",
                    "exact McNemar with Holm over the provider family (above).",
                    "A pooled estimate can mask opposite within-provider effects.",
                ],
            )
        else:
            _render_pair_sections(md, report, comparisons)
    else:
        md.append("> No primary paired test is available.")

    tier_rates = report.get("per_tier_rates") or {}
    md.append("")
    tier_label = ("secondary" if report.get("primary_label") == "pre-registered"
                  else "exploratory secondary")
    heading(f"Per-tier pass rates (specified intents; {tier_label})")
    if tier_rates.get("status") == "computed":
        _tier_table(md, tier_rates)
        md.append("")
        md.append(
            "Counts are layer (d) passes over specified cells in each tier."
            if is_v3 else
            "Counts are layer (c) passes over specified cells in each tier."
        )
    else:
        md.append(f"> Unavailable: {tier_rates.get('reason', 'no tier metadata')}")

    per_protocol = report.get("per_protocol") or {}
    md.append("")
    heading("Per-protocol infrastructure sensitivity (secondary)")
    if per_protocol.get("status") == "computed":
        md.extend([
            f"> Predicate: {per_protocol['predicate']}.",
            f"> Scope: {per_protocol['predicate_scope']}.",
            f"> Pairing rule: {per_protocol['pairing_rule']}.",
            "",
        ])
        md.extend(["| Arm | Infrastructure cells |", "| :--- | :---: |"])
        for arm in ARMS:
            md.append(
                f"| **{arm.upper()}** | "
                f"{per_protocol['infrastructure_cells'][arm]['count']} |"
            )
        md.extend([
            "",
            "| Contrast | Paired cells | Dropped pairs | b / c | Exact p | "
            "Holm exact p (sensitivity) |",
            "| :--- | :---: | :---: | :---: | :---: | :---: |",
        ])
        for name, _, _ in CONTRASTS:
            res = per_protocol["comparisons"][name]
            label = name.replace("_", " ").upper()
            if res.get("is_primary_contrast"):
                label += " (primary contrast)"
            md.append(
                f"| {label} | {res['paired_cells']} | {res['dropped_pairs']} | "
                f"{res['b']} / {res['c']} | {_fmt_p(res['p_value_exact'])} | "
                f"{_fmt_p(res['p_value_holm'])} |"
            )
    else:
        md.append(f"> Unavailable: {per_protocol.get('reason', 'not computed')}")

    vague = report.get("vague_only")
    if vague:
        md.append("")
        heading("Vague intents (descriptive only)")
        md.extend([f"> {vague['description']}", ""])
        md.extend([
            "| Arm | Cells | Pass | Rate |",
            "| :--- | :---: | :---: | :---: |",
        ])
        for arm_id in ARMS:
            info = vague["arms"][arm_id]
            rate = "—" if info["pass_rate"] is None else f"{info['pass_rate']*100:.1f}%"
            md.append(
                f"| **{arm_id.upper()}** | {info['total_samples']} | "
                f"{info['pass_count']} | {rate} |"
            )

    sensitivity = report.get("with_vague_sensitivity")
    if sensitivity:
        md.append("")
        heading("Sensitivity: all cells including vague (not the primary analysis)")
        md.extend([f"> {sensitivity['description']}", ""])
        _arm_table(md, sensitivity["metrics"])
        md.extend(["", "Paired tests over all cells:", ""])
        _render_pair_sections(md, report, sensitivity["comparisons"])

    intent_sensitivity = report.get("intent_level_sensitivity") or {}
    if intent_sensitivity:
        md.append("")
        heading("Intent-level sensitivity (seed-clustered; primary population)")
        md.extend([
            "Descriptive sensitivity only: each `(model, intent)` cluster is",
            "collapsed to one binary outcome across its seeds and the exact test",
            "is repeated at N = number of clusters. `all` = passed every seed,",
            "`any` = passed at least one, `majority` = passed more than half.",
            "The cell-level exact test above remains the pre-registered primary.",
            "",
            "| Rule | A vs B (b/c, exact p) | B vs C (b/c, exact p) | A vs C (b/c, exact p) |",
            "| :--- | :---: | :---: | :---: |",
        ])
        for rule_name, comps in intent_sensitivity.items():
            cells = []
            for pair in ("arm_b_vs_arm_a", "arm_c_vs_arm_b", "arm_c_vs_arm_a"):
                res = comps[pair]
                cells.append(f"{res['b']}/{res['c']}, "
                             f"{_fmt_p(res['p_value_exact'])}")
            md.append(f"| {rule_name} | " + " | ".join(cells) + " |")

    consistency = report.get("judge_consistency") or {}
    if consistency.get("disagreement_count"):
        md.append("")
        heading("Judge consistency warning")
        layer_label = ("(d) (gates ∧ fidelity ∧ method steps ∧ method guard)"
                       if is_v3 else
                       "(c) (gates ∧ fidelity ∧ method guard)")
        md.extend([
            f"> **{consistency['disagreement_count']} cell verdict(s) disagree "
            "with the recorded `success` field.** The primary uses layer "
            f"{layer_label}; the recorded field is kept visible, never "
            "substituted.",
        ])
        for item in consistency["disagreements"][:10]:
            md.append(
                f"- {item['arm']} / {item['intent_id']} / seed {item['seed']}: "
                f"recorded success={item['recorded_success']}, "
                f"layer (c)={item['layer_c']}"
            )

    md.append("")
    heading("Limitations")
    md.extend([f"- {item}" for item in report.get("limitations", [])])

    md.append("")
    heading("Interpretation")
    if synthetic:
        md.append("- Fixture-only output; no scientific conclusion is supported.")
    else:
        md.extend([
            "- Results are descriptive for the matched cells listed in the source files.",
            "- Significance does not establish generalization beyond the sampled intents, models, seeds, and execution environment.",
            "- Repair capability must be reported separately from static detection.",
        ])
        if is_v3:
            md.extend([
                "- Success layer (d) certifies gate-passing structure, "
                "named-tool presence, absence of declared wrong methods, and "
                "presence of each declared method-step keyword. It is a text "
                "proxy and does not certify scientific, methodological, or "
                "execution correctness.",
                "- Provider identity is the requested model alias; the endpoint "
                "response field is not a reliable discriminator, and a backend "
                "substitution cannot be fully ruled out from the response alone.",
            ])
        else:
            md.extend([
                "- Success layer (c) certifies gate-passing structure, "
                "named-tool presence, and absence of declared wrong methods. "
                "It does not certify scientific, methodological, or execution "
                "correctness.",
            ])

    return "\n".join(md)


# ── Console rendering ───────────────────────────────────────────────────────

def _print_arm_metrics(report: Dict[str, Any]) -> None:
    for arm_id, info in report["metrics"].items():
        wall = (f" | Wall: {info['mean_wall_s']:.0f}s"
                if info.get("mean_wall_s") is not None else "")
        print(
            f"{info['name']:<35} | Pass@1: {info['pass_at_1']*100:5.1f}% "
            f"(cell CI: {_fmt_ci(info['pass_rate_95_ci'])}; "
            f"intent-cluster CI: "
            f"{_fmt_ci(info['intent_cluster_pass_rate_95_ci'])}) "
            f"| Tokens (ITT): {info['mean_tokens']:6.0f} "
            f"| Cost: ${info['mean_cost_usd']:.4f}{wall}"
        )


def print_console_report(report: Dict[str, Any]) -> None:
    """Print the console surface; the exact Holm verdict is the primary."""
    synthetic = report["evidence_mode"] == "synthetic_fixture"
    is_v3 = "provider_analysis" in report
    print("=" * 80)
    print(
        "oxo-flow Synthetic Fixture (NON-INFERENTIAL)"
        if synthetic
        else "oxo-flow Paired Statistical Benchmark Report"
    )
    print("=" * 80)
    population = report.get("primary_population") or {}
    print(f"Primary population: {population.get('description', 'unspecified')} "
          f"({report.get('paired_cells', 0)} paired cells/arm)")
    plan = report.get("plan") or {}
    campaign = report.get("campaign") or {}
    print(f"Plan: {plan.get('status', 'unknown')} "
          f"(primary label: {report.get('primary_label')})")
    if campaign:
        seeds = campaign.get("seeds") or {}
        print(f"Seeds: {seeds.get('values', '—')} "
              f"(declared count {seeds.get('declared_count', '—')}) "
              f"| Provider: {campaign.get('provider') or '—'} "
              f"| Model: {campaign.get('model') or campaign.get('models') or '—'} "
              f"| Order: {campaign.get('run_order') or '—'}")
        budget = "; ".join(
            f"{key}={value}"
            for key, value in sorted((campaign.get("budget_env") or {}).items())
        ) or "—"
        print(f"Execution: profile={campaign.get('profile') or '—'} "
              f"| attempts={campaign.get('attempts', '—')} "
              f"| max_retries={campaign.get('max_retries', '—')} "
              f"| creds_source={campaign.get('creds_source') or '—'} "
              f"| judge={campaign.get('judge_version') or '—'} "
              f"| arm_a_protocol={campaign.get('arm_a_protocol') or '—'} "
              f"| budget: {budget}")
    for key, value in (report.get("exclusions") or {}).items():
        print(f"Exclusion ({key}): {value}")
    if not report["metrics"]:
        print(f"  primary unavailable: {report.get('primary_unavailable', '—')}")
    _print_arm_metrics(report)

    if is_v3:
        provider_analysis = report.get("provider_analysis") or {}
        print("-" * 80)
        if provider_analysis.get("status") == "computed":
            primary = provider_analysis.get("primary") or {}
            primary_label = (
                "PRE-REGISTERED PRIMARY"
                if primary.get("label") == "pre-registered"
                else "EXPLORATORY (no validated frozen plan)"
            )
            print(f"Provider analysis — {primary_label}: per-provider Arm B "
                  "vs C exact two-sided McNemar, Holm over the "
                  f"{primary.get('holm_family_size')} provider contrasts "
                  f"(alpha={primary.get('alpha')})")
            family = provider_analysis.get("provider_family") or []
            entries = provider_analysis.get("providers") or {}
            for provider in family:
                entry = entries.get(provider) or {}
                result = (primary.get("by_provider") or {}).get(provider)
                if not result:
                    print(f"  {provider}: unavailable")
                    continue
                sig = ("SIGNIFICANT" if result["significant"]
                       else "NOT SIGNIFICANT")
                print(f"  {provider}: N={entry.get('paired_cells')} "
                      f"b={result['b']} c={result['c']} "
                      f"exact p={result['p_value_exact']:.4e} "
                      f"holm p={result['p_value_holm']:.4e} ({sig})")
            pooled = provider_analysis.get("pooled_provider_stratified") or {}
            if pooled.get("test"):
                van_elteren = pooled.get("van_elteren_sensitivity") or {}
                asymptotic = pooled.get("asymptotic") or {}
                print("Pooled exact sign test (secondary; equal-weight provider strata): "
                      f"b={pooled['b']} c={pooled['c']} "
                      f"exact p={pooled['p_value_exact']:.4e}; "
                      "van Elteren p="
                      f"{van_elteren.get('p_value_exact', float('nan')):.4e}; "
                      "asymptotic chi2 p="
                      f"{asymptotic.get('p_value', float('nan')):.4e}")
            interaction = provider_analysis.get("interaction") or {}
            if interaction.get("status") == "computed":
                pairs = interaction.get("pairwise_difference_in_differences") or []
                summary = ", ".join(
                    f"{'/'.join(pair['providers'])}: "
                    f"{pair['difference_in_differences']:+.3f}"
                    for pair in pairs
                    if pair.get("difference_in_differences") is not None
                ) or "—"
                print("Provider x arm interaction (EXPLORATORY; difference in "
                      f"differences C−B): {summary}")
        else:
            print(f"Provider analysis unavailable: "
                  f"{provider_analysis.get('reason', 'not computed')}")
        resource_basis = report.get("resource_basis") or {}
        print("Resource basis: actual cash cost "
              f"${resource_basis.get('actual_cash_cost_usd', 0):.2f} "
              "(CSU free model service); est_cost_usd is a nominal "
              "price-table estimate, not a bill; tokens and wall time are the "
              "resource measures.")

    if report["metrics"]:
        print("-" * 80)
        print("Success decomposition (cumulative judge layers; "
              f"({'d' if is_v3 else 'c'}) is primary):")
        for arm_id, info in report["metrics"].items():
            decomposition = info.get("success_decomposition") or {}
            layers = decomposition.get("layers") or {}

            def layer_text(key: str) -> str:
                layer = layers.get(key) or {}
                return f"{layer.get('pass_count', 0)}/{layer.get('total_samples', 0)}"

            line = (
                f"  {arm_id:<8}: (a) gates {layer_text('gates_only')} | "
                f"(b) gates+fidelity {layer_text('gates_fidelity')} | "
                f"(c) gates+fidelity+guard "
                f"{layer_text('gates_fidelity_method_guard')}"
            )
            if is_v3:
                line += (
                    " | (d) gates+fidelity+steps+guard "
                    f"{layer_text('gates_fidelity_method_steps_method_guard')}"
                )
            line += (f" | guard-only blocks "
                     f"{decomposition.get('method_guard_blocked', 0)}")
            if is_v3:
                line += (f" | step-only blocks "
                         f"{decomposition.get('method_steps_blocked', 0)}")
            print(line)
        judge = report.get("judge") or {}
        if judge.get("method_guard_reported_cells", 0) == 0:
            print("  note: legacy rows carry no method-guard verdict "
                  "(judge v1); layer (c) equals layer (b)")
        elif judge.get("method_guard_unreported_cells", 0) > 0:
            print(f"  note: {judge['method_guard_unreported_cells']} cell "
                  "verdict(s) carry no method-guard verdict (mixed legacy/v2 "
                  "rows); layer (c) equals layer (b) for those cells")
        if is_v3 and judge.get("method_steps_unreported_cells", 0) > 0:
            print(f"  note: {judge['method_steps_unreported_cells']} cell "
                  "verdict(s) carry no method-step verdict; layer (d) equals "
                  "layer (c) for those cells")

    print("-" * 80)
    if is_v3:
        print("Pooled paired McNemar tests (descriptive across requested "
              "aliases; NOT the pre-registered primary)")
    else:
        print("Paired McNemar tests — PRIMARY: exact two-sided McNemar, Holm over "
              "the fixed 3-contrast family (alpha=0.05)")
    print(f"  Pre-registered primary contrast: {PRIMARY_CONTRAST} "
          "(Arm C vs Arm B)")
    comparisons = report.get("comparisons") or {}
    for pair, res in comparisons.items():
        if res.get("is_primary_contrast"):
            marker = (" [primary contrast; pooled descriptive]" if is_v3
                      else " [PRIMARY]")
        else:
            marker = ""
        sig = "SIGNIFICANT" if res["significant"] else "NOT SIGNIFICANT"
        print(f"  {pair}{marker}: b={res['b']} c={res['c']} "
              f"exact p={res['p_value_exact']:.4e} "
              f"holm exact p={res['p_value_holm']:.4e} ({sig})")
    if comparisons:
        print("Sensitivity — Edwards continuity-corrected chi-square + Holm "
              "(asymptotic; NOT the primary test):")
        for pair, res in comparisons.items():
            marker = " [primary contrast]" if res.get("is_primary_contrast") else ""
            sig = ("SIGNIFICANT" if res["significant_chi2_sensitivity"]
                   else "NOT SIGNIFICANT")
            print(f"  {pair}{marker}: chi2={res['chi2']:<6.2f} "
                  f"p={res['p_value_chi2']:.4e} "
                  f"holm p={res['p_value_holm_chi2']:.4e} "
                  f"({sig}, sensitivity only)")

    tier_rates = report.get("per_tier_rates") or {}
    if tier_rates.get("status") == "computed":
        print("-" * 80)
        print("Per-tier pass rates (specified intents, "
              f"layer ({'d' if is_v3 else 'c'})):")
        for arm in ARMS:
            cells = []
            for tier in tier_rates["tiers"]:
                info = tier_rates["arms"][arm][tier]
                rate = ("—" if info["pass_rate"] is None
                        else f"{info['pass_rate']*100:.1f}%")
                cells.append(f"{tier} {info['pass_count']}/"
                             f"{info['total_samples']} ({rate})")
            print(f"  {arm:<8}: " + " | ".join(cells))

    per_protocol = report.get("per_protocol") or {}
    print("-" * 80)
    if per_protocol.get("status") == "computed":
        print("Per-protocol infrastructure sensitivity (secondary; "
              "content failures retained):")
        counts = per_protocol["infrastructure_cells"]
        print("  infrastructure cells: " + ", ".join(
            f"{arm} {counts[arm]['count']}" for arm in ARMS))
        for name, _, _ in CONTRASTS:
            res = per_protocol["comparisons"][name]
            marker = " [primary contrast]" if res.get("is_primary_contrast") else ""
            print(f"  {name}{marker}: N={res['paired_cells']} "
                  f"dropped={res['dropped_pairs']} b={res['b']} c={res['c']} "
                  f"exact p={res['p_value_exact']:.4e} "
                  f"holm p={res['p_value_holm']:.4e}")
    else:
        print(f"Per-protocol sensitivity unavailable: "
              f"{per_protocol.get('reason', 'not computed')}")

    consistency = report.get("judge_consistency") or {}
    if consistency.get("disagreement_count"):
        print("-" * 80)
        print(f"WARNING: {consistency['disagreement_count']} cell verdict(s) "
              "disagree with the recorded `success` field; the primary uses "
              f"layer ({'d' if is_v3 else 'c'}). See the JSON/Markdown report.")

    vague = report.get("vague_only")
    if vague:
        print("-" * 80)
        print("Vague intents (descriptive only; never compared to specified tiers):")
        for arm_id, info in vague["arms"].items():
            rate = "—" if info["pass_rate"] is None else f"{info['pass_rate']*100:.1f}%"
            print(f"  {arm_id:<8}: {info['pass_count']}/{info['total_samples']} ({rate})")

    sensitivity = report.get("with_vague_sensitivity")
    if sensitivity:
        print("-" * 80)
        print("SENSITIVITY (all cells incl. vague; not the primary analysis):")
        for arm_id, info in sensitivity["metrics"].items():
            print(f"  {arm_id:<8}: Pass@1 {info['pass_at_1']*100:5.1f}% "
                  f"({info['pass_count']}/{info['total_samples']})")

    print("-" * 80)
    print("Limitations:")
    for item in report.get("limitations", []):
        print(f"  - {item}")
    print("=" * 80)


def main() -> None:
    parser = argparse.ArgumentParser(description="Statistical evaluation & hypothesis testing harness")
    parser.add_argument("--results-dir", default=None, help="Directory containing eval results")
    parser.add_argument("--out-json", default=None, help="Path to export JSON statistical report")
    parser.add_argument("--out-md", default=None, help="Path to export Markdown publication report")
    parser.add_argument(
        "--bootstrap-rounds", type=int, default=FROZEN_BOOTSTRAP_ROUNDS,
        help="Number of bootstrap resamples (0 = skip with a note; the "
             "pre-registered analysis uses 2000)",
    )
    parser.add_argument(
        "--synthetic-fixture",
        action="store_true",
        help="Use deterministic fake data to test this script; never inferential",
    )
    args = parser.parse_args()

    if bool(args.results_dir) == args.synthetic_fixture:
        parser.error("choose exactly one of --results-dir or --synthetic-fixture")
    if args.bootstrap_rounds < 0:
        parser.error("--bootstrap-rounds must be >= 0")

    try:
        if args.results_dir:
            dataset = load_benchmark_results(Path(args.results_dir))
            print(f"Loaded measured benchmark results from: {args.results_dir}")
            report = analyze_arms(dataset, bootstrap_rounds=args.bootstrap_rounds,
                                  require_plan=True)
        else:
            dataset = generate_synthetic_benchmark_dataset(n_intents=36)
            print("WARNING: synthetic fixture mode is non-inferential")
            report = analyze_arms(dataset, bootstrap_rounds=args.bootstrap_rounds,
                                  require_plan=False)
    except (AnalysisError, FileNotFoundError) as exc:
        print(f"error: {exc}", file=sys.stderr)
        raise SystemExit(2) from exc

    print_console_report(report)

    if args.out_json:
        out_j = Path(args.out_json)
        out_j.parent.mkdir(parents=True, exist_ok=True)
        out_j.write_text(json.dumps(report, indent=2))
        print(f"Statistical JSON exported to: {out_j}")

    if args.out_md:
        out_m = Path(args.out_md)
        out_m.parent.mkdir(parents=True, exist_ok=True)
        out_m.write_text(render_markdown_report(report))
        print(f"Publication Markdown exported to: {out_m}")


if __name__ == "__main__":
    main()
