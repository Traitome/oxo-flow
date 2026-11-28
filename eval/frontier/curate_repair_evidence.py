#!/usr/bin/env python3
"""Curate a fault-injection campaign into committed, sanitized evidence.

The benchmark harness writes its full record to a gitignored `--out-json`
plus per-case raw logs. This script turns that record into the committed
evidence layout used by `docs/claims.json` and the evidence regression test:

  <out-dir>/<fault_id>/          sanitized per-case raw logs
  <out-json>                     curated machine-readable summary
  <raw-out>                      sanitized raw harness out-json

Defaults reproduce the 2026-11-29 L2b-2a regeneration; pass the flags below
to curate a new campaign. The API key is never read or recorded: the command
is a sanitized reconstruction, and the credential source is named only.

Usage:
  python3 eval/frontier/curate_repair_evidence.py \
      --summary eval/frontier/results/fault_repair_logs_2026-11-29/live_summary.json \
      --logs-dir eval/frontier/results/fault_repair_logs_2026-11-29
"""

from __future__ import annotations

import argparse
import copy
import hashlib
import json
import re
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
DEFAULT_RESULTS = "eval/frontier/results/fault_repair_logs_2026-11-29"
DEFAULT_OUT_JSON = "docs/superpowers/audits/data/applied-repair-campaign-2026-11-29.json"
DEFAULT_OUT_DIR = "docs/superpowers/audits/data/applied-repair-campaign-2026-11-29"
DEFAULT_RAW_OUT = "docs/superpowers/audits/data/applied-repair-campaign-2026-11-29.live_summary.json"
EVIDENCE_NAME = "applied-repair-campaign-2026-11-29"

RAW_FILES = (
    "seeded_workflow.oxoflow",
    "workflow_ai.oxoflow",
    "workflow_ai.oxoflow.post_run",
    "lint.json",
    "dry_run.txt",
    "fault_run.txt",
    "rerun.txt",
    "checkpoint.json",
    "exec_check_run.txt",
)

# Campaign identity recorded at run time. These defaults reproduce the
# committed 2026-11-29 evidence; override them for a new campaign.
DEFAULTS = {
    "date": "2026-11-29",
    "timezone": "Asia/Shanghai",
    "session_archive_first_utc": "2026-11-28T19:18:32Z",
    "binary": "target/debug/oxo-flow",
    "binary_sha256": "d9599d3232f5ad260aa80f3cd2e9b9522fd267416ca04436a23ec6045ef95955",
    "binary_version": "oxo-flow 0.32.0",
    "binary_build_command": "cargo build -p oxo-flow-cli",
    "binary_rebuild_sha256": "d9599d3232f5ad260aa80f3cd2e9b9522fd267416ca04436a23ec6045ef95955",
    "git_sha": "3a9f62edf7ac5a5dc61d22d57322bab76c509cd7",
    "host_platform": "macOS (Darwin 27.2.0) arm64",
    "provider_kind": "openai",
    "provider_model_alias": "DeepSeek",
    "endpoint_host": "biotree.top:38123",
    "endpoint_path": "/csuapi/v1",
    "retry_budget": "--ai-max-retries 1",
}


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def sanitize(text: str, replacements: list[tuple[str, str]]) -> str:
    for needle, replacement in replacements:
        text = text.replace(needle, replacement)
    # Generic home prefixes: the runtime `Path.home()` replacement above only
    # covers the current operator; another macOS/Linux user's home must not
    # leak either. The bracketed patterns match a user segment, not the
    # literal strings `/Users/` or `/home/` alone.
    text = re.sub(r"/Users/[^/\s\"\\']+", "<home>", text)
    text = re.sub(r"/home/[^/\s\"\\']+", "<home>", text)
    text = re.sub(r"/private/var/folders/[^\s\"\\']+", "<workdir>", text)
    text = re.sub(r"/var/folders/[^\s\"\\']+", "<workdir>", text)
    text = re.sub(r"/tmp/oxo-campaign/[^\s\"\\']+", "<session-dir>", text)
    text = re.sub(r"/tmp/([^\s\"\\']+)", r"<tmp>/\1", text)
    return text


def campaign_replacements(logs_dir: Path) -> list[tuple[str, str]]:
    return [
        (str(logs_dir / "ai_sessions"), "<session-dir>"),
        (str(logs_dir.parent), "<results>"),
        (str(logs_dir), "<results>"),
        (str(ROOT), "<repo>"),
        (str(Path.home()), "<home>"),
    ]


def sanitize_value(value: object, replacements: list[tuple[str, str]]) -> object:
    if isinstance(value, str):
        return sanitize(value, replacements)
    if isinstance(value, list):
        return [sanitize_value(item, replacements) for item in value]
    if isinstance(value, dict):
        return {key: sanitize_value(item, replacements) for key, item in value.items()}
    return value


def sanitize_raw_summary(raw: dict, logs_dir: Path) -> dict:
    cleaned = copy.deepcopy(raw)
    return sanitize_value(  # type: ignore[return-value]
        cleaned, campaign_replacements(logs_dir)
    )


def rerun_kind(row: dict) -> str:
    if not row.get("rerun_attempted"):
        return "none"
    if row.get("fault_run_exit_code") != 0:
        return "harness_post_repair_rerun"
    return "engine_self_rerun"


def outcome(row: dict) -> str:
    if row.get("repair_applied") and row.get("workflow_success_on_rerun"):
        return "repaired_and_rerun"
    if row.get("repair_applied"):
        return "applied_not_verified"
    if row.get("fault_manifested"):
        return "not_repaired"
    if row.get("runtime_class") == "advisory_warning":
        return "advisory_no_runtime_fault"
    if row.get("static_detected"):
        return "detected_no_runtime_fault"
    return "missed"


def build_summary(
    raw: dict, logs_dir: Path, out_dir: Path, identity: dict
) -> tuple[dict, dict]:
    results = raw["results"]
    out_dir.mkdir(parents=True, exist_ok=True)
    cases = []
    for row in results:
        fault_id = row["fault_id"]
        src = logs_dir / fault_id
        dst = out_dir / fault_id
        dst.mkdir(parents=True, exist_ok=True)
        copied = []
        replacements = campaign_replacements(logs_dir)
        for name in RAW_FILES:
            path = src / name
            if path.is_file():
                (dst / name).write_text(sanitize(path.read_text(), replacements))
                copied.append(name)
        cases.append(
            {
                "id": fault_id,
                "class": row["category"],
                "runtime_class": row["runtime_class"],
                "target_rule": row["target_rule"],
                "expected": f"{row['expected_code']} ({row['expected_action']})",
                "expected_code": row["expected_code"],
                "expected_action": row["expected_action"],
                "description": row["description"],
                "detected": row["static_detected"],
                "attributed": row["diagnostic_attributed"],
                "proposed": row["repair_proposed"],
                "executability_verified": row.get("executability_verified", False),
                "executability_exit_code": row.get("executability_exit_code"),
                "command": (
                    "target/debug/oxo-flow run workflow_ai.oxoflow "
                    "--ai-recover --ai-max-retries 1"
                ),
                "fault_run_exit_code": row.get("fault_run_exit_code"),
                "fault_manifested": row.get("fault_manifested", False),
                "applied": row["repair_applied"],
                "verified": row["repair_verified"],
                "rerun_attempted": row.get("rerun_attempted", False),
                "rerun_kind": rerun_kind(row),
                "rerun_exit_code": row.get("rerun_exit_code"),
                "rerun": row["workflow_success_on_rerun"],
                "measurement_mode": row.get("measurement_mode"),
                "outcome": outcome(row),
                "why": row.get("repair_stage_why"),
                "applied_evidence": row.get("applied_evidence", []),
                "verified_evidence": row.get("verified_evidence", []),
                "narration_events": row.get("narration_repair_events", []),
                "checkpoint_repair_record_present": row.get(
                    "checkpoint_repair_record_present", False
                ),
                "engine_patched_workflow": row.get("engine_patched_workflow", False),
                "evidence": f"{EVIDENCE_NAME}/{fault_id}/",
                "evidence_files": copied,
            }
        )

    def count(key: str) -> int:
        return sum(1 for case in cases if case[key])

    repairable = [case for case in cases if case["fault_manifested"]]
    infra = [case for case in cases if case["class"] == "infrastructure"]
    admission = [case for case in cases if case["runtime_class"] == "admission_abort"]
    advisory = [case for case in cases if case["runtime_class"] == "advisory_warning"]
    totals = {
        "total_cases": len(cases),
        "static_detected": count("detected"),
        "diagnostic_attributed": count("attributed"),
        "repair_proposed": count("proposed"),
        "executability_verified": count("executability_verified"),
        "fault_manifested": count("fault_manifested"),
        "repair_applied": count("applied"),
        "repair_verified": count("verified"),
        "workflow_success_on_rerun": count("rerun"),
        "repairable_manifested": len(repairable),
        "repairable_applied": sum(1 for c in repairable if c["applied"]),
        "repairable_verified": sum(1 for c in repairable if c["verified"]),
        "repairable_rerun": sum(1 for c in repairable if c["rerun"]),
        "admission_abort_cases": len(admission),
        "admission_abort_applied": sum(1 for c in admission if c["applied"]),
        "infrastructure_cases": len(infra),
        "infrastructure_applied": sum(1 for c in infra if c["applied"]),
        "advisory_cases": len(advisory),
    }
    summary = {
        "campaign": "applied-repair (fault-injection harness)",
        "issue_refs": ["#1164", "#1278", "#1445"],
        "origin": "regenerated",
        "origin_detail": identity["origin_detail"],
        "run": {
            "date": identity["date"],
            "timezone": identity["timezone"],
            "session_archive_first_utc": identity["session_archive_first_utc"],
            "binary": identity["binary"],
            "binary_sha256": identity["binary_sha256"],
            "binary_build_command": identity["binary_build_command"],
            "binary_rebuild_sha256": identity["binary_rebuild_sha256"],
            "binary_rebuild_reproduced": (
                identity["binary_rebuild_sha256"] == identity["binary_sha256"]
            ),
            "binary_version": identity["binary_version"],
            "binary_note": (
                "The recorded SHA-256/version are the binary that executed the "
                "campaign (built with the package-scoped command from the recorded "
                "clean tree); the binary file is not committed. A package-scoped "
                "rebuild from that tree reproduced the recorded SHA-256, while a "
                "cargo build --workspace produced a different hash "
                "(feature/build-context sensitive) — a reproduction must use the "
                "recorded package-scoped command."
            ),
            "git_sha": identity["git_sha"],
            "build_source_tree": "clean at the recorded git SHA before the run",
            "host_platform": identity["host_platform"],
            "harness": "eval/frontier/fault_injection.py",
            "harness_sha256": sha256_bytes(
                (ROOT / "eval/frontier/fault_injection.py").read_bytes()
            ),
            "command": identity["command"],
            "command_kind": "sanitized_reconstructed",
            "command_note": (
                "The command is reconstructed from the campaign environment; the "
                "API key was read from the operator AI config and exported as "
                "OXO_FLOW_AI_API_KEY (placeholder in the recorded command). The "
                "harness's provider_env_vars_present list intentionally excludes "
                "OXO_FLOW_AI_API_KEY, so that variable name is not in the list."
            ),
            "commands": {
                "repair_arm": (
                    "target/debug/oxo-flow run workflow_ai.oxoflow "
                    "--ai-recover --ai-max-retries 1"
                ),
                "post_repair_rerun": "target/debug/oxo-flow run workflow_ai.oxoflow",
                "reference_repair_executability": (
                    "target/debug/oxo-flow run workflow.oxoflow"
                ),
            },
            "exit_code_semantics": (
                "fault_run_exit_code is the CLI exit of the repair-arm invocation. "
                "When the engine self-reruns a verified patch and succeeds it is 0 "
                "even though the fault manifested (see fault_manifested and "
                "engine_patched_workflow); rerun_exit_code is the harness "
                "post-repair rerun, attempted only when the repair-arm invocation "
                "exited non-zero."
            ),
            "retry_budget": identity["retry_budget"],
            "provider": {
                "kind": identity["provider_kind"],
                "model_alias": identity["provider_model_alias"],
                "endpoint_host": identity["endpoint_host"],
                "endpoint_path": identity["endpoint_path"],
                "credential_source": (
                    "operator ~/.oxo-flow/ai_config.json api_key field, exported "
                    "as OXO_FLOW_AI_API_KEY (value never recorded)"
                ),
                "credential_env_vars_present": results[0].get(
                    "provider_env_vars_present", []
                )
                if results
                else [],
            },
            "measurement_mode": raw.get("measurement_mode"),
            "raw_summary": identity["raw_summary"],
            "transform_script": "eval/frontier/curate_repair_evidence.py",
            "transform_command": (
                "python3 eval/frontier/curate_repair_evidence.py "
                "--summary <results>/live_summary.json --logs-dir <results>"
            ),
        },
        "detection_semantics": (
            "detected = pre-execution static detection from lint --json / dry-run. "
            "Infrastructure faults are runtime-only (an OOM/ENOSPC cannot be seen "
            "before it happens), so detected is false by design for that class and "
            "attributed (the runtime root cause names the target rule) is its "
            "detection evidence."
        ),
        "lint_log_format": (
            "lint.json is the harness's concatenation of `lint --json` stdout (a "
            "leading JSON object) and the human-readable stderr summary; the "
            "evidence test parses the leading JSON object with raw_decode."
        ),
        "repairable_definition": (
            "Cases whose runtime_class can produce a runtime failure the "
            "verified-repair loop can act on (rule_failure or admission_abort) "
            "AND whose fault actually manifested in this run (fault_manifested). "
            "The three SCI preflight cases are advisory (warn, never abort), so "
            "the seeded workflow exits 0 and no repair stage exists for them."
        ),
        "rerun_semantics": (
            "rerun_attempted is true in two distinct shapes: `engine_self_rerun` "
            "(the engine verified a patch and re-ran it in-process; "
            "fault_run_exit_code is 0 and rerun_exit_code is null) and "
            "`harness_post_repair_rerun` (the harness re-ran the workflow after a "
            "non-zero repair-arm exit; rerun_exit_code is the harness rerun's "
            "exit). `none` means no rerun was attempted (advisory cases)."
        ),
        "totals": totals,
        "cases": cases,
        "limitations": [
            "one run per case; no repeated-draw variance estimate",
            "the provider is one OpenAI-compatible endpoint with a model alias; the backing model identity is not independently attested",
            "a repair counts as successful only when the engine self-rerun exits 0 and records the verified-rerun narration/checkpoint fields; repair quality is judged by rerun success with stub tools, not biological correctness",
            "the original 13-case raw evidence was not recovered; this is a regeneration against current main and the current operator provider, not the historical GLM/school-proxy run",
        ],
    }
    return summary, sanitize_raw_summary(raw, logs_dir)


def write_json(path: Path, payload: dict) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_suffix(path.suffix + ".tmp")
    tmp.write_text(json.dumps(payload, indent=2, sort_keys=True) + "\n")
    tmp.replace(path)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--summary", default=str(ROOT / DEFAULT_RESULTS / "live_summary.json"))
    parser.add_argument("--logs-dir", default=str(ROOT / DEFAULT_RESULTS))
    parser.add_argument("--out-json", default=str(ROOT / DEFAULT_OUT_JSON))
    parser.add_argument("--out-dir", default=str(ROOT / DEFAULT_OUT_DIR))
    parser.add_argument("--raw-out", default=str(ROOT / DEFAULT_RAW_OUT))
    parser.add_argument(
        "--raw-summary-label",
        default=None,
        help=(
            "Repo-relative path recorded in run.raw_summary (default: the "
            "--raw-out path relative to the repository root)"
        ),
    )
    parser.add_argument("--date", default=DEFAULTS["date"])
    parser.add_argument("--timezone", default=DEFAULTS["timezone"])
    parser.add_argument(
        "--session-archive-first-utc", default=DEFAULTS["session_archive_first_utc"]
    )
    parser.add_argument("--binary", default=DEFAULTS["binary"])
    parser.add_argument("--binary-sha256", default=DEFAULTS["binary_sha256"])
    parser.add_argument("--binary-version", default=DEFAULTS["binary_version"])
    parser.add_argument(
        "--binary-build-command", default=DEFAULTS["binary_build_command"]
    )
    parser.add_argument(
        "--binary-rebuild-sha256", default=DEFAULTS["binary_rebuild_sha256"]
    )
    parser.add_argument("--git-sha", default=DEFAULTS["git_sha"])
    parser.add_argument("--host-platform", default=DEFAULTS["host_platform"])
    parser.add_argument("--provider-kind", default=DEFAULTS["provider_kind"])
    parser.add_argument(
        "--provider-model-alias", default=DEFAULTS["provider_model_alias"]
    )
    parser.add_argument("--endpoint-host", default=DEFAULTS["endpoint_host"])
    parser.add_argument("--endpoint-path", default=DEFAULTS["endpoint_path"])
    parser.add_argument("--retry-budget", default=DEFAULTS["retry_budget"])
    parser.add_argument(
        "--origin-detail",
        default=(
            "The original 13-case run raw logs were not recoverable on the "
            "2026-11-29 operator machine: the gitignored "
            "eval/frontier/results/fault_repair_logs/ tree contained only the "
            "2026-11-18 10-case run, and no live_summary_1278.json or 13-case "
            "per-case directories existed. The campaign was re-run with the "
            "committed harness."
        ),
    )
    args = parser.parse_args()

    raw = json.loads(Path(args.summary).read_text())
    if args.raw_summary_label:
        raw_summary = args.raw_summary_label
    else:
        raw_out = Path(args.raw_out).resolve()
        try:
            raw_summary = str(raw_out.relative_to(ROOT))
        except ValueError:
            raw_summary = str(raw_out)
    identity = {
        "raw_summary": raw_summary,
        "date": args.date,
        "timezone": args.timezone,
        "session_archive_first_utc": args.session_archive_first_utc,
        "binary": args.binary,
        "binary_sha256": args.binary_sha256,
        "binary_version": args.binary_version,
        "binary_build_command": args.binary_build_command,
        "binary_rebuild_sha256": args.binary_rebuild_sha256,
        "git_sha": args.git_sha,
        "host_platform": args.host_platform,
        "provider_kind": args.provider_kind,
        "provider_model_alias": args.provider_model_alias,
        "endpoint_host": args.endpoint_host,
        "endpoint_path": args.endpoint_path,
        "retry_budget": args.retry_budget,
        "origin_detail": args.origin_detail,
        "command": (
            "OXO_FLOW_AI_PROVIDER=openai "
            f"OXO_FLOW_AI_API_URL=http://{args.endpoint_host}{args.endpoint_path} "
            f"OXO_FLOW_AI_MODEL={args.provider_model_alias} "
            "OXO_FLOW_AI_API_KEY=<operator-ai-config-api_key> "
            "OXO_FLOW_AI_TIMEOUT_SECS=300 OXO_FLOW_AI_MAX_TOKENS=16384 "
            "OXO_FLOW_AI_SESSION_DIR=<results>/ai_sessions python3 "
            "eval/frontier/fault_injection.py --binary target/debug/oxo-flow "
            "--out-json <results>/live_summary.json --logs-dir <results>"
        ),
    }
    summary, raw_clean = build_summary(
        raw, Path(args.logs_dir), Path(args.out_dir), identity
    )
    write_json(Path(args.out_json), summary)
    write_json(Path(args.raw_out), raw_clean)
    print(f"wrote {args.out_json}")
    print(f"wrote {args.raw_out}")
    print(f"wrote {args.out_dir}/<fault_id>/")
    print("totals:", json.dumps(summary["totals"], sort_keys=True))


if __name__ == "__main__":
    main()
