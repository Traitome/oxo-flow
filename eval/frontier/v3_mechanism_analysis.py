#!/usr/bin/env python3
"""Post-hoc mechanism diagnosis for the v3 AI-synthesis campaign (issue #1445).

NOT the pre-registered analysis instrument. The frozen estimand remains the
per-provider Arm B vs Arm C exact McNemar in
``eval/frontier/statistical_report.py``; this script only diagnoses WHY cells
failed, from the raw per-cell archive, after the campaign completed.

Why it exists: the harness records an engine-arm generation failure as the
generic ``template exited 1``; the real terminal cause (HTTP 504, provider
rate limit, request-send failure, 900 s harness timeout, or max-round
exhaustion) lives in the cell's ``cli.log``. Counting only the top-level
``results.json`` error strings therefore understates transport failures by an
order of magnitude in v3, where the operator proxy was heavily degraded.

Output (sanitized; no URLs, keys, or absolute paths) contains:

- per-arm cause distributions (success vs infrastructure vs product);
- infrastructure failures per provider and arm, including the Arm B vs Arm C
  balance that the raw pass-rate gap can be confounded by;
- an exploratory, clearly-labelled no-infrastructure paired B-vs-C analysis
  on specified intents (a pair is dropped when either cell is infrastructure);
- generated-only layer-(d) pass rates (conditional on producing a workflow);
- the classifier rules and artifact hashes for reproducibility.

The exploratory analyses never replace the pre-registered primary.

Usage:
    python3 eval/frontier/v3_mechanism_analysis.py \
        --results-dir eval/frontier/results/governed-v3-<stamp> \
        --intents eval/frontier/intents-v3.json \
        --out-json docs/superpowers/audits/data/<stamp>-mechanism.json
"""

from __future__ import annotations

import argparse
import hashlib
import json
import sys
from pathlib import Path

_HERE = Path(__file__).resolve().parent
if str(_HERE) not in sys.path:
    sys.path.insert(0, str(_HERE))

from statistical_report import (  # the frozen test implementations
    exact_two_sided_binomial_p,
    mcnemar_exact,
)

FORMAT = "oxo-flow.v3-mechanism/v1"

ARM_BY_VARIANT = {
    "unconstrained": "arm_a",
    "syntax-only": "arm_b",
    "full-contract": "arm_c",
}

# Infrastructure = the provider/proxy did not deliver a completed model turn.
# rate_limited is the CLI's own "Rate limited by openai."; transport_send is
# "error sending request for url (...)"; transport_other is a bad gateway
# with an empty body; transport_timeout is the harness's 900 s cell timeout.
INFRASTRUCTURE = frozenset({
    "transport_429",
    "transport_504",
    "transport_closed",
    "transport_dns",
    "transport_send",
    "transport_other",
    "transport_timeout",
    "rate_limited",
})

PRODUCT_FAILURES = frozenset({"max_rounds"})


def classify_arm_a(error: object) -> str:
    """Terminal cause for a direct (Arm A) call from its recorded error."""
    text = str(error or "").lower()
    if "429" in text:
        return "transport_429"
    if "remote end closed" in text:
        return "transport_closed"
    if "504" in text:
        return "transport_504"
    if "nodename" in text:
        return "transport_dns"
    if "timed out" in text or "timeout" in text:
        return "transport_timeout"
    if "no toml" in text:
        return "content_no_toml"
    return "other"


def classify_engine(cli_log: str | None, result_error: object) -> str:
    """Terminal cause for an engine-arm cell from its CLI error line.

    The CLI writes one terminal ``Error: ...`` line after its own retries;
    the last such line is the real cause. When the log is absent (the
    harness aborted the cell at its timeout), fall back to the result error.
    """
    if cli_log:
        errors = [
            line.strip()
            for line in cli_log.splitlines()
            if line.strip().startswith("Error:")
        ]
        if errors:
            text = errors[-1].lower()
            if "http 504" in text:
                return "transport_504"
            if "rate limited" in text:
                return "rate_limited"
            if "error sending request" in text:
                return "transport_send"
            if "bad gateway" in text:
                return "transport_other"
            if "max rounds" in text:
                return "max_rounds"
            return "other"
    text = str(result_error or "").lower()
    if "timed out" in text:
        return "transport_timeout"
    if "429" in text:
        return "transport_429"
    if "504" in text:
        return "transport_504"
    if "remote end closed" in text:
        return "transport_closed"
    if "no toml" in text:
        return "content_no_toml"
    return "other"


def layer_d_pass(row: dict) -> bool:
    """Layer (d) = gates ∧ fidelity ∧ method guard ∧ method steps."""
    return all(
        bool(row.get(key))
        for key in (
            "all_gates_pass",
            "fidelity_pass",
            "method_guard_pass",
            "method_steps_pass",
        )
    )


def load_specified_intents(path: Path) -> set[str]:
    payload = json.loads(path.read_text(encoding="utf-8"))
    intents = payload["intents"] if isinstance(payload, dict) else payload
    return {
        row["id"]
        for row in intents
        if not row.get("vague", False)
    }


def load_cells(results_dir: Path) -> list[dict]:
    cells: list[dict] = []
    for cell_dir in sorted(results_dir.iterdir()):
        result_path = cell_dir / "result.json"
        if not result_path.is_file():
            continue
        row = json.loads(result_path.read_text(encoding="utf-8"))
        variant = row.get("variant")
        arm = ARM_BY_VARIANT.get(str(variant))
        if arm is None:
            raise ValueError(f"{cell_dir.name}: unknown variant {variant!r}")
        if arm == "arm_a":
            cause = "ok" if row.get("generated") else classify_arm_a(row.get("error"))
        else:
            log_path = cell_dir / "cli.log"
            log_text = log_path.read_text(errors="replace") if log_path.is_file() else None
            cause = "ok" if row.get("generated") else classify_engine(log_text, row.get("error"))
        cells.append({
            "provider": row.get("requested_model"),
            "arm": arm,
            "intent_id": row.get("intent_id"),
            "seed": row.get("seed"),
            "generated": bool(row.get("generated")),
            "layer_d": layer_d_pass(row),
            "cause": cause,
            "output_tokens": int(row.get("output_tokens") or 0),
        })
    return cells


def summarize(cells: list[dict]) -> dict:
    totals: dict[str, dict] = {}
    for arm in ("arm_a", "arm_b", "arm_c"):
        arm_cells = [cell for cell in cells if cell["arm"] == arm]
        causes: dict[str, int] = {}
        for cell in arm_cells:
            causes[cell["cause"]] = causes.get(cell["cause"], 0) + 1
        totals[arm] = {
            "cells": len(arm_cells),
            "generated": sum(1 for cell in arm_cells if cell["generated"]),
            "causes": dict(sorted(causes.items())),
        }
    return totals


def infrastructure_balance(cells: list[dict]) -> dict:
    balance: dict[str, dict[str, int]] = {}
    for provider in ("DeepSeek", "GLM", "Qwen"):
        entry = {}
        for arm in ("arm_b", "arm_c"):
            entry[arm] = sum(
                1
                for cell in cells
                if cell["provider"] == provider
                and cell["arm"] == arm
                and cell["cause"] in INFRASTRUCTURE
            )
        balance[provider] = entry
    return balance


def exploratory_no_infrastructure(
    cells: list[dict], specified: set[str]
) -> dict:
    """Paired B vs C with every infrastructure cell removed (post-hoc)."""
    index = {
        (cell["provider"], cell["intent_id"], cell["seed"], cell["arm"]): cell
        for cell in cells
    }
    per_provider: dict[str, dict] = {}
    pooled_b = 0
    pooled_c = 0
    pooled_n = 0
    pooled_dropped = 0
    for provider in ("DeepSeek", "GLM", "Qwen"):
        b_only = 0
        c_only = 0
        pairs = 0
        dropped = 0
        for (prov, intent, seed, arm), b_cell in index.items():
            if prov != provider or arm != "arm_b" or intent not in specified:
                continue
            c_cell = index.get((prov, intent, seed, "arm_c"))
            if c_cell is None:
                continue
            if (
                b_cell["cause"] in INFRASTRUCTURE
                or c_cell["cause"] in INFRASTRUCTURE
            ):
                dropped += 1
                continue
            pairs += 1
            # mcnemar_exact(arm1, arm2): b = arm1 fail & arm2 pass,
            # c = arm1 pass & arm2 fail. Passing (B, C) makes b = C-only
            # and c = B-only, matching the instrument's printed convention.
            stats = mcnemar_exact([b_cell["layer_d"]], [c_cell["layer_d"]])
            b_only += stats["c"]
            c_only += stats["b"]
        per_provider[provider] = {
            "pairs": pairs,
            "dropped_infrastructure": dropped,
            "b_only_pass": b_only,
            "c_only_pass": c_only,
        }
        pooled_b += b_only
        pooled_c += c_only
        pooled_n += pairs
        pooled_dropped += dropped
    pooled = {
        "b_only_pass": pooled_b,
        "c_only_pass": pooled_c,
        "exact_p": (
            exact_two_sided_binomial_p(pooled_b, pooled_c)
            if (pooled_b + pooled_c)
            else None
        ),
    }
    return {
        "label": "post-hoc exploratory; NOT the pre-registered primary",
        "per_provider": per_provider,
        "pooled": {
            "pairs": pooled_n,
            "dropped_infrastructure": pooled_dropped,
            **pooled,
        },
    }


def generated_only_layer_d(cells: list[dict]) -> dict:
    table: dict[str, dict] = {}
    for provider in ("DeepSeek", "GLM", "Qwen"):
        entry = {}
        for arm in ("arm_b", "arm_c"):
            generated = [
                cell
                for cell in cells
                if cell["provider"] == provider
                and cell["arm"] == arm
                and cell["generated"]
            ]
            entry[arm] = {
                "generated": len(generated),
                "layer_d_pass": sum(1 for cell in generated if cell["layer_d"]),
            }
        table[provider] = entry
    return table


def artifact_sha256(path: Path) -> str:
    return "sha256:" + hashlib.sha256(path.read_bytes()).hexdigest()


def build_mechanism(results_dir: Path, intents_path: Path) -> dict:
    specified = load_specified_intents(intents_path)
    cells = load_cells(results_dir)
    return {
        "format": FORMAT,
        "campaign": {
            "results_dir": "<campaign-dir>",
            "cells": len(cells),
            "intents_sha256": artifact_sha256(intents_path),
        },
        "classifier": {
            "infrastructure_causes": sorted(INFRASTRUCTURE),
            "product_causes": sorted(PRODUCT_FAILURES),
            "arm_a_source": "result.json error",
            "engine_source": "the last `Error:` line of the cell cli.log, "
                             "falling back to result.json when no log exists",
            "layer_d": "all_gates_pass && fidelity_pass && "
                       "method_guard_pass && method_steps_pass",
        },
        "totals": summarize(cells),
        "infrastructure_by_provider_and_arm": infrastructure_balance(cells),
        "exploratory_no_infrastructure": exploratory_no_infrastructure(
            cells, specified
        ),
        "generated_only_layer_d": generated_only_layer_d(cells),
        "notes": [
            "Post-hoc, exploratory, not the pre-registered instrument.",
            "Engine-arm generation failures are recorded by the harness as "
            "`template exited 1`; this script recovers the real terminal "
            "cause from the per-cell cli.log.",
            "A pair is dropped from the exploratory analysis when either "
            "cell's cause is infrastructure; max-round exhaustion is a "
            "product failure and is retained.",
            "Generated-only pass rates are conditional on a workflow being "
            "produced and are therefore not an ITT estimand.",
        ],
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--results-dir", required=True)
    parser.add_argument("--intents", default="eval/frontier/intents-v3.json")
    parser.add_argument("--out-json", required=True)
    args = parser.parse_args()
    results_dir = Path(args.results_dir)
    intents_path = Path(args.intents)
    if not results_dir.is_dir():
        print(f"error: {results_dir} is not a directory", file=sys.stderr)
        return 2
    if not intents_path.is_file():
        print(f"error: {intents_path} is not a file", file=sys.stderr)
        return 2
    payload = build_mechanism(results_dir, intents_path)
    Path(args.out_json).write_text(
        json.dumps(payload, indent=2, sort_keys=True) + "\n", encoding="utf-8"
    )
    print(json.dumps(payload["totals"], indent=1, sort_keys=True))
    return 0


if __name__ == "__main__":
    sys.exit(main())
