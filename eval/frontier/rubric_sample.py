#!/usr/bin/env python3
"""Sample, cell layout, and control corpus for the rubric appendix (#1445 L4).

Owns the frozen v3 sample frame (10 specified intents, tier quotas 2 easy /
4 medium / 4 hard), the domain-aware stratified selection with its seeded
tie-break, the campaign cell/alias layout, the v2 negative-control corpus
loader, and the blinding and presentation-order helpers.
"""

from __future__ import annotations

import json
import random
import re
from pathlib import Path

from rubric_protocol import RubricError, build_rater_prompt
import run_eval


HERE = Path(__file__).resolve().parent
INTENTS_V3 = HERE / "intents-v3.json"
INTENTS_V2 = HERE / "intents-v2.json"
CONTROL_CORPUS = HERE / "negative_controls" / "negative_controls.json"

TIERS = ("easy", "medium", "hard")
ARMS = ("unconstrained", "syntax-only", "full-contract")
ARM_KEYS = ("A", "B", "C")
ARM_BY_KEY = dict(zip(ARM_KEYS, ARMS))
ALIASES = ("DeepSeek", "GLM", "Qwen")
CONTROL_RATERS = ("DeepSeek", "GLM")

# Frozen sample protocol (§16). The ceiling stays inside §10's pre-registered
# 45-90 workflow target: 10 intents x 3 arms x 3 generator aliases = 90.
RUBRIC_SAMPLE_SEED = 20261202
RUBRIC_ORDER_SEED = 20261202
RUBRIC_CAMPAIGN_SEED = 1
RUBRIC_SAMPLE_SIZE = 10
TIER_QUOTAS = {"easy": 2, "medium": 4, "hard": 4}
TIER_FILL_ORDER = ("medium", "hard", "easy")

# Control roles. The negative group must score low; both scientifically
# correct controls (the positive control and the legitimate over-constraint
# alternative) must score high. Any other role fails the corpus closed.
NEGATIVE_ROLES = frozenset({"negative_control"})
CORRECT_ROLES = frozenset({"positive_control", "over_constraint_control"})
KNOWN_ROLES = NEGATIVE_ROLES | CORRECT_ROLES

RESULT_REQUIRED_FIELDS = (
    "intent_id",
    "variant",
    "seed",
    "requested_model",
    "generated",
    "method_steps_pass",
)

# Metadata that must never reach a rater. The generator alias and arm are the
# arm-identifying tokens; the cell name carries the run layout; the verdict
# keys are the layer-(d) outcome.
VERDICT_TOKENS = (
    "method_steps_pass",
    "gates_fidelity_method_steps_method_guard",
)


# ---------------------------------------------------------------------------
# Intent fixture loading
# ---------------------------------------------------------------------------


def _read_json(path: Path, what: str) -> object:
    try:
        return json.loads(Path(path).read_text())
    except OSError as exc:
        raise RubricError(f"cannot read {what} {Path(path).name}: {exc}") from exc
    except UnicodeDecodeError as exc:
        raise RubricError(
            f"cannot decode {what} {Path(path).name} as UTF-8: {exc}"
        ) from exc
    except json.JSONDecodeError as exc:
        raise RubricError(
            f"cannot parse {what} {Path(path).name}: {exc.msg}"
        ) from exc


def load_intents(path: Path = INTENTS_V3) -> list[dict]:
    """Load and shape-validate an intent fixture."""
    payload = _read_json(path, "intent fixture")
    if not isinstance(payload, dict):
        raise RubricError(f"intent fixture {Path(path).name} is not a JSON object")
    rows = payload.get("intents")
    if not isinstance(rows, list) or not rows:
        raise RubricError(
            f"intent fixture {Path(path).name} carries no non-empty 'intents' array"
        )
    seen: set[str] = set()
    for index, row in enumerate(rows):
        context = f"{Path(path).name} intents[{index}]"
        if not isinstance(row, dict):
            raise RubricError(f"{context}: must be a JSON object")
        for key in ("id", "tier", "domain", "intent"):
            value = row.get(key)
            if not isinstance(value, str) or not value.strip():
                raise RubricError(f"{context}: missing or empty {key}")
        if row["tier"] not in TIERS:
            raise RubricError(
                f"{context}: tier {row['tier']!r} is not one of {TIERS}"
            )
        vague = row.get("vague", False)
        if not isinstance(vague, bool):
            raise RubricError(f"{context}: 'vague' must be a boolean")
        if row["id"] in seen:
            raise RubricError(f"{context}: duplicate intent id {row['id']!r}")
        seen.add(row["id"])
    return rows


def specified_intents(rows: list[dict]) -> list[dict]:
    """The v3 specified intents (vague intents are never sampled)."""
    return [row for row in rows if not row.get("vague", False)]


def intent_texts(rows: list[dict]) -> dict[str, str]:
    return {row["id"]: row["intent"] for row in rows}


# ---------------------------------------------------------------------------
# Sample selection
# ---------------------------------------------------------------------------


def _seeded_priority(rows: list[dict], seed: int) -> dict[str, int]:
    """Seeded shuffle rank used only to break domain-novelty ties."""
    ids = sorted(row["id"] for row in rows)
    random.Random(seed).shuffle(ids)
    return {intent_id: rank for rank, intent_id in enumerate(ids)}


def select_sample(
    specified: list[dict],
    quotas: dict[str, int] | None = None,
    size: int = RUBRIC_SAMPLE_SIZE,
    seed: int = RUBRIC_SAMPLE_SEED,
) -> list[dict]:
    """Select the stratified, domain-aware sample of specified intents.

    Tier quotas are filled in easy -> medium -> hard order; a tier with fewer
    intents than its quota contributes all of them and the shortfall is
    filled from the other tiers in medium -> hard -> easy order. Within each
    tier the pick that adds a not-yet-selected domain wins; ties are broken
    by a seeded shuffle (RUBRIC_SAMPLE_SEED by default).
    """
    quotas = dict(TIER_QUOTAS if quotas is None else quotas)
    if size < 0:
        raise RubricError("sample size must be non-negative")
    if len(specified) < size:
        raise RubricError(
            f"sample shortfall: {len(specified)} specified intents cannot "
            f"fill a sample of {size}"
        )
    priority = _seeded_priority(specified, seed)
    selected: list[dict] = []
    selected_ids: set[str] = set()
    selected_domains: set[str] = set()

    def take_from(tier: str, limit: int) -> None:
        for _ in range(limit):
            candidates = [
                row for row in specified
                if row["tier"] == tier and row["id"] not in selected_ids
            ]
            if not candidates:
                return
            fresh = [
                row for row in candidates
                if row["domain"] not in selected_domains
            ]
            pool = fresh or candidates
            chosen = min(pool, key=lambda row: priority[row["id"]])
            selected.append(chosen)
            selected_ids.add(chosen["id"])
            selected_domains.add(chosen["domain"])

    for tier in TIERS:
        available = sum(1 for row in specified if row["tier"] == tier)
        take_from(tier, min(quotas.get(tier, 0), available))
    for tier in TIER_FILL_ORDER:
        if len(selected) >= size:
            break
        take_from(tier, size - len(selected))
    if len(selected) != size:
        raise RubricError(
            f"sample shortfall: selected {len(selected)} of {size} intents"
        )
    return sorted(selected, key=lambda row: row["id"])


# ---------------------------------------------------------------------------
# Campaign cell layout
# ---------------------------------------------------------------------------


def canonical_alias(value: object) -> str | None:
    """Canonical campaign alias for a case-insensitive spelling, else None."""
    if not isinstance(value, str):
        return None
    lookup = {alias.lower(): alias for alias in ALIASES}
    return lookup.get(value.strip().lower())


def cell_name(alias: str, arm: str, intent_id: str, seed: int) -> str:
    """The campaign's deterministic cell directory name."""
    return f"{alias}__{arm}__{intent_id}__s{seed}"


def raters_for(generator: str) -> tuple[str, str]:
    """The two cross-alias raters for a generated workflow.

    Never the generating alias; the two slots are always different. The
    remaining aliases keep their canonical (DeepSeek, GLM, Qwen) order.
    """
    if generator not in ALIASES:
        raise RubricError(f"unknown generator alias: {generator!r}")
    raters = tuple(alias for alias in ALIASES if alias != generator)
    if len(raters) != 2 or raters[0] == raters[1]:
        raise RubricError(f"invalid cross-alias rater slots for {generator!r}")
    return raters


def _parse_cell_dir(name: str) -> tuple[str, str, str, int]:
    parts = name.split("__")
    if len(parts) != 4:
        raise RubricError(f"malformed campaign cell directory: {name!r}")
    alias_part, variant_part, intent_part, seed_part = parts
    match = re.fullmatch(r"s(\d+)", seed_part)
    alias = canonical_alias(alias_part)
    if alias is None or not variant_part or not intent_part or match is None:
        raise RubricError(f"malformed campaign cell directory: {name!r}")
    return alias, variant_part, intent_part, int(match.group(1))


def load_results_dir(
    results_dir: Path, known_intent_ids: set[str]
) -> dict[tuple[str, str, str, int], dict]:
    """Load and validate ``<cell>/result.json`` rows; fail closed on drift.

    The presence of ``method_steps_pass`` on every row is the v3 campaign
    marker: a v1/v2 results directory fails here instead of being silently
    scored as v3 data.
    """
    results_dir = Path(results_dir)
    if not results_dir.exists():
        raise RubricError(f"results directory does not exist: {results_dir}")
    if not results_dir.is_dir():
        raise RubricError(f"results path is not a directory: {results_dir}")
    paths = sorted(results_dir.glob("*/result.json"))
    if not paths:
        raise RubricError(
            f"not a v3 results dir: no <cell>/result.json files under {results_dir}"
        )
    rows: dict[tuple[str, str, str, int], dict] = {}
    for path in paths:
        cell = path.parent.name
        payload = _read_json(path, f"cell result {cell}")
        if not isinstance(payload, dict):
            raise RubricError(f"cell {cell}: result.json is not a JSON object")
        missing = [field for field in RESULT_REQUIRED_FIELDS if field not in payload]
        if missing:
            raise RubricError(
                f"cell {cell}: result.json is missing {', '.join(missing)} "
                "(is this a v1/v2 results dir?)"
            )
        if not isinstance(payload["method_steps_pass"], bool):
            raise RubricError(
                f"cell {cell}: method_steps_pass must be a boolean "
                "(is this a v1/v2 results dir?)"
            )
        intent_id = payload["intent_id"]
        if not isinstance(intent_id, str) or not intent_id:
            raise RubricError(f"cell {cell}: intent_id must be a non-empty string")
        if intent_id not in known_intent_ids:
            raise RubricError(
                f"cell {cell}: intent_id {intent_id!r} is not in the v3 fixture"
            )
        variant = payload["variant"]
        if variant not in ARMS:
            raise RubricError(
                f"cell {cell}: variant {variant!r} is not one of {ARMS}"
            )
        seed = payload["seed"]
        if type(seed) is not int or seed < 1:
            raise RubricError(f"cell {cell}: seed must be a positive integer")
        alias = canonical_alias(payload["requested_model"])
        if alias is None:
            raise RubricError(
                f"cell {cell}: requested_model {payload['requested_model']!r} "
                f"is not one of {ALIASES}"
            )
        if not isinstance(payload["generated"], bool):
            raise RubricError(f"cell {cell}: generated must be a boolean")
        dir_alias, dir_variant, dir_intent, dir_seed = _parse_cell_dir(cell)
        if (dir_alias, dir_variant, dir_intent, dir_seed) != (
            alias, variant, intent_id, seed
        ):
            raise RubricError(
                f"cell {cell}: directory name disagrees with result.json "
                f"(dir alias={dir_alias}, variant={dir_variant}, "
                f"intent={dir_intent}, seed={dir_seed})"
            )
        key = (alias, variant, intent_id, seed)
        if key in rows:
            raise RubricError(f"duplicate campaign cell: {cell}")
        rows[key] = payload
    return rows


# ---------------------------------------------------------------------------
# Negative-control corpus
# ---------------------------------------------------------------------------


def load_control_corpus(
    path: Path = CONTROL_CORPUS,
    intent_fixtures: tuple[Path, ...] = (INTENTS_V2, INTENTS_V3),
) -> list[dict]:
    """Load and validate the provider-free negative-control corpus.

    The corpus references v2 intent ids (it is the v2 negative-control
    corpus, kept unchanged in v3), so the control intent text is resolved
    from the v2 fixture first and the campaign fixture second. A missing
    file, an unknown role, a duplicate entry, or an unresolvable intent id
    fails closed.
    """
    payload = _read_json(path, "negative-control corpus")
    if not isinstance(payload, dict):
        raise RubricError(
            f"negative-control corpus {Path(path).name} is not a JSON object"
        )
    controls = payload.get("controls")
    if not isinstance(controls, list) or not controls:
        raise RubricError(
            f"negative-control corpus {Path(path).name} carries no controls"
        )
    texts: dict[str, str] = {}
    for fixture in intent_fixtures:
        for row in load_intents(fixture):
            texts.setdefault(row["id"], row["intent"])
    corpus_dir = Path(path).parent
    items: list[dict] = []
    seen: set[str] = set()
    for index, control in enumerate(controls):
        context = f"{Path(path).name} controls[{index}]"
        if not isinstance(control, dict):
            raise RubricError(f"{context}: must be a JSON object")
        file_name = control.get("file")
        role = control.get("role")
        intent_id = control.get("intent_id")
        if not isinstance(file_name, str) or not file_name.strip():
            raise RubricError(f"{context}: missing or empty file")
        if not isinstance(role, str) or role not in KNOWN_ROLES:
            raise RubricError(
                f"{context}: role {role!r} is not one of {sorted(KNOWN_ROLES)}"
            )
        if not isinstance(intent_id, str) or not intent_id.strip():
            raise RubricError(f"{context}: missing or empty intent_id")
        if file_name in seen:
            raise RubricError(f"{context}: duplicate control file {file_name!r}")
        seen.add(file_name)
        fixture = corpus_dir / file_name
        if not fixture.is_file():
            raise RubricError(f"{context}: fixture {file_name!r} does not exist")
        try:
            workflow_text = fixture.read_text()
        except (OSError, UnicodeDecodeError) as exc:
            raise RubricError(
                f"{context}: cannot read fixture {file_name!r}: {exc}"
            ) from exc
        if intent_id not in texts:
            raise RubricError(
                f"{context}: intent_id {intent_id!r} is not in the v2/v3 "
                "intent fixtures"
            )
        items.append({
            "file": file_name,
            "role": role,
            "intent_id": intent_id,
            "intent_text": texts[intent_id],
            "workflow_text": workflow_text,
            "workflow_sha256": run_eval.sha256_file(fixture),
            "group": (
                "negative" if role in NEGATIVE_ROLES else "correct"
            ),
        })
    if not any(item["group"] == "negative" for item in items):
        raise RubricError(
            f"negative-control corpus {Path(path).name} declares no "
            "negative_control entries"
        )
    if not any(item["group"] == "correct" for item in items):
        raise RubricError(
            f"negative-control corpus {Path(path).name} declares no correct "
            "controls (positive_control / over_constraint_control)"
        )
    return sorted(items, key=lambda item: item["file"])


# ---------------------------------------------------------------------------
# Blinding, manifest, and presentation order
# ---------------------------------------------------------------------------


def blinding_leak(
    prompt: str,
    *,
    generator: str,
    arm: str,
    cell: str,
) -> str | None:
    """Return the category of the first arm-identifying leak, else None.

    Matching is case-insensitive and word-boundary aware, so a legitimate
    token such as ``glmFit`` does not trip the ``GLM`` alias check. A
    statistical use of the exact token ``GLM`` can still be flagged; that
    residual is documented in §16. Only campaign-controlled metadata is
    checked; paths written inside the artifact itself are legitimate workflow
    content and are not sanitized. The results-directory name is deliberately
    not checked: it is never inserted into the prompt, and a generic directory
    name (``results``) would false-positive on ordinary workflow text.
    """
    checks = (
        ("generator_alias", generator),
        ("arm_label", arm),
        ("cell_dir", cell),
    )
    for category, token in checks:
        if _token_present(prompt, token):
            return category
    for token in VERDICT_TOKENS:
        if _token_present(prompt, token):
            return "layer_d_verdict"
    return None


def _token_present(text: str, token: str) -> bool:
    """Case-insensitive word-boundary token match (``\\bGLM\\b``)."""
    if not token:
        return False
    return re.search(
        rf"\b{re.escape(token)}\b", text, flags=re.IGNORECASE
    ) is not None


def workflow_key(intent_id: str, arm: str, generator: str) -> str:
    return f"{intent_id}::{arm}::{generator}"


def split_workflow_key(key: str) -> tuple[str, str, str]:
    intent_id, arm, generator = key.split("::")
    return intent_id, arm, generator


def build_sample_manifest(
    selected: list[dict],
    results_rows: dict[tuple[str, str, str, int], dict],
    results_dir: Path,
    texts: dict[str, str],
) -> tuple[list[dict], dict[str, str]]:
    """Build the sample manifest and the ratable artifact texts.

    Every selected (intent, arm, generator) cell appears exactly once. A cell
    enters the rubric only when ``generated`` is true AND the canonical
    ``workflow.oxoflow`` exists AND the composed prompt does not leak campaign
    metadata. Everything else is recorded non-ratable (``no_workflow`` or
    ``blinding_violation``) and is never scored 0.
    """
    results_dir = Path(results_dir)
    manifest: list[dict] = []
    workflow_texts: dict[str, str] = {}
    for row in selected:
        intent = texts[row["id"]]
        for arm in ARMS:
            for alias in ALIASES:
                name = cell_name(alias, arm, row["id"], RUBRIC_CAMPAIGN_SEED)
                entry = {
                    "intent_id": row["id"],
                    "tier": row["tier"],
                    "domain": row["domain"],
                    "arm": arm,
                    "seed": RUBRIC_CAMPAIGN_SEED,
                    "generator": alias,
                    "raters": list(raters_for(alias)),
                    "cell": name,
                    "workflow_sha256": None,
                    "ratable": False,
                    "reason": "no_workflow",
                    "order": {},
                }
                record = results_rows.get(
                    (alias, arm, row["id"], RUBRIC_CAMPAIGN_SEED)
                )
                if record is not None and record["generated"]:
                    artifact = results_dir / name / "workflow.oxoflow"
                    if artifact.is_file():
                        try:
                            text = artifact.read_text()
                            digest = run_eval.sha256_file(artifact)
                        except (OSError, UnicodeDecodeError):
                            text, digest = None, None
                        if text and text.strip() and digest:
                            entry["workflow_sha256"] = digest
                            prompt = build_rater_prompt(intent, text)
                            leak = blinding_leak(
                                prompt,
                                generator=alias,
                                arm=arm,
                                cell=name,
                            )
                            if leak is not None:
                                entry["reason"] = "blinding_violation"
                                entry["blinding_violation"] = leak
                            else:
                                entry["ratable"] = True
                                entry["reason"] = None
                                workflow_texts[
                                    workflow_key(row["id"], arm, alias)
                                ] = text
                manifest.append(entry)
    return manifest, workflow_texts


def build_presentation_orders(
    manifest: list[dict], seed: int = RUBRIC_ORDER_SEED
) -> dict[str, list[str]]:
    """Per-rater deterministic shuffle of the ratable workflows.

    The canonical pre-shuffle order is sorted by workflow key, so the result
    depends only on the manifest and the seed.
    """
    by_rater: dict[str, list[str]] = {alias: [] for alias in ALIASES}
    for entry in manifest:
        if not entry["ratable"]:
            continue
        key = workflow_key(
            entry["intent_id"], entry["arm"], entry["generator"]
        )
        for rater in entry["raters"]:
            by_rater[rater].append(key)
    orders: dict[str, list[str]] = {}
    for rater in ALIASES:
        keys = sorted(by_rater[rater])
        random.Random(seed).shuffle(keys)
        orders[rater] = keys
    return orders
