#!/usr/bin/env python3
"""Reliability and paired statistics for the rubric appendix (#1445 L4).

Owns Cohen's kappa, ICC(2,1), percentile bootstrap confidence intervals, the
Wilcoxon signed-rank test, the per-arm/per-generator distributions, and the
paired intent-level effect-size helpers. All randomness is seeded and
deterministic.
"""

from __future__ import annotations

import math
import random
from collections import Counter

from rubric_protocol import RubricError
from rubric_sample import (
    ALIASES,
    ARM_BY_KEY,
    ARMS,
    split_workflow_key,
    workflow_key,
)


RUBRIC_BOOTSTRAP_SEED = 20261202
BOOTSTRAP_RESAMPLES = 2000
KAPPA_FLOOR = 0.60
ICC_FLOOR = 0.70


def cohen_kappa(left: list[bool], right: list[bool]) -> float:
    """Unweighted Cohen's kappa for two paired raters.

    A degenerate perfect agreement (both raters constant and identical) is
    reported as 1.0; a constant disagreement as 0.0.
    """
    if len(left) != len(right) or not left:
        raise ValueError("kappa needs two equal non-empty samples")
    n = len(left)
    agreement = sum(1 for a, b in zip(left, right) if a == b) / n
    left_counts = Counter(left)
    right_counts = Counter(right)
    expected = sum(
        (left_counts[category] / n) * (right_counts[category] / n)
        for category in sorted(set(left) | set(right), key=str)
    )
    if 1 - expected == 0:
        return 1.0 if agreement == 1.0 else 0.0
    return (agreement - expected) / (1 - expected)


def icc_2_1(left: list[float], right: list[float]) -> float | None:
    """ICC(2,1): two-way random effects, absolute agreement, single rater."""
    if len(left) != len(right) or len(left) < 2:
        raise ValueError("ICC(2,1) needs two equal samples of at least 2")
    n = len(left)
    k = 2
    values = list(left) + list(right)
    grand = sum(values) / (n * k)
    row_means = [(left[i] + right[i]) / 2 for i in range(n)]
    col_means = [sum(left) / n, sum(right) / n]
    ss_rows = k * sum((mean - grand) ** 2 for mean in row_means)
    ss_cols = n * sum((mean - grand) ** 2 for mean in col_means)
    ss_error = sum(
        (left[i] - row_means[i] - col_means[0] + grand) ** 2
        + (right[i] - row_means[i] - col_means[1] + grand) ** 2
        for i in range(n)
    )
    ms_rows = ss_rows / (n - 1)
    ms_cols = ss_cols / (k - 1)
    ms_error = ss_error / ((n - 1) * (k - 1))
    denominator = ms_rows + (k - 1) * ms_error + k * (ms_cols - ms_error) / n
    if denominator <= 0:
        return None
    return (ms_rows - ms_error) / denominator


def _percentile(values: list[float], quantile: float) -> float:
    """Linear-interpolation percentile over an ascending list."""
    if not values:
        raise ValueError("percentile needs a non-empty list")
    if len(values) == 1:
        return values[0]
    position = (len(values) - 1) * quantile / 100.0
    lower = math.floor(position)
    upper = math.ceil(position)
    if lower == upper:
        return values[lower]
    return values[lower] + (values[upper] - values[lower]) * (position - lower)


def percentile_bootstrap_ci(
    samples: list,
    statistic,
    seed: int = RUBRIC_BOOTSTRAP_SEED,
    resamples: int = BOOTSTRAP_RESAMPLES,
) -> tuple[list[float] | None, int]:
    """Percentile bootstrap 95% CI over workflows; deterministic given seed."""
    if not samples:
        return None, 0
    if resamples < 1:
        raise RubricError("bootstrap resamples must be positive")
    rng = random.Random(seed)
    n = len(samples)
    values: list[float] = []
    for _ in range(resamples):
        draw = [samples[rng.randrange(n)] for _ in range(n)]
        try:
            value = statistic(draw)
        except (ValueError, ZeroDivisionError):
            value = None
        if value is not None and math.isfinite(value):
            values.append(float(value))
    if not values:
        return None, 0
    values.sort()
    return [_percentile(values, 2.5), _percentile(values, 97.5)], len(values)


def _workflow_pairs(ratings: list[dict]) -> list[tuple]:
    """Pair the two rater scores of each complete workflow.

    Returns ``(workflow_key, total_a, total_b, pass_a, pass_b)`` sorted by
    workflow key. Workflows missing either rater are excluded (never imputed).
    """
    grouped: dict[str, dict[str, dict]] = {}
    for rating in ratings:
        key = workflow_key(
            rating["intent_id"], rating["arm"], rating["generator"]
        )
        grouped.setdefault(key, {})[rating["rater"]] = rating
    pairs = []
    for key in sorted(grouped):
        by_rater = grouped[key]
        if len(by_rater) != 2:
            continue
        ordered = [by_rater[rater] for rater in sorted(by_rater)]
        pairs.append((
            key,
            ordered[0]["total"],
            ordered[1]["total"],
            ordered[0]["categorical_pass"],
            ordered[1]["categorical_pass"],
        ))
    return pairs


def compute_reliability(
    ratings: list[dict],
    seed: int = RUBRIC_BOOTSTRAP_SEED,
    resamples: int = BOOTSTRAP_RESAMPLES,
) -> dict:
    """Cohen's kappa and ICC(2,1) with percentile bootstrap CIs."""
    pairs = _workflow_pairs(ratings)
    n = len(pairs)
    reliability = {
        "n_workflows": n,
        "kappa": None,
        "kappa_95ci": None,
        "icc_2_1": None,
        "icc_2_1_95ci": None,
        "floor": {"kappa_min": KAPPA_FLOOR, "icc_min": ICC_FLOOR},
        "floor_met": False,
        "bootstrap": {
            "resamples": resamples,
            "seed": seed,
            "kappa_valid_resamples": 0,
            "icc_valid_resamples": 0,
        },
    }
    if n < 2:
        return reliability
    kappa = cohen_kappa(
        [pair[3] for pair in pairs], [pair[4] for pair in pairs]
    )
    icc = icc_2_1(
        [float(pair[1]) for pair in pairs], [float(pair[2]) for pair in pairs]
    )
    kappa_ci, kappa_valid = percentile_bootstrap_ci(
        pairs,
        lambda draw: cohen_kappa(
            [pair[3] for pair in draw], [pair[4] for pair in draw]
        ),
        seed=seed,
        resamples=resamples,
    )
    icc_ci, icc_valid = percentile_bootstrap_ci(
        pairs,
        lambda draw: icc_2_1(
            [float(pair[1]) for pair in draw],
            [float(pair[2]) for pair in draw],
        ),
        seed=seed,
        resamples=resamples,
    )
    floor_met = (
        (kappa is not None and kappa >= KAPPA_FLOOR)
        or (icc is not None and icc >= ICC_FLOOR)
    )
    reliability.update({
        "kappa": kappa,
        "kappa_95ci": kappa_ci,
        "icc_2_1": icc,
        "icc_2_1_95ci": icc_ci,
        "floor_met": floor_met,
    })
    reliability["bootstrap"]["kappa_valid_resamples"] = kappa_valid
    reliability["bootstrap"]["icc_valid_resamples"] = icc_valid
    return reliability


def wilcoxon_signed_rank(differences: list[float]) -> dict:
    """Two-sided Wilcoxon signed-rank test (normal approximation, tie-corrected).

    Zero differences are discarded (the standard convention). With n < 1 the
    test is undefined and its p-value is null. The approximation is the
    pre-registered exploratory treatment; no exact distribution is claimed.
    """
    nonzero = [float(value) for value in differences if value != 0]
    n = len(nonzero)
    result = {"n_differences": n, "w_plus": None, "p_value": None}
    if n == 0:
        return result
    absolute = [abs(value) for value in nonzero]
    ranks = _average_ranks(absolute)
    w_plus = sum(rank for value, rank in zip(nonzero, ranks) if value > 0)
    mean = n * (n + 1) / 4
    ties = sum(count ** 3 - count for count in Counter(absolute).values())
    variance = n * (n + 1) * (2 * n + 1) / 24 - ties / 48
    p_value = None
    if variance > 0:
        correction = 0.5 if w_plus > mean else (-0.5 if w_plus < mean else 0.0)
        z_score = (w_plus - mean - correction) / math.sqrt(variance)
        p_value = 2 * (1 - _normal_cdf(abs(z_score)))
        p_value = max(0.0, min(1.0, p_value))
    result["w_plus"] = w_plus
    result["p_value"] = p_value
    return result


def _average_ranks(values: list[float]) -> list[float]:
    order = sorted(range(len(values)), key=lambda index: values[index])
    ranks = [0.0] * len(values)
    start = 0
    while start < len(order):
        end = start
        while (
            end + 1 < len(order)
            and values[order[end + 1]] == values[order[start]]
        ):
            end += 1
        average = (start + 1 + end + 1) / 2
        for index in range(start, end + 1):
            ranks[order[index]] = average
        start = end + 1
    return ranks


def _normal_cdf(value: float) -> float:
    return 0.5 * (1 + math.erf(value / math.sqrt(2)))


def _distribution(values: list[float]) -> dict:
    """Descriptive effect-size helper: n, mean, median, Q1, Q3."""
    if not values:
        return {
            "n": 0,
            "mean": None,
            "median": None,
            "q1": None,
            "q3": None,
        }
    ordered = sorted(values)
    return {
        "n": len(ordered),
        "mean": sum(ordered) / len(ordered),
        "median": _percentile(ordered, 50),
        "q1": _percentile(ordered, 25),
        "q3": _percentile(ordered, 75),
    }


def compute_analysis(
    ratings: list[dict],
    seed: int = RUBRIC_BOOTSTRAP_SEED,
    resamples: int = BOOTSTRAP_RESAMPLES,
) -> dict:
    """Descriptive per-arm/per-generator distributions and paired tests.

    One value per complete workflow (the mean of its two rater totals). The
    paired tests use one value per (intent, arm), the mean over that intent's
    ratable generator aliases, so the intent is the matching unit. Everything
    is exploratory.
    """
    pairs = _workflow_pairs(ratings)
    workflow_scores = {
        key: (total_a + total_b) / 2 for key, total_a, total_b, _, _ in pairs
    }
    per_arm = {}
    for arm in ARMS:
        values = [
            value for key, value in workflow_scores.items()
            if split_workflow_key(key)[1] == arm
        ]
        per_arm[arm] = _distribution(values)
    per_generator = {}
    for alias in ALIASES:
        per_generator[alias] = {}
        for arm in ARMS:
            values = [
                value for key, value in workflow_scores.items()
                if split_workflow_key(key)[2] == alias
                and split_workflow_key(key)[1] == arm
            ]
            per_generator[alias][arm] = _distribution(values)
    by_intent_arm: dict[tuple[str, str], list[float]] = {}
    for key, value in workflow_scores.items():
        intent_id, arm, _ = split_workflow_key(key)
        by_intent_arm.setdefault((intent_id, arm), []).append(value)
    intent_arm_mean = {
        key: sum(values) / len(values) for key, values in by_intent_arm.items()
    }
    intent_ids = sorted({key[0] for key in intent_arm_mean})
    paired = {}
    for left_key, right_key in (("A", "B"), ("B", "C"), ("A", "C")):
        left_arm = ARM_BY_KEY[left_key]
        right_arm = ARM_BY_KEY[right_key]
        rows = []
        for intent_id in intent_ids:
            left_value = intent_arm_mean.get((intent_id, left_arm))
            right_value = intent_arm_mean.get((intent_id, right_arm))
            if left_value is None or right_value is None:
                continue
            rows.append({
                "intent_id": intent_id,
                "left": left_value,
                "right": right_value,
                "difference": right_value - left_value,
            })
        differences = [row["difference"] for row in rows]
        median_difference = (
            _percentile(sorted(differences), 50) if differences else None
        )
        median_ci, median_valid = percentile_bootstrap_ci(
            differences,
            lambda draw: _percentile(sorted(draw), 50),
            seed=seed,
            resamples=resamples,
        )
        test = wilcoxon_signed_rank(differences)
        paired[f"{left_key}_vs_{right_key}"] = {
            "left": left_arm,
            "right": right_arm,
            "difference": "right - left",
            "n_pairs": len(rows),
            "median_difference": median_difference,
            "median_difference_95ci": median_ci,
            "median_bootstrap_valid_resamples": median_valid,
            "w_plus": test["w_plus"],
            "p_value": test["p_value"],
            "test": "two-sided Wilcoxon signed-rank (normal approximation)",
            "pairs": rows,
        }
    return {
        "label": "exploratory",
        "analysis_set": {
            "n_complete_workflows": len(pairs),
            "n_intents": len(intent_ids),
        },
        "per_arm": per_arm,
        "per_generator": per_generator,
        "paired": paired,
        "multiplicity": "no adjustment; all comparisons are exploratory",
    }
