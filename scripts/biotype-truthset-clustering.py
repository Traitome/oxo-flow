#!/usr/bin/env python3
"""Post-hoc clustering / effective-independent-unit sensitivity for #1163.

The frozen governed primary endpoint treats the 83 expected-reject cases as
83 independent Bernoulli trials. That unit is pre-registered and the governed
POSITIVE decision is unchanged; this script adds a clearly labeled POST-HOC
sensitivity that recomputes the zero-false-accept endpoint at coarser units:

  * case        -- the pre-registered unit (83 expected-reject cases);
  * format-set  -- a deliberately conservative cluster: the blocking TYPE
                   code plus the unordered set of declared BioFormat tokens
                   in the case file and its `[[include]]` modules. Direction,
                   value pair, and construct class are collapsed, so cases
                   that differ only on those dimensions share a unit;
  * blocking code -- the coarsest defensible cluster (TYPE-001..TYPE-007).

The exact two-sided Clopper-Pearson 95% interval is computed by the SAME
function the sealed governed analysis uses (`clopper_pearson` in
biotype-truthset-governed-analysis.py), never a retyped copy.

A cluster counts as a false accept when any member case false-accepted. The
output is deterministic (sorted JSON, source hash recorded) so a unit test
can regenerate it from the committed evidence and fail closed on drift.

Usage:
  python3 -I scripts/biotype-truthset-clustering.py \
      --results docs/superpowers/audits/data/biotype-truthset-governed-results.json \
      --out docs/superpowers/audits/data/biotype-truthset-governed-clustering.json
"""

import argparse
import hashlib
import importlib.util
import json
import sys
import tomllib
from pathlib import Path

SCRIPT_DIR = Path(__file__).resolve().parent
REPO_ROOT = SCRIPT_DIR.parent
ANALYZE_PATH = SCRIPT_DIR / "biotype-truthset-governed-analysis.py"
FORMAT = "oxo-flow.biotype-truthset-governed-clustering/v1"
TAU_FA = 0.05
N_MIN = 73
POST_HOC_INTERPRETATION = (
    "Post-hoc descriptive sensitivity only. The governed POSITIVE category is "
    "the pre-registered case-level decision and is unchanged. A cluster is a "
    "false accept when any member case false-accepted. At format-set and "
    "blocking-code units the zero-false-accept exact 95% upper bound is above "
    "tau_FA = 0.05 (and the unit count is below the frozen N_min = 73), so the "
    "POSITIVE depends on the pre-registered case-level unit and on direction, "
    "value pair, and construct class counting as distinct evidence."
)


def load_analysis_module():
    spec = importlib.util.spec_from_file_location(
        "biotype_governed_analyze", ANALYZE_PATH
    )
    if spec is None or spec.loader is None:
        raise SystemExit("cannot load %s" % ANALYZE_PATH)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def sha256_file(path):
    with open(path, "rb") as handle:
        return hashlib.sha256(handle.read()).hexdigest()


def format_tokens(types_table):
    """Declared BioFormat tokens in one `[rules.types]` table.

    Attribute suffixes are dropped (`BAM[sort_order=coordinate]` -> `BAM`),
    which is the deliberate coarsening of the format-set clustering.
    """
    tokens = []
    for channel in ("inputs", "outputs"):
        value = types_table.get(channel)
        if value is None:
            continue
        values = [value] if isinstance(value, str) else list(value.values())
        for spec in values:
            if isinstance(spec, str):
                tokens.append(spec.split("[", 1)[0].strip())
    return tokens


def read_case_formats(path, seen):
    """All BioFormat tokens declared by a case and its include modules."""
    resolved = Path(path).resolve()
    if resolved in seen:
        raise SystemExit("include cycle at %s" % path)
    seen = seen | {resolved}
    try:
        with open(resolved, "rb") as handle:
            data = tomllib.load(handle)
    except (OSError, tomllib.TOMLDecodeError) as exc:
        raise SystemExit("cannot parse case %s: %s" % (path, exc))
    tokens = []
    for rule in data.get("rules", []):
        types_table = rule.get("types")
        if types_table:
            tokens.extend(format_tokens(types_table))
    for include in data.get("include", []):
        include_path = include.get("path") if isinstance(include, dict) else include
        if not include_path:
            raise SystemExit("include without a path in %s" % path)
        tokens.extend(
            read_case_formats(resolved.parent / include_path, seen)
        )
    if not tokens:
        raise SystemExit("case %s declares no BioFormat token" % path)
    return tokens


def unit_row(unit, n, false_accepts, analyze):
    lower, upper = analyze.clopper_pearson(false_accepts, n)
    if upper <= TAU_FA:
        category = "POSITIVE"
    elif lower > TAU_FA:
        category = "NEGATIVE"
    else:
        category = "INCONCLUSIVE"
    return {
        "unit": unit,
        "n": n,
        "false_accepts": false_accepts,
        "proportion": (false_accepts / n) if n else None,
        "ci_lower": lower,
        "ci_upper": upper,
        "tau_fa": TAU_FA,
        "interval_category": category,
        "below_frozen_n_min": n < N_MIN,
    }


def compute(results, analyze, repo_root, source_path=None):
    cases = results["cases"]
    if len(cases) != int(results["cases_total"]):
        raise SystemExit(
            "cases_total=%s but %d case rows are present"
            % (results["cases_total"], len(cases))
        )
    rejects = [case for case in cases if case["expected"] == "reject"]
    primary = results["primary"]
    case_fa = sum(1 for case in rejects if case["actual"] == "accept")
    if len(rejects) != int(primary["denominator"]) or case_fa != int(
        primary["false_accepts"]
    ):
        raise SystemExit(
            "case rows (%d reject, %d false accept) disagree with the recorded "
            "primary endpoint (%s reject, %s false accept)"
            % (
                len(rejects),
                case_fa,
                primary["denominator"],
                primary["false_accepts"],
            )
        )

    per_code = {}
    code_fa = {}
    format_clusters = {}
    for case in rejects:
        codes = tuple(case["expected_codes"])
        is_fa = case["actual"] == "accept"
        for code in codes:
            per_code[code] = per_code.get(code, 0) + 1
            code_fa[code] = code_fa.get(code, False) or is_fa
        case_path = Path(case["case"])
        if not case_path.is_absolute():
            case_path = repo_root / case_path
        formats = tuple(sorted(set(read_case_formats(case_path, frozenset()))))
        key = (codes, formats)
        cluster = format_clusters.setdefault(
            key, {"cases": 0, "false_accepts": 0, "formats": formats}
        )
        cluster["cases"] += 1
        cluster["false_accepts"] += 1 if is_fa else 0

    code_keys = sorted(per_code)
    code_units = len(code_keys)
    code_units_fa = sum(1 for code in code_keys if code_fa[code])

    format_units = len(format_clusters)
    format_units_fa = sum(
        1 for cluster in format_clusters.values() if cluster["false_accepts"]
    )

    largest_code = max(per_code, key=lambda code: (per_code[code], code))
    return {
        "format": FORMAT,
        "issue": 1396,
        "campaign": 1163,
        "remediation": "epic #1445 L2a",
        "post_hoc": True,
        "frozen_decision_unchanged": True,
        "source_results": str(source_path) if source_path is not None else None,
        "source_results_sha256": (
            sha256_file(source_path) if source_path is not None else None
        ),
        "recorded_primary": {
            "denominator": int(primary["denominator"]),
            "false_accepts": int(primary["false_accepts"]),
        },
        "clusters": {
            "per_blocking_code": [
                {
                    "code": code,
                    "cases": per_code[code],
                    "share_of_reject_cases": per_code[code] / len(rejects),
                    "false_accept_cases": sum(
                        1
                        for case in rejects
                        if code in case["expected_codes"]
                        and case["actual"] == "accept"
                    ),
                }
                for code in code_keys
            ],
            "largest": {
                "code": largest_code,
                "cases": per_code[largest_code],
                "share_of_reject_cases": per_code[largest_code] / len(rejects),
            },
            "format_set_clusters": format_units,
        },
        "units": {
            "case_pre_registered": unit_row(
                "expected-reject case (pre-registered)", len(rejects), case_fa, analyze
            ),
            "format_set_post_hoc": unit_row(
                "blocking code x unordered declared format set",
                format_units,
                format_units_fa,
                analyze,
            ),
            "blocking_code_post_hoc": unit_row(
                "blocking TYPE code", code_units, code_units_fa, analyze
            ),
        },
        "interpretation": POST_HOC_INTERPRETATION,
    }


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--results",
        default="docs/superpowers/audits/data/biotype-truthset-governed-results.json",
    )
    parser.add_argument(
        "--out",
        default="docs/superpowers/audits/data/biotype-truthset-governed-clustering.json",
    )
    parser.add_argument("--repo-root", default=str(REPO_ROOT))
    args = parser.parse_args(argv)

    with open(args.results, encoding="utf-8") as handle:
        results = json.load(handle)
    analyze = load_analysis_module()
    out = compute(results, analyze, Path(args.repo_root), source_path=args.results)
    text = json.dumps(out, indent=2, sort_keys=True) + "\n"
    Path(args.out).parent.mkdir(parents=True, exist_ok=True)
    Path(args.out).write_text(text, encoding="utf-8")
    print(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
