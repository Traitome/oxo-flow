#!/usr/bin/env python3
"""Post-hoc effective-independent-unit sensitivity for #1397 / #1166.

The frozen governed primary endpoint treats the 24 declared artifacts as 24
independent Bernoulli trials. That unit is pre-registered and the governed
decision is unchanged; this script only adds a clearly labeled POST-HOC
sensitivity that recomputes the same all-identical endpoint at coarser,
empirically defensible units:

  * artifact  -- the pre-registered unit (24 artifacts);
  * workflow  -- a workflow is identical only when every primary artifact it
                 declares is identical in both arms (2 workflows);
  * class     -- an artifact class is identical only when every member is
                 identical in both arms (8 classes).

The exact two-sided Clopper-Pearson 95% interval is computed by the SAME
function the governed analysis uses (`clopper_pearson` in
cross-arch-provenance-governed-analyze.py), never a retyped copy.

The output is deterministic (sorted JSON, source hash recorded) so a unit
test can regenerate it from the committed evidence and fail closed on drift.

Usage:
  python3 -I scripts/cross-arch-provenance-governed-sensitivity.py \
      --results docs/superpowers/audits/data/crossarch-1397/crossarch-results.json \
      --out docs/superpowers/audits/data/crossarch-1397/crossarch-sensitivity.json
"""

import argparse
import hashlib
import importlib.util
import json
import sys
from pathlib import Path

SCRIPT_DIR = Path(__file__).resolve().parent
ANALYZE_PATH = SCRIPT_DIR / "cross-arch-provenance-governed-analyze.py"
FORMAT = "oxo-flow.crossarch-governed-sensitivity/v1"
POST_HOC_INTERPRETATION = (
    "Post-hoc descriptive sensitivity only. The governed POSITIVE category is "
    "the pre-registered artifact-level decision and is unchanged. The exact "
    "intervals describe this fixed corpus; they are not population-precision "
    "estimates. At workflow and class units the all-identical exact lower "
    "bounds are below tau_ARCH = 0.80, so the POSITIVE depends on the "
    "pre-registered artifact-level unit."
)


def load_analysis_module():
    spec = importlib.util.spec_from_file_location(
        "crossarch_governed_analyze", ANALYZE_PATH
    )
    if spec is None or spec.loader is None:
        raise SystemExit("cannot load %s" % ANALYZE_PATH)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def sha256_file(path):
    with open(path, "rb") as handle:
        return hashlib.sha256(handle.read()).hexdigest()


def unit_row(unit, n, identical, tau, analyze):
    lower, upper = analyze.clopper_pearson(identical, n)
    category, _, _ = analyze.interval_partition(identical, n, tau)
    return {
        "unit": unit,
        "n": n,
        "identical": identical,
        "proportion": (identical / n) if n else None,
        "ci_lower": lower,
        "ci_upper": upper,
        "tau_arch": tau,
        "interval_category": category,
    }


def compute(results, analyze, source_path=None):
    tau = float(results["interval"]["tau_ARCH"])
    artifacts = results["artifacts"]
    if not artifacts:
        raise SystemExit("results contain no artifacts")
    total = len(artifacts)
    identical = sum(1 for row in artifacts if row["identical"])

    expected_primary = results["primary_endpoint"]
    if total != int(expected_primary["total"]) or identical != int(
        expected_primary["identical"]
    ):
        raise SystemExit(
            "artifact rows (%d/%d identical) disagree with the recorded primary "
            "endpoint (%s/%s)"
            % (
                identical,
                total,
                expected_primary["identical"],
                expected_primary["total"],
            )
        )

    workflows = {}
    for row in artifacts:
        stem = row["artifact"].split("/", 1)[0]
        workflows.setdefault(stem, []).append(bool(row["identical"]))
    workflow_units = sum(1 for values in workflows.values() if all(values))

    classes = results["classes"]
    class_units = sum(
        1
        for row in classes.values()
        if row["total"] == row["identical"]
    )

    return {
        "format": FORMAT,
        "issue": 1397,
        "campaign": 1166,
        "remediation": "epic #1445 L2a",
        "post_hoc": True,
        "frozen_decision_unchanged": True,
        "source_results": (
            str(source_path) if source_path is not None else None
        ),
        "source_results_sha256": (
            sha256_file(source_path) if source_path is not None else None
        ),
        "recorded_decision": {
            "category": results["decision"]["category"],
            "rule_step": results["decision"]["rule_step"],
        },
        "units": {
            "artifact_pre_registered": unit_row(
                "primary artifact (pre-registered)", total, identical, tau, analyze
            ),
            "workflow_post_hoc": unit_row(
                "workflow (all primary artifacts identical)",
                len(workflows),
                workflow_units,
                tau,
                analyze,
            ),
            "class_post_hoc": unit_row(
                "artifact class (all members identical)",
                len(classes),
                class_units,
                tau,
                analyze,
            ),
        },
        "workflow_members": sorted(workflows),
        "interpretation": POST_HOC_INTERPRETATION,
    }


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--results",
        default="docs/superpowers/audits/data/crossarch-1397/crossarch-results.json",
    )
    parser.add_argument(
        "--out",
        default="docs/superpowers/audits/data/crossarch-1397/crossarch-sensitivity.json",
    )
    args = parser.parse_args(argv)

    with open(args.results, encoding="utf-8") as handle:
        results = json.load(handle)
    analyze = load_analysis_module()
    out = compute(results, analyze, source_path=args.results)
    text = json.dumps(out, indent=2, sort_keys=True) + "\n"
    Path(args.out).parent.mkdir(parents=True, exist_ok=True)
    Path(args.out).write_text(text, encoding="utf-8")
    print(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
