#!/usr/bin/env python3
"""Rubric control calibration harness (issue #1520 OPT-14; plan §7).

Executes the systematic-plan §7 redesign: a provider-only calibration of the
frozen rubric raters against a frozen control corpus BEFORE any campaign
workflow is scored. It NEVER scores a campaign workflow, NEVER produces an
arm comparison, and NEVER edits the frozen v3 evidence. The rubric remains
exploratory and never replaces the deterministic layer (d).

Protocol (frozen in ``rubric_calibration_protocol.json``; see the
accompanying RUBRIC_CALIBRATION_PROTOCOL_2026-12-06.md):

    corpus     the entire frozen 12-control corpus (6 unambiguously correct,
               6 unambiguously wrong; hash-pinned in the manifest); no
               sampling, no substitution.
    raters     the two fixed rubric raters (DeepSeek, GLM), the same
               cross-alias rule as the v3 appendix: never a generating
               alias; controls have no generating alias.
    order      per-rater deterministic shuffle seeded by the frozen
               calibration order seed, so the two raters see different
               presentation orders.
    parsing    the frozen strict-JSON rubric response contract (rubric_
               protocol.parse_rubric_response); budgeted retries; scores
               are never imputed.
    reliability Cohen's kappa (categorical pass) and ICC(2,1) absolute
               agreement (totals) over the complete control pairs — the
               exact primitives of the v3 appendix (rubric_stats).
    gates      correct controls: criterion-1 mean >= 4 AND total mean >= 18;
               negative controls: criterion-1 mean <= 2 AND total mean
               <= 12. The SAME bounds apply to every control individually
               and to each group mean. Reliability floor: kappa >= 0.60 OR
               ICC(2,1) >= 0.70 (the §7 OR rule).
    missing    any missing control rating makes the run verdict
               ``invalid_missing`` (fail closed, no imputation); the run may
               be re-executed under the SAME frozen protocol with the
               re-attempt logged.
    verdict    ``pass`` records that arm scoring MAY proceed under the
               frozen rubric; every other outcome states DO NOT SCORE ARMS.

Usage
    python3 eval/frontier/run_rubric_calibration.py \
        --protocol eval/frontier/rubric_calibration_protocol.json \
        --creds-from config \
        --out-json results/rubric-calibration-<stamp>.json [--out-md ...]

    # provider credentials from an env file (parsed, never sourced, never
    # echoed; see parse_provider_env for the accepted keys)
    python3 eval/frontier/run_rubric_calibration.py \
        --protocol ... --provider-env ~/.oxo-flow/ai-env.sh --out-json ...

    # offline validation: verifies the protocol, hashes, prompts, call plan,
    # and gate machinery; makes NO provider call
    python3 eval/frontier/run_rubric_calibration.py --protocol ... --dry-run ...

Exit codes: 0 = verdict ``pass``; 3 = a terminal verdict was recorded but it
is not ``pass`` (fail_control_validity / fail_reliability_floor /
invalid_missing); any pre-flight error fails closed with no evidence written
and exits 1 via the RubricError path. A FAIL verdict is a successful
measurement: the evidence file records it and the statement to the operator.

This module owns orchestration and the CLI only; the rater prompt/contract
lives in ``rubric_protocol.py``, the corpus loader in ``rubric_sample.py``,
and the reliability statistics in ``rubric_stats.py`` (reused, not retyped).
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import random
import sys
import tempfile
from datetime import datetime, timezone
from pathlib import Path

HERE = Path(__file__).resolve().parent
if str(HERE) not in sys.path:
    sys.path.insert(0, str(HERE))

import run_eval  # noqa: E402
import rubric_protocol as protocol  # noqa: E402
import rubric_sample as sample  # noqa: E402
import rubric_stats as stats  # noqa: E402

FORMAT = "oxo-flow.rubric-calibration/v1"
PROTOCOL_FORMAT = "oxo-flow.rubric-calibration-protocol/v1"

DEFAULT_CONTROLS = HERE / "rubric_calibration" / "control_corpus.json"
DEFAULT_PROTOCOL = HERE / "rubric_calibration_protocol.json"

# Frozen seeds (pre-registered in the protocol JSON). The order seed is new
# (calibration run, 2026-12-06); the bootstrap seed inherits the v3 rubric
# appendix value so the CI computation is identical.
CALIBRATION_ORDER_SEED = 20261206
CALIBRATION_BOOTSTRAP_SEED = 20261202
CALIBRATION_RESAMPLES = 2000

# Frozen §7 gates (also pinned in the protocol JSON; the runner cross-checks
# the file against these constants so the file cannot silently drift).
CORRECT_CRITERION_1_MIN = 4
CORRECT_TOTAL_MIN = 18
NEGATIVE_CRITERION_1_MAX = 2
NEGATIVE_TOTAL_MAX = 12

# Worst-case call budget: every control x rater rating uses its full retry
# budget (TRANSPORT_ATTEMPTS transport failures + CONTENT_ATTEMPTS content
# failures can interleave to at most TRANSPORT + 1 attempts each).
MAX_RATING_ATTEMPTS = protocol.TRANSPORT_ATTEMPTS + 1

# Accepted env-file keys for --provider-env, in resolution precedence order.
# Only these names are read; every other line is ignored. Values are never
# printed or logged; error messages name missing KEYS, never values.
PROVIDER_ENV_KEYS = (
    ("OXO_FLOW_AI_API_KEY", "OXO_FLOW_AI_API_URL", "OXO_FLOW_AI_MODEL"),
    ("CSU_API_KEY", "CSU_API_BASE", None),
    ("OPENAI_API_KEY", "OPENAI_BASE_URL", "OPENAI_MODEL"),
    ("ANTHROPIC_AUTH_TOKEN", "ANTHROPIC_BASE_URL", "ANTHROPIC_MODEL"),
)
PROVIDER_ENV_ALL_KEYS = frozenset(
    key for tier in PROVIDER_ENV_KEYS for key in tier if key is not None
)

LIMITATIONS = [
    "Raters share the generators' service/family; the rubric is EXPLORATORY "
    "and NOT independent and cannot exclude shared-family bias.",
    "The rubric scores the workflow text, not execution; the deterministic "
    "layer (d) remains the campaign's primary outcome and this calibration "
    "never replaces it.",
    "This calibration runs controls ONLY: it produces no arm comparison, and "
    "a pass verdict licenses arm scoring under the frozen rubric without "
    "making the rubric a primary or capability outcome.",
    "Missing control ratings are never imputed; a run with missing ratings "
    "is invalid and must be re-executed under the same frozen protocol.",
    "The human expert spot-check (§7) remains unavailable; when an expert is "
    "available their spot-check applies to the ARM scoring run, not this "
    "calibration.",
]


class CalibrationError(protocol.RubricError):
    """A fail-closed input/protocol error; no evidence is written."""


# ---------------------------------------------------------------------------
# Provider env file (parsed, never sourced; values never echoed)
# ---------------------------------------------------------------------------


def _strip_quotes(value: str) -> str:
    value = value.strip()
    if len(value) >= 2 and value[0] == value[-1] and value[0] in ("'", '"'):
        return value[1:-1]
    return value


def parse_provider_env(path: Path) -> dict[str, str]:
    """Parse KEY=VALUE pairs from a shell env file WITHOUT executing it.

    Only ``export KEY=VALUE`` / ``KEY=VALUE`` lines are read; comments and
    every other line are ignored. Returns the raw key/value map restricted to
    ``PROVIDER_ENV_ALL_KEYS``. The file is never sourced, so a malicious or
    complex file fails by simply not yielding usable pairs.
    """
    try:
        text = Path(path).read_text()
    except (OSError, UnicodeDecodeError) as exc:
        raise CalibrationError(
            f"cannot read provider env file {Path(path).name}: {exc}"
        ) from exc
    pairs: dict[str, str] = {}
    for line in text.splitlines():
        stripped = line.strip()
        if not stripped or stripped.startswith("#"):
            continue
        if stripped.startswith("export "):
            stripped = stripped[len("export "):].strip()
        key, sep, value = stripped.partition("=")
        key = key.strip()
        if not sep or not key or key not in PROVIDER_ENV_ALL_KEYS:
            continue
        pairs[key] = _strip_quotes(value)
    return pairs


def creds_from_provider_env(path: Path) -> dict[str, str]:
    """Resolve rater credentials from an env file (fail closed, no echo).

    Tiers are tried in ``PROVIDER_ENV_KEYS`` precedence. The FIRST tier with
    both a key and a URL wins; a tier with only one of the two is skipped
    (a later complete tier is preferred over a half-complete earlier one and
    the skipped tier is named in the resolved ``notes``). The runner speaks
    the OpenAI-compatible chat-completions wire protocol — the same wire
    protocol every campaign rater call used — so the URL must be an
    OpenAI-compatible endpoint. No key, URL, or model value is ever included
    in an error message or the returned notes.
    """
    pairs = parse_provider_env(path)
    notes: list[str] = []
    for key_name, url_name, model_name in PROVIDER_ENV_KEYS:
        key = pairs.get(key_name)
        url = pairs.get(url_name)
        if key and url:
            creds = {
                "provider": "env-file",
                "api_key": key,
                "api_url": url,
                "model": pairs.get(model_name, ""),
            }
            skipped = [
                other[0]
                for other in PROVIDER_ENV_KEYS
                if other[0] != key_name
                and bool(pairs.get(other[0])) != bool(pairs.get(other[1]))
            ]
            if skipped:
                notes.append(
                    "partial env tier skipped: " + ", ".join(sorted(skipped))
                )
            creds["notes"] = "; ".join(notes)
            return creds
    raise CalibrationError(
        f"provider env file {Path(path).name} carries no complete credential "
        "tier (a key and a URL from the accepted key names); no credential "
        "value is echoed"
    )


# ---------------------------------------------------------------------------
# Frozen protocol loading and hash verification
# ---------------------------------------------------------------------------


def load_protocol_with_digest(path: Path) -> tuple[dict, str]:
    """Load and validate the protocol; return (payload, sha256 of the parsed bytes).

    The digest is computed over the EXACT bytes that were parsed, so the
    caller can record the load-time identity of the protocol and assert it is
    unchanged before writing evidence (a mid-run edit must not silently
    produce evidence attributed to a different protocol).

    Fails closed when the format is unknown, when any threshold/floor/seed
    drifts from the code-pinned constants, or when the iteration counters
    exceed the bounded budgets.
    """
    try:
        raw = Path(path).read_bytes()
    except OSError as exc:
        raise CalibrationError(
            f"cannot read protocol {Path(path).name}: {exc}"
        ) from exc
    digest = "sha256:" + hashlib.sha256(raw).hexdigest()
    try:
        payload = json.loads(raw)
    except json.JSONDecodeError as exc:
        raise CalibrationError(
            f"cannot read protocol {Path(path).name}: {exc}"
        ) from exc
    if not isinstance(payload, dict):
        raise CalibrationError("protocol must be a JSON object")
    if payload.get("format") != PROTOCOL_FORMAT:
        raise CalibrationError(
            f"protocol format {payload.get('format')!r} is not {PROTOCOL_FORMAT}"
        )

    checks = (
        (("thresholds", "correct", "criterion_1_mean_min"), CORRECT_CRITERION_1_MIN),
        (("thresholds", "correct", "total_mean_min"), CORRECT_TOTAL_MIN),
        (("thresholds", "negative", "criterion_1_mean_max"), NEGATIVE_CRITERION_1_MAX),
        (("thresholds", "negative", "total_mean_max"), NEGATIVE_TOTAL_MAX),
        (("thresholds", "reliability", "kappa_min"), stats.KAPPA_FLOOR),
        (("thresholds", "reliability", "icc_min"), stats.ICC_FLOOR),
        (("rubric", "prompt_sha256"), protocol.PROMPT_SHA256),
        (("rubric", "system_prompt_sha256"), protocol.SYSTEM_PROMPT_SHA256),
        (("rubric", "pass_total_cutoff"), protocol.PASS_TOTAL_CUTOFF),
        (("rubric", "max_tokens"), protocol.MAX_TOKENS),
        (("rubric", "temperature"), protocol.TEMPERATURE),
        (("seeds", "order"), CALIBRATION_ORDER_SEED),
        (("seeds", "bootstrap"), CALIBRATION_BOOTSTRAP_SEED),
        (("seeds", "bootstrap_resamples"), CALIBRATION_RESAMPLES),
    )
    for path_keys, expected in checks:
        node: object = payload
        for key in path_keys:
            if not isinstance(node, dict) or key not in node:
                raise CalibrationError(
                    f"protocol is missing {'.'.join(path_keys)}"
                )
            node = node[key]
        if node != expected:
            raise CalibrationError(
                f"protocol {'.'.join(path_keys)} = {node!r} drifts from the "
                f"code-pinned {expected!r}; the frozen protocol file must be "
                "regenerated deliberately, never hand-edited"
            )

    raters = payload.get("raters", {}).get("fixed")
    if list(raters or []) != list(sample.CONTROL_RATERS):
        raise CalibrationError(
            "protocol raters.fixed must be the two fixed rubric raters "
            f"{list(sample.CONTROL_RATERS)}"
        )

    iteration = payload.get("iteration", {})
    used = iteration.get("rewordings_used")
    if not isinstance(used, int) or used < 0:
        raise CalibrationError(
            "protocol iteration.rewordings_used must be a non-negative integer"
        )
    if used > 1:
        raise CalibrationError(
            "protocol iteration.rewordings_used = "
            f"{used} exceeds the ONE bounded rewording cycle; per the frozen "
            "iteration policy a second failure ends rubric development for "
            "this campaign"
        )
    rebuilds = iteration.get("corpus_rebuilds_used", 0)
    if not isinstance(rebuilds, int) or rebuilds < 0:
        raise CalibrationError(
            "protocol iteration.corpus_rebuilds_used must be a non-negative "
            "integer"
        )
    if rebuilds > 1:
        raise CalibrationError(
            "protocol iteration.corpus_rebuilds_used = "
            f"{rebuilds} exceeds the ONE bounded corpus rebuild; per the "
            "frozen iteration policy a second failure ends rubric "
            "development for this campaign"
        )

    corpus_ref = payload.get("corpus", {})
    pinned = corpus_ref.get("sha256")
    corpus_path = corpus_ref.get("path")
    if not isinstance(pinned, str) or not pinned.startswith("sha256:"):
        raise CalibrationError("protocol corpus.sha256 must pin the corpus manifest hash")
    if not isinstance(corpus_path, str) or not corpus_path.strip():
        raise CalibrationError("protocol corpus.path must name the corpus manifest")
    return payload, digest


def load_protocol(path: Path) -> dict:
    """Payload-only loader (kept for existing call sites and tests)."""
    return load_protocol_with_digest(path)[0]


def verify_protocol_pins(protocol_payload: dict, controls_path: Path) -> None:
    """Verify the protocol's hash pins against the corpus files on disk.

    Fails closed before any provider call when the manifest hash, any
    fixture hash, or the gate-evidence hash drifts from the frozen pins.
    """
    manifest_sha = run_eval.sha256_file(controls_path)
    if manifest_sha != protocol_payload["corpus"]["sha256"]:
        raise CalibrationError(
            f"corpus manifest {Path(controls_path).name} hash drifted from "
            f"the protocol pin ({manifest_sha} != "
            f"{protocol_payload['corpus']['sha256']}); re-freeze the protocol "
            "deliberately after any corpus change"
        )
    pins = protocol_payload["corpus"].get("fixture_sha256") or {}
    try:
        controls = sample.load_control_corpus(controls_path)
    except protocol.RubricError as exc:
        raise CalibrationError(f"control corpus failed to load: {exc}") from exc
    for control in controls:
        name = control["file"]
        expected = pins.get(name) or pins.get(f"controls/{name}")
        if expected is None:
            raise CalibrationError(f"protocol pins no hash for control {name!r}")
        if control["workflow_sha256"] != expected:
            raise CalibrationError(
                f"control fixture {name!r} hash drifted from the protocol pin"
            )
    gate_pin = protocol_payload["corpus"].get("gate_evidence_sha256")
    if gate_pin:
        gate_path = Path(controls_path).parent / "gate_evidence.json"
        if gate_path.is_file() and run_eval.sha256_file(gate_path) != gate_pin:
            raise CalibrationError(
                "gate_evidence.json hash drifted from the protocol pin"
            )
    counts = protocol_payload["corpus"]
    n_correct = sum(1 for item in controls if item["group"] == "correct")
    n_negative = sum(1 for item in controls if item["group"] == "negative")
    if counts.get("n_controls") != len(controls):
        raise CalibrationError(
            f"protocol pins n_controls={counts.get('n_controls')} but the "
            f"manifest carries {len(controls)}"
        )
    if counts.get("n_correct") != n_correct or counts.get("n_negative") != n_negative:
        raise CalibrationError(
            "protocol correct/negative counts drift from the corpus manifest"
        )


# ---------------------------------------------------------------------------
# Presentation order, ratings, gates
# ---------------------------------------------------------------------------


def build_presentation_order(
    controls: list[dict], seed: int
) -> dict[str, list[str]]:
    """Per-rater deterministic shuffle of the control files.

    Each rater receives a different order (reducing shared order effects);
    both orders are deterministic functions of the frozen seed.
    """
    names = sorted(control["file"] for control in controls)
    orders: dict[str, list[str]] = {}
    for rater in sample.CONTROL_RATERS:
        rng = random.Random(f"{seed}:{rater}")
        shuffled = list(names)
        rng.shuffle(shuffled)
        orders[rater] = shuffled
    return orders


def rate_all_controls(
    controls: list[dict],
    orders: dict[str, list[str]],
    call,
    creds: dict,
) -> list[dict]:
    """Rate every control with both fixed raters, in the per-rater order.

    Returns flat records (one per control x rater) carrying the criteria
    scores or the error category when missing. Scores are never imputed.
    """
    by_name = {control["file"]: control for control in controls}
    records: list[dict] = []
    for rater in sample.CONTROL_RATERS:
        for position, name in enumerate(orders.get(rater, [])):
            control = by_name[name]
            prompt = protocol.build_rater_prompt(
                control["intent_text"], control["workflow_text"]
            )
            outcome = protocol.rate_with_retry(call, creds, rater, prompt)
            protocol.pace()
            record = {
                "file": name,
                "role": control["role"],
                "group": control["group"],
                "intent_id": control["intent_id"],
                "workflow_sha256": control["workflow_sha256"],
                "prompt_sha256": protocol.sha256_text(prompt),
                "rater": rater,
                "order_position": position,
                "usage": outcome["usage"],
                "attempts": outcome["attempts"],
                "reported_model": outcome["reported_model"],
                "error_category": outcome["error"],
            }
            if outcome["score"] is not None:
                score = outcome["score"]
                record.update({
                    "criterion_1": score["criterion_1"],
                    "criterion_2": score["criterion_2"],
                    "criterion_3": score["criterion_3"],
                    "criterion_4": score["criterion_4"],
                    "criterion_5": score["criterion_5"],
                    "total": score["total"],
                    "categorical_pass": score["categorical_pass"],
                    "rationale": protocol.redact_text(score["rationale"]),
                    "rationale_word_count": score["rationale_word_count"],
                })
            records.append(record)
    return records


def group_control_records(records: list[dict]) -> list[dict]:
    """Assemble per-control items (means over complete rater pairs)."""
    grouped: dict[str, list[dict]] = {}
    for record in records:
        grouped.setdefault(record["file"], []).append(record)
    items: list[dict] = []
    for name in sorted(grouped):
        raters = grouped[name]
        criterion_1 = [
            r["criterion_1"] for r in raters if "criterion_1" in r
        ]
        total = [r["total"] for r in raters if "total" in r]
        complete = len(criterion_1) == len(sample.CONTROL_RATERS)
        first = raters[0]
        items.append({
            "file": name,
            "role": first["role"],
            "group": first["group"],
            "intent_id": first["intent_id"],
            "workflow_sha256": first["workflow_sha256"],
            "mean_criterion_1": (
                sum(criterion_1) / len(criterion_1) if complete else None
            ),
            "mean_total": (
                sum(total) / len(total) if complete else None
            ),
            "ratings": sorted(raters, key=lambda r: r["rater"]),
        })
    return items


def evaluate_control_gates(items: list[dict]) -> dict:
    """Apply the frozen §7 gates per control and per group.

    A control PASSES when its complete-pair means are inside its group's
    bounds. The validity check passes only when EVERY control passes
    individually and no rating is missing (the group means then satisfy the
    frozen bounds automatically and are reported alongside).
    """
    correct = [item for item in items if item["group"] == "correct"]
    negative = [item for item in items if item["group"] == "negative"]
    reasons: list[str] = []
    if not correct:
        reasons.append("no_correct_control_scores")
    if not negative:
        reasons.append("no_negative_control_scores")
    if any(
        item["mean_criterion_1"] is None or item["mean_total"] is None
        for item in items
    ):
        reasons.append("missing_control_rating")

    for item in items:
        c1, total = item["mean_criterion_1"], item["mean_total"]
        if item["group"] == "correct":
            bounds = {
                "criterion_1_min": CORRECT_CRITERION_1_MIN,
                "total_min": CORRECT_TOTAL_MIN,
            }
            verdict = (
                c1 is not None and total is not None
                and c1 >= CORRECT_CRITERION_1_MIN
                and total >= CORRECT_TOTAL_MIN
            )
        else:
            bounds = {
                "criterion_1_max": NEGATIVE_CRITERION_1_MAX,
                "total_max": NEGATIVE_TOTAL_MAX,
            }
            verdict = (
                c1 is not None and total is not None
                and c1 <= NEGATIVE_CRITERION_1_MAX
                and total <= NEGATIVE_TOTAL_MAX
            )
        item["bounds"] = bounds
        item["verdict"] = "pass" if verdict else "FAIL"
        item["verdict_reason"] = None if verdict else (
            "missing_rating" if c1 is None or total is None
            else "scored_outside_frozen_bounds"
        )

    if not reasons:
        if any(item["verdict"] != "pass" for item in items):
            for item in items:
                if item["verdict"] != "pass":
                    reasons.append(f"{item['file']}:{item['verdict_reason']}")

    def group_stats(group: list[dict]) -> dict:
        c1 = [i["mean_criterion_1"] for i in group if i["mean_criterion_1"] is not None]
        totals = [i["mean_total"] for i in group if i["mean_total"] is not None]
        return {
            "n_controls": len(group),
            "criterion_1_mean": sum(c1) / len(c1) if c1 else None,
            "total_mean": sum(totals) / len(totals) if totals else None,
            "criterion_1_bound": (
                f">= {CORRECT_CRITERION_1_MIN}" if group and group[0]["group"] == "correct"
                else f"<= {NEGATIVE_CRITERION_1_MAX}"
            ),
            "total_bound": (
                f">= {CORRECT_TOTAL_MIN}" if group and group[0]["group"] == "correct"
                else f"<= {NEGATIVE_TOTAL_MAX}"
            ),
        }

    return {
        "validity_check": "passed" if not reasons else "failed",
        "failure_reasons": reasons,
        "correct": group_stats(correct),
        "negative": group_stats(negative),
        "items": items,
    }


def shape_for_reliability(items: list[dict]) -> list[dict]:
    """Map control records onto rubric_stats.compute_reliability's shape.

    The campaign shape keys a workflow by (intent, arm, generator); the
    calibration reuses the EXACT v3 reliability primitives by mapping each
    control to arm="calibration" and generator=<control file>, so kappa,
    ICC(2,1), the floors, and the seeded bootstrap are byte-identical to the
    v3 appendix computation (complete pairs only; never imputed).
    """
    shaped = []
    for item in items:
        for rating in item["ratings"]:
            if "total" not in rating:
                continue
            shaped.append({
                "intent_id": item["intent_id"],
                "arm": "calibration",
                "generator": item["file"],
                "rater": rating["rater"],
                "total": rating["total"],
                "categorical_pass": rating["categorical_pass"],
            })
    return shaped


def overall_verdict(
    control_gates: dict, reliability: dict, missing: list[dict]
) -> dict:
    """The terminal verdict plus the operator-facing statement."""
    if missing:
        by_rater = sorted({record["rater"] for record in missing})
        categories = sorted({record["error_category"] for record in missing})
        return {
            "outcome": "invalid_missing",
            "do_not_score_arms": True,
            "statement": (
                "DO NOT SCORE ARMS: the calibration run is incomplete "
                f"({len(missing)} missing control rating(s); raters "
                f"{', '.join(by_rater)}; categories {', '.join(categories)}). "
                "Re-execute under the SAME frozen protocol and log the "
                "re-attempt; scores are never imputed."
            ),
        }
    if control_gates["validity_check"] != "passed":
        return {
            "outcome": "fail_control_validity",
            "do_not_score_arms": True,
            "statement": (
                "DO NOT SCORE ARMS: control validity FAILED ("
                f"{'; '.join(control_gates['failure_reasons'])}). Per plan §7 "
                "the rubric must separate the frozen controls before any "
                "campaign workflow is scored; at most the one pre-registered "
                "rewording cycle may follow, and the rubric stays "
                "exploratory regardless."
            ),
        }
    if not reliability.get("floor_met"):
        return {
            "outcome": "fail_reliability_floor",
            "do_not_score_arms": True,
            "statement": (
                "DO NOT SCORE ARMS: the §7 reliability floor is not met "
                "(kappa "
                f"{_fmt(reliability.get('kappa'))} / ICC(2,1) "
                f"{_fmt(reliability.get('icc_2_1'))} over "
                f"{reliability.get('n_workflows')} complete control pairs; "
                "floor kappa >= "
                f"{stats.KAPPA_FLOOR} OR ICC >= {stats.ICC_FLOOR})."
            ),
        }
    return {
        "outcome": "pass",
        "do_not_score_arms": False,
        "statement": (
            "Controls pass: arm scoring MAY proceed under the frozen rubric "
            "and protocol. The rubric remains EXPLORATORY and NOT "
            "independent; it never replaces the deterministic layer (d), "
            "and no arm comparison exists until a separately governed run "
            "produces one."
        ),
    }


def _fmt(value: object, digits: int = 4) -> str:
    if value is None:
        return "n/a"
    if isinstance(value, float):
        return f"{value:.{digits}f}"
    return str(value)


# ---------------------------------------------------------------------------
# Orchestration
# ---------------------------------------------------------------------------


def _usage_totals(records: list[dict]) -> dict:
    calls = 0
    input_tokens = 0
    output_tokens = 0
    for record in records:
        for attempt in record.get("attempts", []):
            calls += 1
            usage = attempt.get("usage") or {}
            input_tokens += protocol.coerce_int(usage.get("input"))
            output_tokens += protocol.coerce_int(usage.get("output"))
    return {"calls": calls, "input_tokens": input_tokens, "output_tokens": output_tokens}


def run_calibration(
    *,
    protocol_path: Path,
    controls_path: Path = DEFAULT_CONTROLS,
    creds: dict | None = None,
    call=None,
    dry_run: bool = False,
) -> dict:
    """Run the frozen calibration protocol and return the sanitized evidence.

    Every input is validated (protocol pins, corpus hashes, corpus loader)
    BEFORE any provider call; a failure exits closed with nothing written.
    In dry-run mode no provider call is made and the verdict is
    ``not_executed_dry_run``.
    """
    call = call or protocol.rater_call
    protocol_path = Path(protocol_path)
    protocol_payload, protocol_sha_at_load = load_protocol_with_digest(protocol_path)
    started_at = datetime.now(timezone.utc).isoformat(timespec="seconds")
    controls_path = Path(controls_path)
    verify_protocol_pins(protocol_payload, controls_path)
    controls = sample.load_control_corpus(controls_path)
    orders = build_presentation_order(controls, protocol_payload["seeds"]["order"])

    prompts = {
        rater: {
            name: protocol.sha256_text(protocol.build_rater_prompt(
                by_name["intent_text"], by_name["workflow_text"]
            ))
            for name, by_name in (
                (control["file"], control) for control in controls
            )
        }
        for rater in sample.CONTROL_RATERS
    }

    plan = {
        "n_controls": len(controls),
        "raters": list(sample.CONTROL_RATERS),
        "nominal_calls": len(controls) * len(sample.CONTROL_RATERS),
        "max_calls_ceiling": (
            len(controls) * len(sample.CONTROL_RATERS) * MAX_RATING_ATTEMPTS
        ),
        "max_rating_attempts": MAX_RATING_ATTEMPTS,
        "pacing_seconds_between_calls": protocol.RATER_CALL_DELAY_S,
        "orders": orders,
    }

    if dry_run:
        evidence = _evidence_skeleton(
            protocol_payload, protocol_path, controls_path, controls,
            prompts, plan,
            protocol_sha=protocol_sha_at_load, started_at=started_at,
            dry_run=True,
        )
        _assert_protocol_unchanged(protocol_path, protocol_sha_at_load)
        return protocol.sanitize_payload(evidence, None)

    if creds is None:
        raise CalibrationError(
            "live calibration needs credentials: pass --provider-env or "
            "--creds-from"
        )

    records = rate_all_controls(controls, orders, call, creds)
    missing = [record for record in records if "criterion_1" not in record]
    items = group_control_records(records)
    control_gates = evaluate_control_gates(items)
    reliability = stats.compute_reliability(
        shape_for_reliability(items),
        seed=protocol_payload["seeds"]["bootstrap"],
        resamples=protocol_payload["seeds"]["bootstrap_resamples"],
    )
    verdict = overall_verdict(control_gates, reliability, missing)

    coverage = {
        "rated_records": len(records) - len(missing),
        "missing_records": len(missing),
        "coverage_fraction": (
            (len(records) - len(missing)) / len(records) if records else 0.0
        ),
        "missing_by_rater": {
            rater: sum(1 for record in missing if record["rater"] == rater)
            for rater in sample.CONTROL_RATERS
        },
        "missing_by_category": _count_categories(missing),
        "policy": protocol_payload.get("missingness", {}).get(
            "policy",
            "any missing control rating makes the run invalid_missing; "
            "re-execute under the same frozen protocol",
        ),
    }

    evidence = _evidence_skeleton(
        protocol_payload, protocol_path, controls_path, controls,
        prompts, plan,
        protocol_sha=protocol_sha_at_load, started_at=started_at,
        dry_run=False,
    )
    evidence.update({
        "rubric_status": "executed",
        "ratings": [
            {key: record[key] for key in sorted(record)}
            for record in sorted(
                records, key=lambda r: (r["file"], r["rater"])
            )
        ],
        "missing_ratings": sorted(
            ({key: record[key] for key in sorted(record)} for record in missing),
            key=lambda r: (r["file"], r["rater"]),
        ),
        "missingness": coverage,
        "reliability": reliability,
        "control_gates": control_gates,
        "verdict": verdict,
        "selection_effects": {
            "rule": (
                "the entire frozen control corpus; no sampling, no "
                "substitution, no post-hoc exclusion"
            ),
            "n_candidates": len(controls),
            "n_complete_controls": sum(
                1 for item in control_gates["items"]
                if item["mean_criterion_1"] is not None
            ),
            "note": (
                "no campaign workflow is selected or scored by this "
                "calibration, so the v3 appendix's conditional-on-generation "
                "selection problem does not arise here; the next ARM scoring "
                "run must still report its own selection effects"
            ),
        },
        "usage": {"controls": _usage_totals(records)},
    })
    _assert_protocol_unchanged(protocol_path, protocol_sha_at_load)
    return protocol.sanitize_payload(evidence, creds)


def _assert_protocol_unchanged(path: Path, expected: str) -> None:
    """Fail closed when the protocol file changed during the run.

    The load-time digest is recorded in the evidence; a mid-run edit must
    never yield evidence attributed to a protocol whose bytes differ from
    the ones that were loaded and validated.
    """
    actual = run_eval.sha256_file(path)
    if actual != expected:
        raise CalibrationError(
            f"protocol {Path(path).name} changed during the run "
            f"({expected} != {actual}); refusing to write evidence"
        )


def _count_categories(missing: list[dict]) -> dict:
    counts: dict[str, int] = {}
    for record in missing:
        category = record["error_category"]
        counts[category] = counts.get(category, 0) + 1
    return dict(sorted(counts.items()))


def _evidence_skeleton(
    protocol_payload: dict,
    protocol_path: Path,
    controls_path: Path,
    controls: list[dict],
    prompts: dict,
    plan: dict,
    *,
    protocol_sha: str,
    started_at: str,
    dry_run: bool,
) -> dict:
    """The evidence fields shared by the live and dry-run modes.

    ``protocol_sha`` and ``started_at`` are captured at protocol LOAD time
    (before any provider call), not at evidence-writing time, so the record
    substantiates which protocol bytes the run started from.
    """
    verdict = {
        "outcome": "not_executed_dry_run",
        "do_not_score_arms": True,
        "statement": (
            "DRY RUN: no provider call was made and no control was scored. "
            "This evidence validates the frozen protocol, corpus hashes, "
            "rater prompts, and call plan only."
        ),
    }
    return {
        "format": FORMAT,
        "label": "rubric control calibration (exploratory; controls only)",
        "analysis_label": "exploratory",
        "run_mode": "dry_run" if dry_run else "live",
        "started_at_utc": started_at,
        "recorded_at_utc": datetime.now(timezone.utc).isoformat(timespec="seconds"),
        "protocol": {
            "file": Path(protocol_path).name,
            "sha256": protocol_sha,
            "sha256_captured_at_load": True,
            "created": protocol_payload.get("created"),
            "plan_reference": protocol_payload.get("plan_reference"),
            "issue": protocol_payload.get("issue"),
            "rubric_prompt_sha256": protocol_payload["rubric"]["prompt_sha256"],
            "rubric_system_prompt_sha256": protocol_payload["rubric"][
                "system_prompt_sha256"
            ],
            "thresholds": protocol_payload["thresholds"],
            "seeds": protocol_payload["seeds"],
            "iteration": protocol_payload["iteration"],
            "outcome_rule": protocol_payload.get("outcome_rule", {}),
            "raters_fixed": list(sample.CONTROL_RATERS),
            "cross_alias_rule": (
                "never a generating alias; controls have no generating alias "
                "and are rated by the two fixed raters"
            ),
        },
        "corpus": {
            "manifest": Path(controls_path).name,
            "manifest_sha256": protocol_payload["corpus"]["sha256"],
            "n_controls": len(controls),
            "n_correct": sum(1 for c in controls if c["group"] == "correct"),
            "n_negative": sum(1 for c in controls if c["group"] == "negative"),
            "fixtures": [
                {
                    "file": control["file"],
                    "role": control["role"],
                    "group": control["group"],
                    "intent_id": control["intent_id"],
                    "workflow_sha256": control["workflow_sha256"],
                }
                for control in controls
            ],
        },
        "call_plan": plan,
        "prompt_sha256_by_rater": prompts,
        "verdict": verdict,
        "no_arm_comparison": {
            "value": True,
            "statement": (
                "This calibration scores CONTROLS ONLY. No campaign workflow "
                "is scored here and no arm comparison is reported anywhere "
                "in this evidence, regardless of the verdict."
            ),
        },
        "rubric_is_exploratory": (
            "The rubric is exploratory and NOT independent (the raters share "
            "the generators' service/family); it never replaces the "
            "deterministic layer (d)."
        ),
        "limitations": list(LIMITATIONS),
    }


# ---------------------------------------------------------------------------
# Markdown rendering and CLI
# ---------------------------------------------------------------------------


def render_markdown(evidence: dict) -> str:
    """Render the human-readable calibration record from the evidence."""
    protocol_block = evidence["protocol"]
    corpus = evidence["corpus"]
    plan = evidence["call_plan"]
    verdict = evidence["verdict"]
    lines = [
        "# Rubric control calibration (exploratory; controls only)",
        "",
        f"- Run mode: `{evidence['run_mode']}`",
        f"- Started: {evidence.get('started_at_utc')} (protocol SHA-256 "
        "captured at load time)",
        f"- Recorded: {evidence['recorded_at_utc']}",
        f"- Format: `{evidence['format']}`",
        f"- Protocol: `{protocol_block['file']}` "
        f"(sha256 `{protocol_block['sha256']}`)",
        f"- Rubric prompt sha256: `{protocol_block['rubric_prompt_sha256']}` "
        "(byte-identical to the v3 appendix prompt; not reworded)",
        f"- Seeds: order {protocol_block['seeds']['order']}, bootstrap "
        f"{protocol_block['seeds']['bootstrap']} "
        f"({protocol_block['seeds']['bootstrap_resamples']} resamples)",
        f"- Raters: {', '.join(protocol_block['raters_fixed'])} (fixed; "
        "cross-alias rule kept, controls have no generating alias)",
        "",
        "## Corpus",
        "",
        f"- Manifest: `{corpus['manifest']}` (sha256 "
        f"`{corpus['manifest_sha256']}`)",
        f"- Controls: {corpus['n_controls']} "
        f"({corpus['n_correct']} correct / {corpus['n_negative']} negative); "
        "one positive and one negative per paired intent",
        "",
        "| control | role | group | intent |",
        "|---|---|---|---|",
    ]
    for fixture in corpus["fixtures"]:
        lines.append(
            f"| {fixture['file']} | {fixture['role']} | {fixture['group']} | "
            f"{fixture['intent_id']} |"
        )
    lines += [
        "",
        "## Call plan",
        "",
        f"- Nominal calls: {plan['nominal_calls']} "
        f"({plan['n_controls']} controls x {len(plan['raters'])} raters); "
        "worst-case ceiling "
        f"{plan['max_calls_ceiling']} with the frozen retry budgets",
        "",
        "## Verdict",
        "",
        f"- Outcome: `{verdict['outcome']}`",
        f"- do_not_score_arms: {_fmt(verdict['do_not_score_arms'])}",
        f"- {verdict['statement']}",
        "",
        f"- No arm comparison: {evidence['no_arm_comparison']['statement']}",
        f"- {evidence['rubric_is_exploratory']}",
        "",
    ]
    if evidence.get("control_gates"):
        gates = evidence["control_gates"]
        reliability = evidence["reliability"]
        lines += [
            "## Control gates",
            "",
            f"- Validity check: `{gates['validity_check']}`",
        ]
        if gates["failure_reasons"]:
            lines.append(
                f"- Failure reasons: {', '.join(gates['failure_reasons'])}"
            )
        lines += [
            "",
            "| control | group | criterion 1 mean | total mean | verdict |",
            "|---|---|---|---|---|",
        ]
        for item in gates["items"]:
            lines.append(
                f"| {item['file']} | {item['group']} | "
                f"{_fmt(item['mean_criterion_1'])} | "
                f"{_fmt(item['mean_total'])} | {item['verdict']} |"
            )
        lines += [
            "",
            f"- Correct controls: criterion-1 mean "
            f"{_fmt(gates['correct']['criterion_1_mean'])} "
            f"({gates['correct']['criterion_1_bound']}); total mean "
            f"{_fmt(gates['correct']['total_mean'])} "
            f"({gates['correct']['total_bound']})",
            f"- Negative controls: criterion-1 mean "
            f"{_fmt(gates['negative']['criterion_1_mean'])} "
            f"({gates['negative']['criterion_1_bound']}); total mean "
            f"{_fmt(gates['negative']['total_mean'])} "
            f"({gates['negative']['total_bound']})",
            "",
            "## Reliability (complete control pairs)",
            "",
            f"- Complete pairs: {reliability['n_workflows']}",
            f"- Cohen's kappa: {_fmt(reliability['kappa'])} "
            f"(95% CI {_fmt(reliability['kappa_95ci'])})",
            f"- ICC(2,1): {_fmt(reliability['icc_2_1'])} "
            f"(95% CI {_fmt(reliability['icc_2_1_95ci'])})",
            f"- Floor met (kappa >= {stats.KAPPA_FLOOR} OR ICC >= "
            f"{stats.ICC_FLOOR}): {_fmt(reliability['floor_met'])}",
            "",
        ]
        missing = evidence.get("missingness")
        if missing:
            lines += [
                "## Missingness",
                "",
                f"- Rated: {missing['rated_records']}; missing: "
                f"{missing['missing_records']} "
                f"(coverage {missing['coverage_fraction']:.3f})",
                f"- By rater: {missing['missing_by_rater']}",
                f"- By category: {missing['missing_by_category']}",
                f"- Policy: {missing['policy']}",
                "",
            ]
        selection = evidence.get("selection_effects")
        if selection:
            lines += [
                "## Selection effects",
                "",
                f"- Rule: {selection['rule']}",
                f"- Candidates: {selection['n_candidates']}; complete: "
                f"{selection['n_complete_controls']}",
                f"- Note: {selection['note']}",
                "",
            ]
        usage = evidence.get("usage", {}).get("controls")
        if usage:
            lines += [
                "## Provider usage",
                "",
                f"- Calls: {usage['calls']}; input tokens "
                f"{usage['input_tokens']}; output tokens "
                f"{usage['output_tokens']}",
                "",
            ]
    lines += ["## Limitations", ""]
    lines += [f"- {limitation}" for limitation in evidence["limitations"]]
    lines.append("")
    return "\n".join(lines)


def _atomic_write(path: Path, text: str) -> None:
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    handle = tempfile.NamedTemporaryFile(
        mode="w", encoding="utf-8", dir=str(path.parent),
        prefix=f".{path.name}.", delete=False,
    )
    try:
        with handle:
            handle.write(text)
        os.replace(handle.name, path)
    except OSError:
        try:
            os.unlink(handle.name)
        except OSError:
            pass
        raise


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description=(
            "Rubric control calibration (issue #1520 OPT-14; systematic "
            "plan §7): calibrates the frozen rubric raters against the "
            "frozen control corpus BEFORE any campaign workflow is scored. "
            "Controls only; never an arm comparison."
        )
    )
    parser.add_argument(
        "--protocol", default=str(DEFAULT_PROTOCOL),
        help="frozen calibration protocol JSON (default: the committed one)",
    )
    parser.add_argument(
        "--controls", default=str(DEFAULT_CONTROLS),
        help="control corpus manifest (default: the committed one)",
    )
    parser.add_argument(
        "--creds-from", default=None, choices=["auto", "env", "config"],
        help="credential source (run_eval.load_credentials tiers)",
    )
    parser.add_argument(
        "--provider-env", default=None,
        help="env file carrying provider credentials (parsed, never "
             "sourced, never echoed; accepted keys are documented in the "
             "protocol file)",
    )
    parser.add_argument(
        "--dry-run", action="store_true",
        help="validate protocol/corpus/hashes/prompts/call plan and make NO "
             "provider call",
    )
    parser.add_argument("--out-json", required=True, help="evidence JSON output path")
    parser.add_argument("--out-md", default=None, help="optional Markdown output path")
    args = parser.parse_args(argv)

    try:
        creds = None
        if args.provider_env:
            creds = creds_from_provider_env(Path(args.provider_env))
        elif args.creds_from and not args.dry_run:
            creds = run_eval.load_credentials(args.creds_from)
        evidence = run_calibration(
            protocol_path=Path(args.protocol),
            controls_path=Path(args.controls),
            creds=creds,
            dry_run=args.dry_run,
        )
        json_text = json.dumps(evidence, sort_keys=True, indent=2) + "\n"
        markdown_text = render_markdown(evidence) if args.out_md else None
        _atomic_write(Path(args.out_json), json_text)
        if markdown_text is not None:
            _atomic_write(Path(args.out_md), markdown_text)
    except protocol.RubricError as exc:
        print(f"rubric_calibration: {exc}", file=sys.stderr)
        return 1
    except OSError as exc:
        print(f"rubric_calibration: cannot write evidence: {exc}", file=sys.stderr)
        return 1

    verdict = evidence["verdict"]["outcome"]
    print(f"calibration evidence: {args.out_json}")
    print(f"verdict: {verdict}")
    print(evidence["verdict"]["statement"])
    if args.dry_run or verdict == "pass":
        return 0
    return 3


if __name__ == "__main__":
    sys.exit(main())
