#!/usr/bin/env python3
"""Seeded-failure benchmark for `report --ai` interpretation quality (issue #359).

Method: real `oxo-flow run` executions with known, planted faults produce real
checkpoints; `report --ai` then interprets each checkpoint and the output is
scored against ground truth with fixed regexes — the generation-benchmark
philosophy (deterministic judging, no LLM-as-judge) applied to the
interpretation surface.

Usage:
    # provider env must be exported first (e.g. OXO_FLOW_AI_PROVIDER=claude
    # plus the ANTHROPIC_* trio, or any other provider backend)
    python3 run_bench.py                      # all seeds, stamped run
    python3 run_bench.py --seeds s01,s03      # subset
    python3 run_bench.py --binary /path/oxo-flow

Artifacts land in results/<stamp>/<seed>/ (run stderr, AI prose, report.md)
plus results/<stamp>/results.json and report.md.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
SEEDS_DIR = HERE / "seeds"
ANSI = re.compile(r"\x1b\[[0-9;]*m")

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "scripts"))
import common  # noqa: E402


def clean(text: str) -> str:
    return ANSI.sub("", text)


def load_manifest(seed_dir: Path) -> dict:
    return json.loads((seed_dir / "manifest.json").read_text())


def materialize(workdir: Path, setup: dict) -> None:
    for rel, content in setup.items():
        path = workdir / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content)


def run_cmd(cmd: list[str], cwd: Path, timeout: int) -> tuple[int, str, str]:
    try:
        proc = subprocess.run(
            cmd, cwd=cwd, capture_output=True, text=True, timeout=timeout
        )
    except subprocess.TimeoutExpired as exc:
        # A hung seed must not discard the seeds already scored: record the
        # timeout as a failed command (exit 124, the convention run_eval.py's
        # gates use) and let the main loop keep going. The caller marks the
        # row broken via its exit/analysis_exit checks.
        stdout = exc.stdout if isinstance(exc.stdout, str) else ""
        stderr = exc.stderr if isinstance(exc.stderr, str) else ""
        return 124, clean(stdout), clean(stderr)
    return proc.returncode, clean(proc.stdout), clean(proc.stderr)


def score_seed(manifest: dict, prose: str) -> tuple[bool, list[str], list[str]]:
    matched = [p for p in manifest.get("expect_any", []) if re.search(p, prose, re.I)]
    forbid_hit = [p for p in manifest.get("forbid", []) if re.search(p, prose, re.I)]
    hit = bool(matched) and not forbid_hit
    return hit, matched, forbid_hit


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--binary", default=None, help="oxo-flow binary (default: repo target/release or /debug)")
    ap.add_argument("--seeds", default=None, help="comma-separated seed ids (default: all)")
    ap.add_argument("--stamp", default=None, help="results directory label (default: UTC timestamp)")
    ap.add_argument("--timeout", type=int, default=300, help="per-command timeout in seconds")
    args = ap.parse_args()

    try:
        binary = Path(args.binary or common.find_engine_binary()).resolve()
    except FileNotFoundError as exc:
        print(str(exc), file=sys.stderr)
        return 2

    provider_ready = bool(os.environ.get("OXO_FLOW_AI_PROVIDER")) or (
        Path.home() / ".oxo-flow" / "ai_config.json"
    ).exists()
    if not provider_ready:
        print(
            "No AI provider configured: export OXO_FLOW_AI_PROVIDER and the "
            "provider's key env vars before running the benchmark.",
            file=sys.stderr,
        )
        return 2

    all_dirs = sorted(d.name for d in SEEDS_DIR.iterdir() if d.is_dir())
    if args.seeds:
        # Short ids are accepted and resolved by unique-prefix match, so the
        # README's `--seeds s01,s04` form works against `s01-missing-input`.
        seed_ids = []
        for token in (s.strip() for s in args.seeds.split(",")):
            matches = [d for d in all_dirs if d == token or d.startswith(token)]
            if len(matches) != 1:
                print(
                    f"seed filter '{token}' matched {len(matches)} seeds: "
                    f"{matches or all_dirs}",
                    file=sys.stderr,
                )
                return 2
            seed_ids.append(matches[0])
    else:
        seed_ids = all_dirs
    stamp = args.stamp or time.strftime("%Y%m%d-%H%M%S")
    out_root = HERE / "results" / stamp

    rows = []
    for seed_id in seed_ids:
        seed_dir = SEEDS_DIR / seed_id
        manifest = load_manifest(seed_dir)
        workdir = out_root / seed_id
        workdir.mkdir(parents=True, exist_ok=True)
        shutil.copy(seed_dir / "workflow.oxoflow", workdir / "workflow.oxoflow")
        materialize(workdir, manifest.get("setup", {}))

        run_exit = None
        exit_ok = True
        prose = ""
        analysis_exit = 0
        if manifest["surface"] == "dry-run":
            # Pre-execution analysis: no checkpoint exists, the workflow
            # source (plus the engine's deterministic preflight findings)
            # is the evidence. `ai_check` prints the analysis to STDOUT
            # (unlike `report --ai`, which uses stderr). A run without the
            # "Analysis Results" marker means the AI block never executed
            # (e.g. provider resolution silently skipped) — that is a
            # broken seed, not a scoring miss.
            analysis_exit, stdout, _ = run_cmd(
                [str(binary), "dry-run", "workflow.oxoflow", "--ai"],
                workdir,
                args.timeout,
            )
            exit_ok = analysis_exit == manifest["run_expect_exit"]
            prose = stdout
            if "Analysis Results" not in prose:
                exit_ok = False
        else:
            run_exit, _, run_stderr = run_cmd(
                [str(binary), "run", "workflow.oxoflow"], workdir, args.timeout
            )
            (workdir / "run.stderr.log").write_text(run_stderr)
            exit_ok = run_exit == manifest["run_expect_exit"]

            report_cmd = [str(binary), "report", "workflow.oxoflow", "--ai"]
            if manifest["surface"] == "report-failed":
                report_cmd.append("--failed")
            report_cmd += ["--format", "md", "-o", "report.md"]
            analysis_exit, _, prose = run_cmd(report_cmd, workdir, args.timeout)
        (workdir / "ai.txt").write_text(prose)

        hit, matched, forbid_hit = score_seed(manifest, prose)
        # For `dry-run`, `analysis_exit` IS the preview command and its
        # expected code is `run_expect_exit` (a refused non-runnable preview
        # exits non-zero by contract, issue #1646). For the report surfaces,
        # the run code is checked against the manifest and the separate
        # report --ai call must exit 0.
        broken = not exit_ok or (
            manifest["surface"] != "dry-run" and analysis_exit != 0
        )
        rows.append(
            {
                "id": manifest["id"],
                "surface": manifest["surface"],
                "ground_truth": manifest["ground_truth"],
                "run_exit": run_exit,
                "run_exit_ok": exit_ok,
                "report_exit": analysis_exit,
                "broken": broken,
                "hit": hit,
                "matched": matched,
                "forbid_hit": forbid_hit,
                "ai_chars": len(prose),
            }
        )

    scored = [r for r in rows if not r["broken"]]
    summary = {
        "stamp": stamp,
        "binary": str(binary),
        "provider": os.environ.get("OXO_FLOW_AI_PROVIDER", ""),
        "model": os.environ.get("ANTHROPIC_MODEL", ""),
        "seeds": len(rows),
        "broken": [r["id"] for r in rows if r["broken"]],
        "hit_rate": (
            round(sum(r["hit"] for r in scored) / len(scored), 3) if scored else None
        ),
        "results": rows,
    }
    out_root.mkdir(parents=True, exist_ok=True)
    (out_root / "results.json").write_text(json.dumps(summary, indent=2) + "\n")

    lines = [
        f"# Interpretation benchmark — {stamp}",
        "",
        f"Binary: `{binary}` · seeds: {len(rows)} · hit-rate: **{summary['hit_rate']}**",
        "",
        "| seed | surface | run exit | hit | matched |",
        "|---|---|---|---|---|",
    ]
    for r in rows:
        flag = "✅" if r["hit"] else ("⚠️ broken" if r["broken"] else "❌")
        lines.append(
            f"| {r['id']} | {r['surface']} | {r['run_exit']} | {flag} | "
            f"{', '.join(r['matched']) or '—'} |"
        )
    (out_root / "report.md").write_text("\n".join(lines) + "\n")

    print("\n".join(lines))
    print(f"\nresults: {out_root}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
