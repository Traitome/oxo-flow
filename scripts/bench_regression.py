#!/usr/bin/env python3
"""bench_regression.py - apply the criterion regression policy.

Criterion reports a comparison when it runs with `--baseline`, but it exits 0
even when the comparison says "Performance has regressed". This script is the
enforcement layer: it reads the saved `estimates.json` for a named baseline
and a named candidate from one or two criterion output trees, compares the
mean point estimates, and fails when a benchmark regresses by more than the
threshold in `scripts/bench-noise-policy.json`.

Policy (see that file; validated here, fail-closed):

  * `default_threshold_pct` - percentage regression on the criterion mean
    point estimate that counts as a failure.
  * `overrides[]` - `{prefix, threshold_pct, reason}`; the longest matching
    benchmark-ID prefix wins. Every override must carry a reason.
  * `ignore[]` - `{id_prefix, reason}`; matching benchmarks are reported but
    never fail the run. Use only for a benchmark that cannot be measured
    reliably on the gate's machines.

The comparison is only valid on the same host/toolchain. When both result
trees carry a `bench-env.json` (written by scripts/bench_env.py) with
different fingerprints, the script refuses to gate (exit 3) unless
`--allow-env-mismatch` is passed, in which case it reports without gating.
This is the honest behavior for a downloaded baseline artifact from a
different GitHub runner instance.

Usage:
    python3 scripts/bench_regression.py \
        --baseline-root target/criterion --baseline-label baseline \
        --candidate-root target/criterion --candidate-label candidate \
        --policy scripts/bench-noise-policy.json [--json report.json]

Exit: 0 = pass, report-only with a matching identity, or explicitly ungated;
      1 = regression; 2 = unusable input or policy; 3 = environment mismatch
      (not gated). `--report-only` suppresses only the regression failure;
      `--allow-env-mismatch` is what makes a mismatched identity non-fatal.
"""

from __future__ import annotations

import argparse
import json
import math
import sys
from dataclasses import dataclass
from pathlib import Path

POLICY_SCHEMA = "oxo-flow.bench-noise-policy/v1"
REPORT_SCHEMA = "oxo-flow.bench-regression/v1"


class RegressionError(Exception):
    """Input or policy cannot be evaluated."""


@dataclass(frozen=True)
class Override:
    prefix: str
    threshold_pct: float
    reason: str


@dataclass(frozen=True)
class Ignore:
    id_prefix: str
    reason: str


@dataclass(frozen=True)
class Policy:
    default_threshold_pct: float
    overrides: tuple[Override, ...]
    ignore: tuple[Ignore, ...]


@dataclass(frozen=True)
class Estimate:
    bench_id: str
    mean_ns: float


@dataclass(frozen=True)
class Row:
    bench_id: str
    baseline_mean_ns: float | None
    candidate_mean_ns: float | None
    change_pct: float | None
    threshold_pct: float
    verdict: str
    detail: str = ""


@dataclass(frozen=True)
class Evaluation:
    rows: tuple[Row, ...]
    new_keys: tuple[str, ...]
    missing_keys: tuple[str, ...]
    ignored_keys: tuple[str, ...]
    failures: tuple[Row, ...]
    env_status: str
    env_note: str
    gated: bool
    report_only: bool
    exit_code: int
    payload: dict
    markdown: str


def _require_number(value: object, what: str) -> float:
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        raise RegressionError(f"{what} must be a number")
    number = float(value)
    if not math.isfinite(number):
        # JSON parsers accept NaN/Infinity; a NaN threshold silently makes
        # `change_pct > threshold` false for every benchmark.
        raise RegressionError(f"{what} must be finite")
    if number < 0:
        raise RegressionError(f"{what} must be >= 0")
    return number


def _require_reason(value: object, what: str) -> str:
    if not isinstance(value, str) or not value.strip():
        raise RegressionError(f"{what} must be a non-empty reason")
    return value.strip()


def load_policy(path: Path) -> Policy:
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except OSError as exc:
        raise RegressionError(f"cannot read policy {path}: {exc}") from exc
    except json.JSONDecodeError as exc:
        raise RegressionError(f"policy {path} is not valid JSON: {exc}") from exc
    if not isinstance(data, dict):
        raise RegressionError("policy must be a JSON object")
    unknown = set(data) - {"schema", "default_threshold_pct", "overrides", "ignore"}
    if unknown:
        raise RegressionError(f"policy has unknown keys: {sorted(unknown)}")
    if data.get("schema") != POLICY_SCHEMA:
        raise RegressionError(f"policy schema must be {POLICY_SCHEMA!r}")
    default = _require_number(
        data.get("default_threshold_pct"), "default_threshold_pct"
    )
    overrides_raw = data.get("overrides", [])
    ignore_raw = data.get("ignore", [])
    if not isinstance(overrides_raw, list):
        raise RegressionError("overrides must be a list")
    if not isinstance(ignore_raw, list):
        raise RegressionError("ignore must be a list")
    overrides: list[Override] = []
    for index, item in enumerate(overrides_raw):
        if not isinstance(item, dict) or set(item) != {
            "prefix",
            "threshold_pct",
            "reason",
        }:
            raise RegressionError(
                f"overrides[{index}] must have exactly prefix, threshold_pct, reason"
            )
        prefix = item["prefix"]
        if not isinstance(prefix, str) or not prefix:
            raise RegressionError(f"overrides[{index}].prefix must be a string")
        overrides.append(
            Override(
                prefix=prefix,
                threshold_pct=_require_number(
                    item["threshold_pct"], f"overrides[{index}].threshold_pct"
                ),
                reason=_require_reason(item["reason"], f"overrides[{index}].reason"),
            )
        )
    ignores: list[Ignore] = []
    for index, item in enumerate(ignore_raw):
        if not isinstance(item, dict) or set(item) != {"id_prefix", "reason"}:
            raise RegressionError(
                f"ignore[{index}] must have exactly id_prefix, reason"
            )
        prefix = item["id_prefix"]
        if not isinstance(prefix, str) or not prefix:
            raise RegressionError(f"ignore[{index}].id_prefix must be a string")
        ignores.append(
            Ignore(
                id_prefix=prefix,
                reason=_require_reason(item["reason"], f"ignore[{index}].reason"),
            )
        )
    return Policy(
        default_threshold_pct=default,
        overrides=tuple(overrides),
        ignore=tuple(ignores),
    )


def _matches(bench_id: str, prefix: str) -> bool:
    return bench_id == prefix or bench_id.startswith(prefix + "/")


def threshold_for(policy: Policy, bench_id: str) -> float:
    override = override_for(policy, bench_id)
    return override.threshold_pct if override is not None else policy.default_threshold_pct


def override_for(policy: Policy, bench_id: str) -> Override | None:
    best: Override | None = None
    for override in policy.overrides:
        if not _matches(bench_id, override.prefix):
            continue
        if best is None or len(override.prefix) > len(best.prefix):
            best = override
    return best


def ignore_reason(policy: Policy, bench_id: str) -> str | None:
    best: Ignore | None = None
    for item in policy.ignore:
        if not _matches(bench_id, item.id_prefix):
            continue
        if best is None or len(item.id_prefix) > len(best.id_prefix):
            best = item
    return best.reason if best is not None else None


def _bench_id(benchmark_path: Path, fallback: str) -> str:
    try:
        data = json.loads(benchmark_path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError):
        return fallback
    if isinstance(data, dict):
        full_id = data.get("full_id") or data.get("id")
        if isinstance(full_id, str) and full_id:
            return full_id
        parts = [
            data.get(key)
            for key in ("group_id", "function_id", "value_str")
            if isinstance(data.get(key), str) and data.get(key)
        ]
        if parts:
            return "/".join(parts)
    return fallback


def load_results(root: Path, label: str) -> dict[str, Estimate]:
    if not root.is_dir():
        raise RegressionError(f"baseline/candidate root does not exist: {root}")
    estimates: dict[str, Estimate] = {}
    for path in sorted(root.rglob("estimates.json")):
        if path.parent.name != label:
            continue
        benchmark_dir = path.parent.parent
        key = benchmark_dir.relative_to(root).as_posix()
        try:
            data = json.loads(path.read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError) as exc:
            raise RegressionError(f"cannot read {path}: {exc}") from exc
        if not isinstance(data, dict):
            raise RegressionError(f"{path} is not a JSON object")
        mean = data.get("mean")
        if not isinstance(mean, dict):
            raise RegressionError(f"{path} has no mean estimate")
        mean_ns = mean.get("point_estimate")
        if isinstance(mean_ns, bool) or not isinstance(mean_ns, (int, float)):
            raise RegressionError(f"{path} mean.point_estimate is not a number")
        if mean_ns <= 0:
            raise RegressionError(f"{path} mean.point_estimate is not positive")
        bench_id = _bench_id(
            path.parent / "benchmark.json", fallback=key.replace("_", "/")
        )
        if key in estimates:
            raise RegressionError(f"duplicate benchmark result for {key}")
        estimates[key] = Estimate(
            bench_id=bench_id,
            mean_ns=float(mean_ns),
        )
    if not estimates:
        raise RegressionError(
            f"no criterion results for baseline label {label!r} under {root}"
        )
    return estimates


def _load_env(path: Path) -> dict | None:
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError):
        return None
    return data if isinstance(data, dict) else None


def _env_fingerprint(env: dict | None) -> str | None:
    if not env:
        return None
    fingerprint = env.get("fingerprint")
    return fingerprint if isinstance(fingerprint, str) and fingerprint else None


def _display_root(path: Path) -> str:
    """Never leak an absolute local path into a report artifact."""
    return path.as_posix() if not path.is_absolute() else path.name


def _git_identity(env: dict | None) -> str:
    if not env:
        return "unknown"
    git = env.get("git")
    if not isinstance(git, dict):
        return "unknown"
    return str(git.get("describe") or git.get("commit") or "unknown")


def _cell(value: str) -> str:
    return value.replace("|", "\\|").replace("\n", " ")


def _fmt_ns(nanoseconds: float | None) -> str:
    if nanoseconds is None:
        return "-"
    if nanoseconds < 1_000:
        return f"{nanoseconds:.1f} ns"
    if nanoseconds < 1_000_000:
        return f"{nanoseconds / 1_000:.2f} us"
    if nanoseconds < 1_000_000_000:
        return f"{nanoseconds / 1_000_000:.2f} ms"
    return f"{nanoseconds / 1_000_000_000:.2f} s"


def evaluate(
    baseline_root: Path,
    baseline_label: str,
    candidate_root: Path,
    candidate_label: str,
    policy: Policy,
    policy_path: str,
    report_only: bool = False,
    allow_env_mismatch: bool = False,
    fail_on_missing: bool = False,
    require_env: bool = False,
    baseline_env_path: Path | None = None,
    candidate_env_path: Path | None = None,
) -> Evaluation:
    baseline = load_results(baseline_root, baseline_label)
    candidate = load_results(candidate_root, candidate_label)

    baseline_env = _load_env(
        baseline_env_path or baseline_root / "bench-env.json"
    )
    candidate_env = _load_env(
        candidate_env_path or candidate_root / "bench-env.json"
    )
    baseline_fp = _env_fingerprint(baseline_env)
    candidate_fp = _env_fingerprint(candidate_env)
    if baseline_fp and candidate_fp:
        env_match = baseline_fp == candidate_fp
        if env_match:
            env_status = "match"
            env_note = f"same host/toolchain fingerprint ({baseline_fp})"
        else:
            env_status = "mismatch"
            env_note = (
                f"host/toolchain fingerprints differ "
                f"(baseline {baseline_fp}, candidate {candidate_fp})"
            )
    else:
        env_status = "unavailable"
        env_note = "one or both result trees carry no bench-env.json"

    rows: list[Row] = []
    failures: list[Row] = []
    ignored_keys: list[str] = []
    missing_keys: list[str] = []
    applied_overrides: set[tuple[str, float]] = set()
    for key in sorted(baseline, key=lambda item: baseline[item].bench_id):
        base = baseline[key]
        cand = candidate.get(key)
        override = override_for(policy, base.bench_id)
        threshold_pct = (
            override.threshold_pct
            if override is not None
            else policy.default_threshold_pct
        )
        if override is not None:
            applied_overrides.add((override.prefix, override.threshold_pct))
        reason = ignore_reason(policy, base.bench_id)
        if reason is not None:
            ignored_keys.append(base.bench_id)
            rows.append(
                Row(
                    bench_id=base.bench_id,
                    baseline_mean_ns=base.mean_ns,
                    candidate_mean_ns=cand.mean_ns if cand else None,
                    change_pct=(
                        (cand.mean_ns / base.mean_ns - 1.0) * 100.0 if cand else None
                    ),
                    threshold_pct=threshold_pct,
                    verdict="IGNORED",
                    detail=reason,
                )
            )
            continue
        if cand is None:
            missing_keys.append(base.bench_id)
            rows.append(
                Row(
                    bench_id=base.bench_id,
                    baseline_mean_ns=base.mean_ns,
                    candidate_mean_ns=None,
                    change_pct=None,
                    threshold_pct=threshold_pct,
                    verdict="MISSING",
                    detail="candidate run produced no result for this benchmark",
                )
            )
            continue
        change_pct = (cand.mean_ns / base.mean_ns - 1.0) * 100.0
        regression = change_pct > threshold_pct
        row = Row(
            bench_id=base.bench_id,
            baseline_mean_ns=base.mean_ns,
            candidate_mean_ns=cand.mean_ns,
            change_pct=change_pct,
            threshold_pct=threshold_pct,
            verdict="REGRESSION" if regression else "PASS",
            detail="",
        )
        rows.append(row)
        if regression:
            failures.append(row)

    if missing_keys and fail_on_missing:
        failures.extend(row for row in rows if row.verdict == "MISSING")
    new_keys = tuple(
        sorted(
            candidate[key].bench_id for key in candidate if key not in baseline
        )
    )

    gated = env_status == "match" or (env_status == "unavailable" and not require_env)

    exit_code = 0
    if not gated:
        exit_code = 0 if allow_env_mismatch else 3
    elif failures and not report_only:
        exit_code = 1

    rows_sorted = tuple(
        sorted(rows, key=lambda row: (row.verdict != "REGRESSION", row.bench_id))
    )

    lines = [
        "# Criterion regression report",
        "",
        f"- Baseline root: `{_display_root(baseline_root)}` (label `{baseline_label}`)",
        f"- Candidate root: `{_display_root(candidate_root)}` (label `{candidate_label}`)",
    ]
    if baseline_env:
        lines.append(
            "- Baseline identity: "
            f"git `{_git_identity(baseline_env)}`, "
            f"rustc `{baseline_env.get('toolchain', {}).get('rustc', 'unknown')}`, "
            f"criterion `{baseline_env.get('toolchain', {}).get('criterion', 'unknown')}`"
        )
    if candidate_env:
        lines.append(
            "- Candidate identity: "
            f"git `{_git_identity(candidate_env)}`, "
            f"rustc `{candidate_env.get('toolchain', {}).get('rustc', 'unknown')}`, "
            f"criterion `{candidate_env.get('toolchain', {}).get('criterion', 'unknown')}`"
        )
    lines.append(f"- Environment: **{env_status.upper()}** — {env_note}")
    lines.append(
        f"- Policy: `{policy_path}` (default {policy.default_threshold_pct:g}% "
        "mean regression; overrides and ignore list in the file)"
    )
    if applied_overrides:
        lines.append(
            "- Threshold overrides in effect: "
            + ", ".join(
                f"`{prefix}` {threshold:g}%"
                for prefix, threshold in sorted(applied_overrides)
            )
        )
    if not gated:
        lines.append("- Mode: **NOT GATED** (comparison is report-only)")
    elif report_only:
        lines.append("- Mode: **REPORT-ONLY** (regressions are reported, not enforced)")
    else:
        lines.append("- Mode: gating")
    lines.extend(
        [
            "",
            "| Benchmark | Baseline mean | Candidate mean | Change | Threshold | Verdict |",
            "|---|---:|---:|---:|---:|---|",
        ]
    )
    for row in rows_sorted:
        change = "-" if row.change_pct is None else f"{row.change_pct:+.2f}%"
        detail = f" ({row.detail})" if row.detail else ""
        lines.append(
            f"| `{_cell(row.bench_id)}` | {_fmt_ns(row.baseline_mean_ns)} | "
            f"{_fmt_ns(row.candidate_mean_ns)} | {change} | "
            f"{row.threshold_pct:g}% | {_cell(row.verdict + detail)} |"
        )
    lines.append("")
    lines.append(
        f"**Summary: {len(rows)} compared, {len(failures)} failures, "
        f"{len(new_keys)} new, {len(missing_keys)} missing, "
        f"{len(ignored_keys)} ignored.**"
    )
    if new_keys:
        lines.append("")
        lines.append(
            "New benchmarks without a baseline: "
            + ", ".join(f"`{key}`" for key in new_keys)
        )
    if exit_code == 0:
        if not gated:
            reason = (
                "host identity unavailable"
                if env_status == "unavailable"
                else "environment mismatch"
            )
            lines.append("")
            lines.append(f"Result: NOT GATED — {reason}; no regression was enforced.")
        elif report_only and failures:
            lines.append("")
            lines.append("Result: REPORT-ONLY — failures above are not enforced.")
        else:
            lines.append("")
            lines.append("Result: PASS")
    else:
        lines.append("")
        reason = (
            "host identity unavailable"
            if env_status == "unavailable"
            else "environment mismatch"
        )
        if exit_code == 3:
            lines.append(f"Result: FAIL — {reason} (comparison not gated)")
        else:
            lines.append("Result: FAIL — regression threshold exceeded")
    markdown = "\n".join(lines) + "\n"

    payload = {
        "schema": REPORT_SCHEMA,
        "baseline": {
            "root": _display_root(baseline_root),
            "label": baseline_label,
            "env": baseline_env,
        },
        "candidate": {
            "root": _display_root(candidate_root),
            "label": candidate_label,
            "env": candidate_env,
        },
        "env_status": env_status,
        "env_note": env_note,
        "gated": gated,
        "report_only": report_only,
        "require_env": require_env,
        "policy": policy_path,
        "default_threshold_pct": policy.default_threshold_pct,
        "applied_overrides": [
            {"prefix": prefix, "threshold_pct": threshold}
            for prefix, threshold in sorted(applied_overrides)
        ],
        "rows": [
            {
                "benchmark": row.bench_id,
                "baseline_mean_ns": row.baseline_mean_ns,
                "candidate_mean_ns": row.candidate_mean_ns,
                "change_pct": row.change_pct,
                "threshold_pct": row.threshold_pct,
                "verdict": row.verdict,
                "detail": row.detail,
            }
            for row in rows_sorted
        ],
        "failures": [row.bench_id for row in failures],
        "new": list(new_keys),
        "missing": missing_keys,
        "ignored": ignored_keys,
        "exit_code": exit_code,
    }
    return Evaluation(
        rows=rows_sorted,
        new_keys=new_keys,
        missing_keys=tuple(missing_keys),
        ignored_keys=tuple(ignored_keys),
        failures=tuple(failures),
        env_status=env_status,
        env_note=env_note,
        gated=gated,
        report_only=report_only,
        exit_code=exit_code,
        payload=payload,
        markdown=markdown,
    )


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--baseline-root", type=Path, required=True)
    parser.add_argument("--baseline-label", default="baseline")
    parser.add_argument("--candidate-root", type=Path, required=True)
    parser.add_argument("--candidate-label", default="candidate")
    parser.add_argument("--policy", type=Path, required=True)
    parser.add_argument("--json", type=Path, help="write a machine-readable report")
    parser.add_argument(
        "--report-only",
        action="store_true",
        help=(
            "do not fail on regressions; input errors (2) still fail, and a "
            "host-identity mismatch (3) still fails unless "
            "--allow-env-mismatch is set"
        ),
    )
    parser.add_argument(
        "--allow-env-mismatch",
        action="store_true",
        help="do not gate when baseline/candidate host fingerprints differ",
    )
    parser.add_argument(
        "--fail-on-missing",
        action="store_true",
        help="a baseline benchmark missing from the candidate is a failure",
    )
    parser.add_argument(
        "--require-env",
        action="store_true",
        help="refuse to gate when either result tree lacks bench-env.json",
    )
    parser.add_argument(
        "--baseline-env",
        type=Path,
        help="baseline bench-env.json (default: <baseline-root>/bench-env.json)",
    )
    parser.add_argument(
        "--candidate-env",
        type=Path,
        help="candidate bench-env.json (default: <candidate-root>/bench-env.json)",
    )
    args = parser.parse_args(argv)
    try:
        policy = load_policy(args.policy)
        evaluation = evaluate(
            baseline_root=args.baseline_root,
            baseline_label=args.baseline_label,
            candidate_root=args.candidate_root,
            candidate_label=args.candidate_label,
            policy=policy,
            policy_path=args.policy.as_posix(),
            report_only=args.report_only,
            allow_env_mismatch=args.allow_env_mismatch,
            fail_on_missing=args.fail_on_missing,
            require_env=args.require_env,
            baseline_env_path=args.baseline_env,
            candidate_env_path=args.candidate_env,
        )
    except RegressionError as exc:
        sys.stderr.write(f"bench regression error: {exc}\n")
        return 2
    sys.stdout.write(evaluation.markdown)
    if args.json is not None:
        try:
            args.json.parent.mkdir(parents=True, exist_ok=True)
            args.json.write_text(
                json.dumps(evaluation.payload, indent=2, sort_keys=True) + "\n",
                encoding="utf-8",
            )
        except OSError as exc:
            sys.stderr.write(f"cannot write {args.json}: {exc}\n")
            return 2
    return evaluation.exit_code


if __name__ == "__main__":
    sys.exit(main())
