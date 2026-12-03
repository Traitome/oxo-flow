#!/usr/bin/env python3
"""Frozen rater protocol for the rubric sensitivity appendix (#1445 L4).

Owns the byte-pinned rater prompt and system message, the strict JSON
response contract, the one-retry policy, and the evidence sanitizers. The
prompt and system-prompt SHA-256 values are recorded in the evidence and
pinned by the provider-free tests; do not edit the texts without re-pinning.
"""

from __future__ import annotations

import hashlib
import json
import re
import sys
import time
from pathlib import Path

_HERE = Path(__file__).resolve().parent
if str(_HERE) not in sys.path:
    sys.path.insert(0, str(_HERE))

import run_eval  # noqa: E402  (shared OpenAI-compatible chat helper)


class RubricError(Exception):
    """A fail-closed input/protocol error; no evidence is written."""


class RubricParseError(RubricError):
    """A rater response that is not the frozen strict-JSON shape."""

    def __init__(self, category: str):
        self.category = category
        super().__init__(category)


def sha256_text(text: str) -> str:
    """Content hash of an in-memory string, in the campaign's ``sha256:`` form."""
    return "sha256:" + hashlib.sha256(text.encode("utf-8")).hexdigest()


# Frozen scoring protocol.
CRITERIA = tuple(f"criterion_{i}" for i in range(1, 6))
MIN_CRITERION = 0
MAX_CRITERION = 5
PASS_TOTAL_CUTOFF = 15
# The service's thinking-style backends count reasoning against `max_tokens`;
# a pre-rubric-data feasibility probe (2026-12-02, §17) found 512 tokens can
# be consumed entirely by reasoning with an empty answer, while the output
# contract itself is a small JSON object. 8192 is inert for backends that
# stop early and prevents truncation for the ones that think first.
MAX_TOKENS = 8192
TIMEOUT_S = 300
TEMPERATURE = 0.0
MAX_RATIONALE_WORDS = 80

# Retry budgets (§17, pre-rubric-data): transport failures (including HTTP
# 429/5xx and timeouts) get TRANSPORT_ATTEMPTS attempts with the fixed
# RETRY_BACKOFF_S delays; empty/invalid content gets CONTENT_ATTEMPTS
# attempts (the original one-retry policy). Scores are never imputed.
TRANSPORT_ATTEMPTS = 3
CONTENT_ATTEMPTS = 2
RETRY_BACKOFF_S = (2.0, 8.0)

# Fixed pacing between consecutive rater calls, to stay under the free
# service's rate limit during the ~190-call appendix run.
RATER_CALL_DELAY_S = 1.0

# The frozen rater prompt is the §10 blockquote, unwrapped to one paragraph
# with the Markdown code-span backticks removed (they are formatting, not
# content) and only the two placeholders left. Nothing is appended: no arm
# label, model name, run id, path, or layer-(d) verdict.
PROMPT_TEMPLATE = (
    "You are scoring ONE bioinformatics pipeline workflow against ONE assay "
    "intent. You do not know which system generated it. Score each criterion "
    "independently on a 1–5 scale: (1) method appropriateness; (2) parameter "
    "correctness; (3) pipeline completeness/order; (4) reproducibility; "
    "(5) resource/execution sanity. Anchors: 1 = wrong or missing method; "
    "2 = major method errors; 3 = partially correct with material gaps; "
    "4 = correct with minor issues; 5 = correct and well specified; "
    "0 = not a workflow. Return strict JSON only: "
    '{"criterion_1": <int>, "criterion_2": <int>, "criterion_3": <int>, '
    '"criterion_4": <int>, "criterion_5": <int>, "rationale": "<at most 80 '
    'words>"}. Intent: <INTENT TEXT>. Workflow: <WORKFLOW TEXT>.'
)
SYSTEM_PROMPT = (
    "You are a meticulous bioinformatics methods reviewer. Score only from "
    "the intent and workflow text supplied in the user message. Return strict "
    "JSON only, with no prose, commentary, or code fences."
)

INTENT_PLACEHOLDER = "<INTENT TEXT>"
WORKFLOW_PLACEHOLDER = "<WORKFLOW TEXT>"

PROMPT_SHA256 = sha256_text(PROMPT_TEMPLATE)
SYSTEM_PROMPT_SHA256 = sha256_text(SYSTEM_PROMPT)


def build_rater_prompt(intent: str, workflow: str) -> str:
    """The frozen §10 prompt with only the two texts substituted.

    The workflow argument is the artifact text itself (``workflow.oxoflow``),
    never a path, row, or decorated dump.
    """
    if not isinstance(intent, str) or not intent.strip():
        raise RubricError("rater prompt needs a non-empty intent text")
    if not isinstance(workflow, str) or not workflow.strip():
        raise RubricError("rater prompt needs a non-empty workflow text")
    return PROMPT_TEMPLATE.replace(INTENT_PLACEHOLDER, intent).replace(
        WORKFLOW_PLACEHOLDER, workflow
    )


def parse_rubric_response(text: object) -> dict:
    """Parse the frozen strict-JSON rubric response.

    Requires a JSON object (no prose, no code fences) with integer
    ``criterion_1``..``criterion_5`` in [0, 5] and a string ``rationale``.
    Longer rationales are accepted and recorded as-is (the word count is
    recorded for transparency).
    """
    if not isinstance(text, str) or not text.strip():
        raise RubricParseError("empty_response")
    try:
        payload = json.loads(text)
    except json.JSONDecodeError as exc:
        raise RubricParseError("invalid_json") from exc
    if not isinstance(payload, dict):
        raise RubricParseError("schema_invalid")
    scores = {}
    for criterion in CRITERIA:
        value = payload.get(criterion)
        if type(value) is not int or not MIN_CRITERION <= value <= MAX_CRITERION:
            raise RubricParseError("schema_invalid")
        scores[criterion] = value
    rationale = payload.get("rationale")
    if not isinstance(rationale, str):
        raise RubricParseError("schema_invalid")
    total = sum(scores.values())
    return {
        **scores,
        "total": total,
        "categorical_pass": total >= PASS_TOTAL_CUTOFF,
        "rationale": rationale,
        "rationale_word_count": len(rationale.split()),
    }


def rater_call(creds: dict, *, model: str, system: str, user: str,
               max_tokens: int, timeout: float,
               temperature: float | None) -> tuple[str | None, dict, str | None]:
    """The live rater call; tests monkeypatch this module attribute.

    Reuses ``run_eval.openai_chat`` so the rubric speaks the exact same
    OpenAI-compatible wire protocol as the campaign harness.
    """
    return run_eval.openai_chat(
        creds, model=model, system=system, user=user,
        max_tokens=max_tokens, timeout=timeout, temperature=temperature,
    )


def coerce_int(value: object) -> int:
    """A non-negative integer usage count; malformed values become 0."""
    try:
        number = int(value)  # type: ignore[arg-type]
    except (TypeError, ValueError):
        return 0
    return number if number > 0 else 0


def _sleep(seconds: float) -> None:
    """Sleep seam: provider-free tests patch this to record waits without waiting."""
    time.sleep(seconds)


def pace() -> None:
    """Fixed inter-call pacing that reduces the provider's rate-limit bursts."""
    _sleep(RATER_CALL_DELAY_S)


def rate_with_retry(
    call, creds: dict, rater: str, prompt: str
) -> dict:
    """One rubric call with budgeted retries of the SAME prompt.

    Transport failures (including HTTP 429/5xx and timeouts) get up to
    ``TRANSPORT_ATTEMPTS`` attempts with the fixed ``RETRY_BACKOFF_S``
    delays; an empty response, invalid JSON, or a schema drift gets up to
    ``CONTENT_ATTEMPTS`` attempts (the original one-retry policy). A still
    failing workflow x rater is recorded as missing with an error category;
    scores are never imputed.
    """
    attempts: list[dict] = []
    usage_total = {"input": 0, "output": 0}
    reported_model = None
    last_error = None
    transport_used = 0
    content_used = 0
    while transport_used < TRANSPORT_ATTEMPTS and content_used < CONTENT_ATTEMPTS:
        attempt_no = len(attempts) + 1
        try:
            text, usage, error = call(
                creds,
                model=rater,
                system=SYSTEM_PROMPT,
                user=prompt,
                max_tokens=MAX_TOKENS,
                timeout=TIMEOUT_S,
                temperature=TEMPERATURE,
            )
        except Exception:  # noqa: BLE001 - any transport failure is one category
            text, usage, error = None, {}, "transport_error"
        usage = usage if isinstance(usage, dict) else {}
        attempt_usage = {
            "input": coerce_int(usage.get("input")),
            "output": coerce_int(usage.get("output")),
        }
        usage_total["input"] += attempt_usage["input"]
        usage_total["output"] += attempt_usage["output"]
        if usage.get("reported_model") is not None:
            reported_model = str(usage["reported_model"])
        attempt_reported = (
            str(usage["reported_model"])
            if usage.get("reported_model") is not None else None
        )
        if error:
            transport_used += 1
            category = "transport_error"
            attempts.append({
                "attempt": attempt_no,
                "usage": attempt_usage,
                "reported_model": attempt_reported,
                "error": category,
            })
            last_error = category
            if transport_used < TRANSPORT_ATTEMPTS:
                backoff = RETRY_BACKOFF_S[
                    min(transport_used - 1, len(RETRY_BACKOFF_S) - 1)
                ]
                _sleep(backoff)
            continue
        try:
            score = parse_rubric_response(text)
        except RubricParseError as exc:
            content_used += 1
            category = exc.category
            attempts.append({
                "attempt": attempt_no,
                "usage": attempt_usage,
                "reported_model": attempt_reported,
                "error": category,
            })
            last_error = category
            continue
        attempts.append({
            "attempt": attempt_no,
            "usage": attempt_usage,
            "reported_model": attempt_reported,
            "error": None,
        })
        return {
            "score": score,
            "usage": usage_total,
            "attempts": attempts,
            "reported_model": reported_model,
            "error": None,
        }
    return {
        "score": None,
        "usage": usage_total,
        "attempts": attempts,
        "reported_model": reported_model,
        "error": last_error or "transport_error",
    }


# API keys shorter than this are never verbatim-replaced: a very short key is
# likely to occur inside unrelated words and would corrupt evidence text.
# This threshold applies to the API key only; the endpoint URL is handled by
# the scheme-URL pattern below. The evidence records a sanitization warning
# for a short key and for a non-URL endpoint the pattern cannot cover.
_MIN_VERBATIM_API_KEY = 8

# Scheme URLs (including a port), Windows drive paths, and absolute POSIX
# paths (single-component roots such as /root and /data included). URLs are
# redacted first so their path components are not double-handled.
_URL_RE = re.compile(r"\b[A-Za-z][A-Za-z0-9+.-]*://[^\s)\]}\"'`,;]+")
_WIN_PATH_RE = re.compile(r"[A-Za-z]:\\[^\s\]\)\"'`,;]+")
_POSIX_PATH_RE = re.compile(
    r"(?<![\w.])/(?:[A-Za-z0-9._-]+)(?:/[A-Za-z0-9._-]+)*"
)


def redact_text(text: str) -> str:
    """Redact URLs and absolute paths from a free-text field."""
    if not isinstance(text, str):
        return text
    out = _URL_RE.sub("<redacted-url>", text)
    out = _WIN_PATH_RE.sub("<redacted-path>", out)
    return _POSIX_PATH_RE.sub("<redacted-path>", out)


def sanitization_warnings(creds: dict | None) -> list[str]:
    """Evidence warnings for credentials the sanitizer cannot fully scrub.

    A short API key is deliberately not verbatim-replaced (it could corrupt
    unrelated text). The endpoint URL is normally covered by the scheme-URL
    pattern; a non-URL endpoint (for example ``localhost:8080``) is not, and
    that residual is made explicit. Neither value is ever written to evidence.
    """
    creds = creds or {}
    warnings = []
    key = str(creds.get("api_key") or "")
    if 0 < len(key) < _MIN_VERBATIM_API_KEY:
        warnings.append(
            "api_key is shorter than 8 characters and was not "
            "verbatim-redacted; URL and absolute-path patterns still apply"
        )
    api_url = str(creds.get("api_url") or "").strip()
    if api_url and not _URL_RE.fullmatch(api_url):
        warnings.append(
            "api_url is not a scheme:// URL and is not covered by URL "
            "redaction; it is never written to evidence, but a verbatim "
            "echo in free text would not be redacted"
        )
    return warnings


def sanitize_payload(payload: object, creds: dict | None = None) -> object:
    """Recursively strip the API key, URLs, and absolute paths from evidence.

    The API key is verbatim-replaced only when it is long enough to be
    unambiguous; the endpoint URL is always left to the scheme-URL pattern.
    """
    key = str((creds or {}).get("api_key") or "")
    secrets = [key] if key and len(key) >= _MIN_VERBATIM_API_KEY else []

    def walk(value: object) -> object:
        if isinstance(value, str):
            out = value
            for secret in secrets:
                out = out.replace(secret, "<redacted-credential>")
            return redact_text(out)
        if isinstance(value, list):
            return [walk(item) for item in value]
        if isinstance(value, dict):
            return {key: walk(item) for key, item in value.items()}
        return value

    return walk(payload)
