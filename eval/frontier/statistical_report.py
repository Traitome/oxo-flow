#!/usr/bin/env python3
"""Paired statistical analysis for oxo-flow benchmark results.

The inferential path fails closed: it requires measured ``results.json`` files
and exactly matched cells for all three arms. A deterministic synthetic fixture
is available only behind ``--synthetic-fixture`` for testing the analysis code;
fixture output is explicitly non-inferential.

Metrics:
1. pass@k estimation (unbiased combinatorial estimator, Chen et al. (HumanEval)).
2. Empirical bootstrap 95% confidence intervals (percentile bootstrap).
3. McNemar's paired test: the exact two-sided binomial test (pre-registered
   primary, #1395) alongside the historical continuity-corrected chi-square.
4. Token expenditure, cache hit ratios, and amortized computational costs.
5. Cumulative success decomposition per arm: (a) gates only, (b) gates +
   named-tool fidelity, (c) gates + fidelity + the narrow wrong-method guard.
   Layer (c) is the primary outcome for intent v2; the decomposition makes
   the judge's certified scope explicit (L3b of #1445). Legacy rows without
   an explicit guard verdict are labeled as judge v1 (layer c = layer b).

Population handling (intent v2 reporting contract):
- The PRIMARY analysis covers specified intents only. The deliberately vague
  intents are reported descriptively (``vague_only``) and included only in
  the clearly labeled ``with_vague_sensitivity``; they never enter the
  primary metrics, tier aggregates, or paired tests.
- ``analyze_arms(..., exclude_vague=False)`` preserves the historical
  all-cells behavior for callers that select their own population
  (``posthoc_analysis.py``).

Comparison Arms (pre-registered matched ablation, plan:109-111):
- Arm A: unconstrained baseline (direct single-shot LLM generation, no compiler feedback).
- Arm B: PipelineGenAgent with TOML/DAG syntax + structural feedback only; BioTypes
  (``TYPE-*``), scientific preflight (``SCI-*``) and deep-check (``D00*``) feedback OFF.
- Arm C: PipelineGenAgent with BioTypes (``TYPE-*``) + scientific_preflight (``SCI-*``)
  + deep_check (``D00*``) feedback ON.

The harness records these as the variants ``unconstrained`` (arm_a), ``syntax-only``
(arm_b) and ``full-contract`` (arm_c); see ``run_eval.py --variants``.

Usage:
  python3 eval/frontier/statistical_report.py --results-dir DIR [--out-json PATH] [--out-md PATH]
  python3 eval/frontier/statistical_report.py --synthetic-fixture  # test-double only
"""

from __future__ import annotations

import argparse
import json
import math
import random
import sys
from dataclasses import asdict, dataclass
from pathlib import Path
from typing import Any, Dict, List, Optional, Tuple


class AnalysisError(ValueError):
    """Raised when an inferential report would be unsupported by the data."""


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


def bootstrap_ci(
    data: List[float],
    rounds: int = 2000,
    alpha: float = 0.05,
    seed: int = 42,
) -> Tuple[float, float, float]:
    """Computes empirical percentile bootstrap confidence interval [lower, upper] and mean."""
    if not data:
        return 0.0, 0.0, 0.0
    n = len(data)
    mean_val = sum(data) / n
    if n == 1:
        return mean_val, mean_val, mean_val

    rng = random.Random(seed)
    boot_means = []
    for _ in range(rounds):
        sample = [rng.choice(data) for _ in range(n)]
        boot_means.append(sum(sample) / n)

    boot_means.sort()
    low_idx = int((alpha / 2.0) * rounds)
    high_idx = int((1.0 - alpha / 2.0) * rounds)
    low_idx = max(0, min(low_idx, rounds - 1))
    high_idx = max(0, min(high_idx, rounds - 1))

    return mean_val, boot_means[low_idx], boot_means[high_idx]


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
    """Computes McNemar's test for paired binary classification with continuity correction.

    Contingency matrix:
      b: arm1=False, arm2=True (discordant in favor of arm2)
      c: arm1=True, arm2=False (discordant in favor of arm1)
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
            "significant": False,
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
        "significant": p_val < 0.05,
    }


def mcnemar_exact(arm1_passes: List[bool], arm2_passes: List[bool]) -> Dict[str, Any]:
    """Exact two-sided McNemar test (binomial sign test, p=0.5).

    The governed campaign pre-registers this exact test (#1395): with few
    discordant pairs the asymptotic chi-square p-value is not trustworthy.
    ``mcnemar_test`` above is retained for continuity with earlier reports.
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
        p_value = 1.0
    else:
        # Two-sided exact p: 2 * P(X <= min(b, c) | n = b + c, p = 0.5),
        # capped at 1 (the doubled tail can exceed it when b == c).
        tail = sum(math.comb(discordant, i)
                   for i in range(min(b, c) + 1)) / (2.0 ** discordant)
        p_value = min(1.0, 2.0 * tail)

    return {
        "a": a,
        "b": b,
        "c": c,
        "d": d,
        "discordant": discordant,
        "p_value_exact": p_value,
    }


def holm_adjust_p_values(comparisons: Dict[str, Dict[str, Any]],
                         p_key: str = "p_value",
                         out_key: str = "p_value_holm",
                         significance_key: str = "significant") -> None:
    """Adds Holm step-down adjusted p-values to a fixed family of tests.

    Mutates each comparison in place with ``out_key`` (monotone step-down
    over the chosen raw p-values) and, when ``significance_key`` is not
    None, judges the adjusted value into that key. The defaults preserve
    the historical chi-square behavior; the exact-test family passes
    ``p_key="p_value_exact"`` and its own output/significance keys.
    """
    m = len(comparisons)
    ordered = sorted(comparisons.items(), key=lambda kv: kv[1][p_key])
    running_max = 0.0
    for rank, (_name, res) in enumerate(ordered):
        adjusted = min(1.0, (m - rank) * res[p_key])
        running_max = max(running_max, adjusted)  # enforce monotonicity
        res[out_key] = round(running_max, 6)
        if significance_key is not None:
            res[significance_key] = res[out_key] < 0.05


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
        }
        arm_a_results.append({**cell, **arm_a, "tokens": tokens_a, "cost": cost_a})
        arm_b_results.append({**cell, **arm_b, "tokens": tokens_b, "cost": cost_b})
        arm_c_results.append({**cell, **arm_c, "tokens": tokens_c, "cost": cost_c})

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


def load_benchmark_results(results_dir: Path) -> Dict[str, Any]:
    """Load real benchmark results produced by run_eval.py.

    Reads every ``results.json`` under *results_dir* (one per campaign
    stamp) and maps each run's ``variant`` to an arm:

    - ``unconstrained`` -> arm_a  (unconstrained baseline, plan:109-111)
    - ``syntax-only``   -> arm_b  (syntax/structural feedback only)
    - ``full-contract`` -> arm_c  (BioTypes + scientific preflight + deep-check)

    Runs whose variant is not recognised **fail loudly** (``AnalysisError``):
    a silently skipped variant would starve an arm and let the analysis run on
    a mislabelled set (issue #1315 - ``--profile full`` once masqueraded as
    arm_c while recording the cli variant).
    """
    # variant -> (arm_key, arm_label)
    VARIANT_MAP = {
        "unconstrained": "arm_a",
        "syntax-only": "arm_b",
        "full-contract": "arm_c",
    }

    results_files = sorted(results_dir.rglob("results.json"))
    if not results_files:
        raise FileNotFoundError(
            f"No results.json files found under {results_dir}. "
            "Run eval/frontier/run_eval.py first or pass --results-dir."
        )

    dataset: Dict[str, Any] = {
        "arm_a": [],
        "arm_b": [],
        "arm_c": [],
        "evidence_mode": "measured_results",
        "inferential": True,
        "source_files": [str(path) for path in results_files],
    }

    for rfile in results_files:
        payload = json.loads(rfile.read_text())
        for run in payload.get("runs", []):
            variant = run.get("variant", "")
            arm = VARIANT_MAP.get(variant)
            if arm is None:
                raise AnalysisError(
                    f"unknown variant {variant!r} in {rfile}; "
                    f"expected one of {sorted(VARIANT_MAP)}"
                )
            tokens = run.get("input_tokens", 0) + run.get("output_tokens", 0)
            dataset[arm].append({
                "intent_id": run.get("intent_id"),
                "seed": run.get("seed"),
                "model": run.get("model"),
                "pass": bool(run.get("success", False)),
                # Cumulative judge layers. `gates_pass`/`fidelity_pass`
                # are recorded by every harness version that produced the
                # committed results; `method_guard_pass` exists only from
                # intent v2 onward. A row without it was judged under the
                # historical gates+fidelity judge (v1), where no guard
                # applied — never silently treat that absence as a failure.
                "gates_pass": bool(run.get("all_gates_pass", False)),
                "fidelity_pass": bool(run.get("fidelity_pass", False)),
                "method_guard_pass": bool(run.get("method_guard_pass", True)),
                "method_guard_reported": "method_guard_pass" in run,
                "method_forbidden": list(run.get("method_forbidden") or []),
                "vague": bool(run.get("vague", False)),
                "tokens": tokens,
                "cost": run.get("est_cost_usd", 0.0),
            })

    return dataset


def _pair_key(row: Dict[str, Any]) -> Tuple[str, str, int]:
    model = row.get("model")
    intent_id = row.get("intent_id")
    seed = row.get("seed")
    if not isinstance(model, str) or not model:
        raise AnalysisError(f"row is missing model identity: {row}")
    if not isinstance(intent_id, str) or not intent_id:
        raise AnalysisError(f"row is missing intent_id: {row}")
    if not isinstance(seed, int):
        raise AnalysisError(f"row is missing integer seed: {row}")
    return model, intent_id, seed


def validate_paired_dataset(dataset: Dict[str, Any]) -> List[Tuple[str, str, int]]:
    """Require identical, unique ``(model, intent, seed)`` cells in every arm."""
    expected: Optional[set[Tuple[str, str, int]]] = None
    for arm in ("arm_a", "arm_b", "arm_c"):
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


ARMS = ("arm_a", "arm_b", "arm_c")


def _filter_dataset(dataset: Dict[str, Any], *, vague: bool) -> Dict[str, Any]:
    """Return a dataset copy carrying only specified (or only vague) rows."""
    filtered: Dict[str, Any] = {
        "evidence_mode": dataset["evidence_mode"],
        "inferential": dataset["inferential"],
        "source_files": dataset.get("source_files", []),
        "interpretation": dataset.get("interpretation"),
    }
    for arm in ARMS:
        filtered[arm] = [
            row for row in dataset[arm]
            if bool(row.get("vague", False)) is vague
        ]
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
}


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


def success_decomposition(rows: List[Dict[str, Any]]) -> Dict[str, Any]:
    """Per-arm success under the cumulative judge layers (L3b of #1445).

    The three layers are nested: (b) includes (a), and (c) includes (b).
    Layer (c) is the primary success outcome for intent v2. The
    ``method_guard_blocked`` count isolates cells that reach layer (b) but
    fail only the guard — the cases the guard is meant to catch and the
    only difference between the v1 and v2 judges. ``method_guard_reported``
    states how many rows carry an explicit guard verdict, so a report over
    legacy rows can say "no guard applied" rather than implying one was.
    """
    total = len(rows)
    gates = sum(_row_gates_pass(row) for row in rows)
    fidelity = sum(_row_gates_fidelity_pass(row) for row in rows)
    guard = sum(_row_method_guard_layer(row) for row in rows)
    blocked = sum(
        _row_gates_fidelity_pass(row) and not bool(row.get("method_guard_pass", True))
        for row in rows
    )

    def layer(pass_count: int) -> Dict[str, Any]:
        return {
            "pass_count": pass_count,
            "total_samples": total,
            "pass_rate": round(pass_count / total, 4) if total else None,
        }

    return {
        "layers": {
            "gates_only": layer(gates),
            "gates_fidelity": layer(fidelity),
            "gates_fidelity_method_guard": layer(guard),
        },
        "method_guard_blocked": blocked,
        "method_guard_reported": sum(
            1 for row in rows if row.get("method_guard_reported", False)
        ),
        "forbidden_tools": sorted({
            tool for row in rows for tool in row.get("method_forbidden", [])
        }),
    }


def _population_report(dataset: Dict[str, Any],
                       bootstrap_rounds: int) -> Dict[str, Any]:
    """Full paired analysis over one explicitly selected population."""
    pair_keys = validate_paired_dataset(dataset)
    arm_names = {
        "arm_a": "Arm A (Unconstrained Baseline)",
        "arm_b": "Arm B (Syntax + Structural Feedback Only)",
        "arm_c": "Arm C (BioTypes + Scientific Preflight + Deep-Check)",
    }

    metrics = {}
    for arm in ARMS:
        data = dataset[arm]
        passes = [1.0 if x["pass"] else 0.0 for x in data]
        tokens = [float(x["tokens"]) for x in data]
        costs = [float(x["cost"]) for x in data]

        _p_mean, p_low, p_high = bootstrap_ci(passes, rounds=bootstrap_rounds)
        t_mean, t_low, t_high = bootstrap_ci(tokens, rounds=bootstrap_rounds)
        c_mean, c_low, c_high = bootstrap_ci(costs, rounds=bootstrap_rounds)

        pass_count = sum(1 for x in data if x["pass"])
        total = len(data)

        metrics[arm] = {
            "name": arm_names[arm],
            "total_samples": total,
            "pass_count": pass_count,
            "pass_rate": round(pass_count / total, 4),
            "pass_at_1": round(pass_at_k(total, pass_count, 1), 4),
            "pass_rate_95_ci": [round(p_low, 4), round(p_high, 4)],
            "mean_tokens": round(t_mean, 1),
            "tokens_95_ci": [round(t_low, 1), round(t_high, 1)],
            "mean_cost_usd": round(c_mean, 5),
            "cost_95_ci": [round(c_low, 5), round(c_high, 5)],
            "success_decomposition": success_decomposition(data),
        }

    guardian_cells = sum(
        metrics[arm]["success_decomposition"]["method_guard_reported"]
        for arm in ARMS
    )
    judge = {
        "layers": list(JUDGE_LAYER_DESCRIPTIONS),
        "descriptions": JUDGE_LAYER_DESCRIPTIONS,
        "primary_layer": "gates_fidelity_method_guard",
        "method_guard_reported_cells": guardian_cells,
        "method_guard_unreported_cells": len(pair_keys) * len(ARMS) - guardian_cells,
    }

    # Statistical hypothesis comparisons
    by_key = {
        arm: {_pair_key(row): row for row in dataset[arm]}
        for arm in ARMS
    }
    passes_a = [by_key["arm_a"][key]["pass"] for key in pair_keys]
    passes_b = [by_key["arm_b"][key]["pass"] for key in pair_keys]
    passes_c = [by_key["arm_c"][key]["pass"] for key in pair_keys]

    comparisons = {
        "arm_b_vs_arm_a": mcnemar_test(passes_a, passes_b),
        "arm_c_vs_arm_b": mcnemar_test(passes_b, passes_c),
        "arm_c_vs_arm_a": mcnemar_test(passes_a, passes_c),
    }

    # Exact McNemar is the pre-registered primary (#1395): the discordant
    # count is small, so the asymptotic approximation is not trustworthy.
    # Both are reported; only the exact family drives the significance column.
    exact_passes = {
        "arm_b_vs_arm_a": (passes_a, passes_b),
        "arm_c_vs_arm_b": (passes_b, passes_c),
        "arm_c_vs_arm_a": (passes_a, passes_c),
    }
    for name, (first, second) in exact_passes.items():
        exact = mcnemar_exact(first, second)
        comparisons[name]["p_value_exact"] = exact["p_value_exact"]
        comparisons[name]["discordant"] = exact["discordant"]

    # Holm step-down correction over the fixed 3-contrast family: three
    # correlated McNemar tests at alpha=0.05 inflate the family-wise error
    # rate up to ~3x without it. Raw p-values are kept alongside.
    holm_adjust_p_values(comparisons)
    holm_adjust_p_values(comparisons, p_key="p_value_exact",
                         out_key="p_value_holm_exact",
                         significance_key="significant_exact")

    return {
        "evidence_mode": dataset["evidence_mode"],
        "inferential": bool(dataset["inferential"]),
        "source_files": dataset.get("source_files", []),
        "paired_cells": len(pair_keys),
        "interpretation": dataset.get("interpretation"),
        "judge": judge,
        "metrics": metrics,
        "comparisons": comparisons,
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
                "pass_count": sum(1 for row in rows if row["pass"]),
                "pass_rate": round(
                    sum(1 for row in rows if row["pass"]) / len(rows), 4
                ) if rows else None,
            }
            for arm, rows in rows_by_arm.items()
        },
    }


def analyze_arms(dataset: Dict[str, Any], bootstrap_rounds: int = 2000,
                 exclude_vague: bool = True) -> Dict[str, Any]:
    """Performs full statistical evaluation across arms.

    By default the primary analysis covers **specified intents only**:
    the three deliberately vague intents are excluded from every metric,
    tier aggregate, and paired test, matching the reporting contract the
    README states. They are reported descriptively in ``vague_only`` and
    included only in the clearly labeled ``with_vague_sensitivity``.

    ``exclude_vague=False`` preserves the historical behavior for callers
    that select their own population explicitly (``posthoc_analysis.py``,
    whose ``vague3`` subset would otherwise be empty).
    """
    full_pair_keys = validate_paired_dataset(dataset)

    if exclude_vague:
        primary = _filter_dataset(dataset, vague=False)
        vague = _filter_dataset(dataset, vague=True)
        if any(primary[arm] for arm in ARMS):
            report = _population_report(primary, bootstrap_rounds)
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
            sensitivity = _population_report(dataset, bootstrap_rounds)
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
        report = _population_report(dataset, bootstrap_rounds)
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
    return report


def intent_level_sensitivity(dataset: Dict[str, Any]) -> Dict[str, Any]:
    """Seed-clustered sensitivity analysis at the intent level.

    The cell-level McNemar treats ``(intent, seed)`` cells as exchangeable,
    which understates variance when seeds of the same intent are correlated.
    This collapses each intent to one binary outcome under three fixed rules
    and repeats the exact test with N = number of intents:

    - ``all``      — passed in every seed (stringent)
    - ``any``      — passed in at least one seed (lenient)
    - ``majority`` — passed in more than half of the seeds

    Descriptive sensitivity only; the cell-level exact test remains the
    pre-registered primary.
    """
    grouped: Dict[Tuple[str, str], Dict[str, List[bool]]] = {}
    for arm in ("arm_a", "arm_b", "arm_c"):
        for row in dataset[arm]:
            grouped.setdefault((row["model"], row["intent_id"]), {}) \
                .setdefault(arm, []).append(bool(row["pass"]))

    rules = {
        "all": all,
        "any": any,
        "majority": lambda outcomes: sum(outcomes) * 2 > len(outcomes),
    }
    out: Dict[str, Any] = {}
    for rule_name, rule in rules.items():
        arm_passes = {arm: [] for arm in ("arm_a", "arm_b", "arm_c")}
        for key in sorted(grouped):
            for arm in arm_passes:
                arm_passes[arm].append(bool(rule(grouped[key][arm])))
        out[rule_name] = {
            "arm_b_vs_arm_a": mcnemar_exact(arm_passes["arm_a"], arm_passes["arm_b"]),
            "arm_c_vs_arm_b": mcnemar_exact(arm_passes["arm_b"], arm_passes["arm_c"]),
            "arm_c_vs_arm_a": mcnemar_exact(arm_passes["arm_a"], arm_passes["arm_c"]),
        }
    return out


def _arm_table(md: List[str], metrics: Dict[str, Any]) -> None:
    md.extend([
        "| Arm | Description | Total Samples | Pass@1 | 95% Bootstrap CI | Mean Tokens | Mean Cost ($) |",
        "| :--- | :--- | :---: | :---: | :---: | :---: | :---: |",
    ])
    for arm_id in ARMS:
        info = metrics[arm_id]
        ci = f"[{info['pass_rate_95_ci'][0]:.3f}, {info['pass_rate_95_ci'][1]:.3f}]"
        md.append(
            f"| **{arm_id.upper()}** | {info['name']} | {info['total_samples']} | "
            f"**{info['pass_at_1']*100:.1f}%** | {ci} | "
            f"{info['mean_tokens']:.0f} | ${info['mean_cost_usd']:.4f} |"
        )


def _decomposition_table(md: List[str], metrics: Dict[str, Any],
                         judge: Dict[str, Any]) -> None:
    """Cumulative judge-layer table; layer (c) is the primary outcome."""
    md.extend([
        "| Arm | (a) gates only | (b) gates + fidelity | (c) gates + fidelity + method guard | Guard-only blocks |",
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
        md.append(
            f"| **{arm_id.upper()}** | {cell(layers, 'gates_only')} | "
            f"{cell(layers, 'gates_fidelity')} | "
            f"{cell(layers, 'gates_fidelity_method_guard')} | "
            f"{decomposition.get('method_guard_blocked', 0)} |"
        )

    md.extend([
        "",
        "The layers are cumulative: (b) includes (a), (c) includes (b). "
        "Layer (c) is the primary success outcome. `Guard-only blocks` counts "
        "cells that reach layer (b) but name a declared forbidden method — "
        "the only cells the v2 method guard can change relative to the "
        "historical v1 judge.",
    ])
    if judge.get("method_guard_reported_cells", 0) == 0:
        md.extend([
            "",
            "> No cell carries an explicit method-guard verdict (legacy "
            "judge v1 data: gates + fidelity); layer (c) equals layer (b).",
        ])


def _paired_table(md: List[str], comparisons: Dict[str, Any]) -> None:
    md.extend([
        "| Contrast | Discordant (b/c) | Exact two-tailed $p$ | Holm exact $p$ | $\\chi^2$ (df=1) | $\\chi^2$ $p$ | Holm $\\chi^2$ $p$ | Significant (exact Holm, $\\alpha=0.05$) |",
        "| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: |",
    ])
    for pair, res in comparisons.items():
        label = pair.replace("_", " ").upper()
        p_str = f"{res['p_value']:.4e}" if res["p_value"] < 0.001 else f"{res['p_value']:.4f}"
        holm_str = (
            f"{res['p_value_holm']:.4e}"
            if res["p_value_holm"] < 0.001 else f"{res['p_value_holm']:.4f}"
        )
        exact = res["p_value_exact"]
        exact_str = f"{exact:.4e}" if exact < 0.001 else f"{exact:.4f}"
        exact_holm = res["p_value_holm_exact"]
        exact_holm_str = (
            f"{exact_holm:.4e}" if exact_holm < 0.001 else f"{exact_holm:.4f}"
        )
        sig_str = "**YES** (exact Holm p < 0.05)" if res["significant_exact"] else "NO"
        md.append(
            f"| **{label}** | {res['b']} / {res['c']} | {exact_str} | "
            f"{exact_holm_str} | {res['chi2']} | {p_str} | {holm_str} | {sig_str} |"
        )


def render_markdown_report(report: Dict[str, Any]) -> str:
    """Render a report whose evidence status is unambiguous."""
    metrics = report.get("metrics") or {}
    comparisons = report.get("comparisons") or {}
    synthetic = report["evidence_mode"] == "synthetic_fixture"
    primary = report.get("primary_population") or {}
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

    population_label = primary.get("description", "population")
    heading(f"Primary analysis: arms & pass@1 ({population_label})")
    if metrics:
        _arm_table(md, metrics)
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
    heading("Primary paired hypothesis testing")
    if comparisons:
        md.extend([
            "McNemar's test is applied only after exact cell matching across all arms.",
            "The exact two-sided test is the pre-registered primary (#1395); with few",
            "discordant pairs the asymptotic chi-square is not trustworthy and is kept",
            "only for continuity. The significance column judges the Holm step-down",
            "adjusted EXACT p-value over the 3-contrast family (raw values shown",
            "alongside) so the family-wise error rate stays at alpha=0.05.",
            "",
        ])
        _paired_table(md, comparisons)
    else:
        md.append("> No primary paired test is available.")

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
        _paired_table(md, sensitivity["comparisons"])

    intent_sensitivity = report.get("intent_level_sensitivity") or {}
    if intent_sensitivity:
        md.append("")
        heading("Intent-level sensitivity (seed-clustered; primary population)")
        md.extend([
            "Descriptive sensitivity only: each intent is collapsed to one binary",
            "outcome across its seeds and the exact test is repeated with N = number",
            "of intents. `all` = passed every seed, `any` = passed at least one,",
            "`majority` = passed more than half. The cell-level exact test above",
            "remains the pre-registered primary.",
            "",
            "| Rule | A vs B (b/c, exact p) | B vs C (b/c, exact p) | A vs C (b/c, exact p) |",
            "| :--- | :---: | :---: | :---: |",
        ])
        for rule_name, comps in intent_sensitivity.items():
            cells = []
            for pair in ("arm_b_vs_arm_a", "arm_c_vs_arm_b", "arm_c_vs_arm_a"):
                res = comps[pair]
                p = res["p_value_exact"]
                p_str = f"{p:.4e}" if p < 0.001 else f"{p:.4f}"
                cells.append(f"{res['b']}/{res['c']}, {p_str}")
            md.append(f"| {rule_name} | " + " | ".join(cells) + " |")

    md.append("")
    heading("Interpretation")
    if synthetic:
        md.append("- Fixture-only output; no scientific conclusion is supported.")
    else:
        md.extend([
            "- Results are descriptive for the matched cells listed in the source files.",
            "- Significance does not establish generalization beyond the sampled intents, models, seeds, and execution environment.",
            "- Repair capability must be reported separately from static detection.",
            "- Success layer (c) certifies gate-passing structure, named-tool "
            "presence, and absence of declared wrong methods. It does not "
            "certify scientific, methodological, or execution correctness.",
        ])

    return "\n".join(md)


def main() -> None:
    parser = argparse.ArgumentParser(description="Statistical evaluation & hypothesis testing harness")
    parser.add_argument("--results-dir", default=None, help="Directory containing eval results")
    parser.add_argument("--out-json", default=None, help="Path to export JSON statistical report")
    parser.add_argument("--out-md", default=None, help="Path to export Markdown publication report")
    parser.add_argument("--bootstrap-rounds", type=int, default=2000, help="Number of bootstrap resamples")
    parser.add_argument(
        "--synthetic-fixture",
        action="store_true",
        help="Use deterministic fake data to test this script; never inferential",
    )
    args = parser.parse_args()

    if bool(args.results_dir) == args.synthetic_fixture:
        parser.error("choose exactly one of --results-dir or --synthetic-fixture")

    try:
        if args.results_dir:
            dataset = load_benchmark_results(Path(args.results_dir))
            print(f"Loaded measured benchmark results from: {args.results_dir}")
        else:
            dataset = generate_synthetic_benchmark_dataset(n_intents=36)
            print("WARNING: synthetic fixture mode is non-inferential")
        report = analyze_arms(dataset, bootstrap_rounds=args.bootstrap_rounds)
    except (AnalysisError, FileNotFoundError) as exc:
        print(f"error: {exc}", file=sys.stderr)
        raise SystemExit(2) from exc

    print("=" * 80)
    print(
        "oxo-flow Synthetic Fixture (NON-INFERENTIAL)"
        if report["evidence_mode"] == "synthetic_fixture"
        else "oxo-flow Paired Statistical Benchmark Report"
    )
    print("=" * 80)
    population = report.get("primary_population") or {}
    print(f"Primary population: {population.get('description', 'unspecified')} "
          f"({report.get('paired_cells', 0)} paired cells/arm)")
    if not report["metrics"]:
        print(f"  primary unavailable: {report.get('primary_unavailable', '—')}")
    for arm_id, info in report["metrics"].items():
        ci = info["pass_rate_95_ci"]
        print(
            f"{info['name']:<35} | Pass@1: {info['pass_at_1']*100:5.1f}% "
            f"(95% CI: [{ci[0]*100:.1f}%, {ci[1]*100:.1f}%]) "
            f"| Tokens: {info['mean_tokens']:6.0f} | Cost: ${info['mean_cost_usd']:.4f}"
        )

    if report["metrics"]:
        print("-" * 80)
        print("Success decomposition (cumulative judge layers; (c) is primary):")
        for arm_id, info in report["metrics"].items():
            decomposition = info.get("success_decomposition") or {}
            layers = decomposition.get("layers") or {}

            def layer_text(key: str) -> str:
                layer = layers.get(key) or {}
                return f"{layer.get('pass_count', 0)}/{layer.get('total_samples', 0)}"

            print(
                f"  {arm_id:<8}: (a) gates {layer_text('gates_only')} | "
                f"(b) gates+fidelity {layer_text('gates_fidelity')} | "
                f"(c) gates+fidelity+guard "
                f"{layer_text('gates_fidelity_method_guard')} | "
                f"guard-only blocks {decomposition.get('method_guard_blocked', 0)}"
            )
        judge = report.get("judge") or {}
        if judge.get("method_guard_reported_cells", 0) == 0:
            print("  note: legacy rows carry no method-guard verdict "
                  "(judge v1); layer (c) equals layer (b)")

    print("-" * 80)
    print("Paired McNemar Hypothesis Tests (primary):")
    for pair, res in report["comparisons"].items():
        sig = "SIGNIFICANT" if res["significant"] else "NOT SIGNIFICANT"
        p_val = res["p_value"]
        print(f"  {pair:<18}: chi2={res['chi2']:<6.2f} p={p_val:<10.4e} OR={res['odds_ratio']} ({sig})")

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
    print("=" * 80)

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
