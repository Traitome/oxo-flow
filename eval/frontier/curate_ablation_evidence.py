#!/usr/bin/env python3
"""Curate the v2 AI-synthesis campaign into committed, sanitized evidence.

The frontier harness writes its full record to a gitignored results directory.
This script turns that record into the two committed artifacts required by the
v2 pre-registration (§8):

  <out-json>    the harness results.json with absolute paths replaced by
                placeholders, the binary normalized to a repo-relative path,
                and endpoint/credential-shaped strings redacted
  <out-cells>   a compact, sorted per-cell manifest: arm, intent, seed, gate
                exits, layer (c), tokens, cost, wall time, sanitized error,
                provider/model identity, sanitized argv, workflow SHA-256,
                and timestamps

The campaign itself is not re-run; the curation is deterministic. Raw
per-cell artifacts stay under the gitignored results directory.

Usage:
  python3 eval/frontier/curate_ablation_evidence.py \
      --results-dir eval/frontier/results/governed-v2-20261129-194255
"""

from __future__ import annotations

import argparse
import copy
import hashlib
import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
DEFAULT_RESULTS = "eval/frontier/results/governed-v2-20261129-194255"
DEFAULT_OUT_JSON = (
    "docs/superpowers/audits/data/ai-synthesis-ablation-v2-20261129-194255-results.json"
)
DEFAULT_OUT_CELLS = (
    "docs/superpowers/audits/data/ai-synthesis-ablation-v2-20261129-194255-cells.json"
)

REPO_ROOT_TOKEN = "<repo>"
HOME_TOKEN = "<home>"
ENDPOINT_TOKEN = "<endpoint>"
REDACTED = "<redacted>"

_SECRET_RE = re.compile(r"\bsk-[A-Za-z0-9_-]{8,}\b")
_BEARER_RE = re.compile(r"Bearer\s+[A-Za-z0-9._~+/-]+=*", re.IGNORECASE)
_LEAK_MARKERS = ("/Users/", "/home/", "biotree", "43.143.122.105", "sk-", "api_key")


def _sanitize_string(value: str) -> str:
    """Replace absolute paths, endpoint hosts, and credential-shaped strings."""
    out = value.replace(str(ROOT), REPO_ROOT_TOKEN)
    out = out.replace(str(Path.home()), HOME_TOKEN)
    out = out.replace("/Users/", f"{HOME_TOKEN}/")
    out = out.replace("/home/", f"{HOME_TOKEN}/")
    out = out.replace("biotree.top", ENDPOINT_TOKEN)
    out = out.replace("43.143.122.105", ENDPOINT_TOKEN)
    out = _SECRET_RE.sub(REDACTED, out)
    out = _BEARER_RE.sub(REDACTED, out)
    return out


def _sanitize(value):
    """Recursively sanitize every string in a JSON-shaped value."""
    if isinstance(value, str):
        return _sanitize_string(value)
    if isinstance(value, list):
        return [_sanitize(v) for v in value]
    if isinstance(value, dict):
        return {k: _sanitize(v) for k, v in value.items()}
    return value


def _sha256_file(path: Path) -> str | None:
    if not path.is_file():
        return None
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def _cell_dir(results_dir: Path, run: dict) -> Path:
    workflow = run.get("workflow_file")
    if workflow:
        return Path(workflow).parent
    model = run.get("model") or "DeepSeek"
    return results_dir / f"{model}__{run['variant']}__{run['intent_id']}__s{run['seed']}"


def _layer_c(run: dict) -> bool:
    ok = bool(run.get("all_gates_pass")) and bool(run.get("fidelity_pass"))
    if run.get("method_guard_pass") is False:
        ok = False
    return ok


def _compact_cell(results_dir: Path, run: dict) -> dict:
    cell_dir = _cell_dir(results_dir, run)
    workflow = run.get("workflow_file")
    args = None
    argv_path = cell_dir / "argv.json"
    if argv_path.is_file():
        try:
            raw = json.loads(argv_path.read_text())
            args = _sanitize(raw.get("argv", raw))
        except (OSError, ValueError):
            args = None
    return {
        "variant": run.get("variant"),
        "intent_id": run.get("intent_id"),
        "seed": run.get("seed"),
        "tier": run.get("tier"),
        "domain": run.get("domain"),
        "vague": run.get("vague"),
        "generated": run.get("generated"),
        "success": run.get("success"),
        "layer_c": _layer_c(run),
        "gates": run.get("gates"),
        "all_gates_pass": run.get("all_gates_pass"),
        "fidelity_pass": run.get("fidelity_pass"),
        "missing_required_tools": run.get("missing_required_tools"),
        "method_forbidden": run.get("method_forbidden"),
        "method_guard_pass": run.get("method_guard_pass"),
        "input_tokens": run.get("input_tokens"),
        "output_tokens": run.get("output_tokens"),
        "est_cost_usd": run.get("est_cost_usd"),
        "wall_s": run.get("wall_s"),
        "rounds": run.get("rounds"),
        "tool_calls": run.get("tool_calls"),
        "error": _sanitize_string(run.get("error")) if run.get("error") else None,
        "provider": run.get("provider"),
        "requested_model": run.get("requested_model"),
        "reported_model": run.get("reported_model"),
        "protocol": run.get("protocol"),
        "generation_path": run.get("generation_path"),
        "contract_feedback": run.get("contract_feedback"),
        "profile": run.get("profile"),
        "workflow_sha256": _sha256_file(Path(workflow)) if workflow else None,
        "argv": args,
        "started_at": run.get("started_at"),
        "finished_at": run.get("finished_at"),
    }


def _assert_clean(payload: dict, label: str) -> None:
    text = json.dumps(payload, ensure_ascii=False)
    for marker in _LEAK_MARKERS:
        if marker in text:
            raise SystemExit(f"refusing to write {label}: leak marker {marker!r}")


def curate(results_dir: Path, out_json: Path, out_cells: Path) -> tuple[int, int]:
    """Write the sanitized manifest and compact per-cell evidence."""
    raw = json.loads((results_dir / "results.json").read_text())
    manifest = copy.deepcopy(raw)
    manifest["binary"] = "target/debug/oxo-flow"
    manifest = _sanitize(manifest)
    runs = raw.get("runs", [])
    cells = sorted(
        (_compact_cell(results_dir, run) for run in runs),
        key=lambda c: (c["variant"], c["intent_id"], c["seed"]),
    )
    manifest_payload = {"cells": cells, "manifest": manifest}
    _assert_clean(manifest_payload, "ablation evidence")
    out_json.parent.mkdir(parents=True, exist_ok=True)
    out_cells.parent.mkdir(parents=True, exist_ok=True)
    out_json.write_text(json.dumps(manifest, indent=2, sort_keys=True) + "\n")
    out_cells.write_text(json.dumps(cells, indent=2, sort_keys=True) + "\n")
    return len(runs), len(cells)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--results-dir", default=DEFAULT_RESULTS)
    parser.add_argument("--out-json", default=DEFAULT_OUT_JSON)
    parser.add_argument("--out-cells", default=DEFAULT_OUT_CELLS)
    args = parser.parse_args(argv)
    runs, cells = curate(Path(args.results_dir), Path(args.out_json), Path(args.out_cells))
    print(f"curated {runs} runs -> {args.out_json}, {args.out_cells} ({cells} cells)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
