"""Shared provider-free fixtures for the rubric sensitivity tests (#1445 L4).

This module is imported by the test_*_ files; it deliberately does not match
the unittest discovery pattern, so it is never collected as a test module.
"""

import hashlib
import json
from pathlib import Path

import rubric_protocol as rp
import rubric_sample as rsm


VALID_RESPONSE = json.dumps({
    "criterion_1": 4,
    "criterion_2": 4,
    "criterion_3": 4,
    "criterion_4": 3,
    "criterion_5": 3,
    "rationale": "the method chain is coherent and well specified",
})

WORKFLOW_TEXT = '[workflow]\nname = "test-workflow"\nversion = "1.0.0"\n'


def _intent(intent_id, tier="easy", domain="qc"):
    return {
        "id": intent_id,
        "tier": tier,
        "domain": domain,
        "intent": f"Intent text for {intent_id}",
    }


def _write_cell(root, alias, arm, intent_id, seed=1, generated=True,
                workflow=None, method_steps_pass=False, extra=None):
    cell = Path(root) / rsm.cell_name(alias, arm, intent_id, seed)
    cell.mkdir(parents=True, exist_ok=True)
    row = {
        "intent_id": intent_id,
        "variant": arm,
        "seed": seed,
        "requested_model": alias,
        "generated": generated,
        "method_steps_pass": method_steps_pass,
    }
    if extra:
        row.update(extra)
    (cell / "result.json").write_text(json.dumps(row))
    if workflow is not None:
        (cell / "workflow.oxoflow").write_text(workflow)
    return cell


def _populate_all(results_dir, intent_ids):
    for intent_id in intent_ids:
        for arm in rsm.ARMS:
            for alias in rsm.ALIASES:
                _write_cell(
                    results_dir, alias, arm, intent_id, seed=1,
                    generated=True,
                    workflow=f'[workflow]\nname = "wf-{intent_id}"\n',
                )


class FakeChat:
    """A scripted provider-free replacement for the rater call."""

    def __init__(self, responses=None, responder=None):
        self.responses = list(responses or [])
        self.responder = responder
        self.calls = []

    def __call__(self, creds, model, system, user, max_tokens, timeout,
                 temperature=0.0):
        self.calls.append({
            "creds": creds,
            "model": model,
            "system": system,
            "user": user,
            "max_tokens": max_tokens,
            "timeout": timeout,
            "temperature": temperature,
        })
        if self.responder is not None:
            return self.responder(model=model, user=user)
        if self.responses:
            return self.responses.pop(0)
        return (
            VALID_RESPONSE,
            {"input": 10, "output": 5, "reported_model": f"reported-{model}"},
            None,
        )


CREDS = {
    "provider": "openai",
    "api_key": "dummy-key",
    "api_url": "http://fake-endpoint.invalid/v1",
    "model": "DeepSeek",
}


def _rating(intent_id, arm, generator, rater, total):
    return {
        "intent_id": intent_id,
        "arm": arm,
        "generator": generator,
        "rater": rater,
        "total": total,
        "categorical_pass": total >= rp.PASS_TOTAL_CUTOFF,
    }


def _ratings_for(intents, totals_by_arm):
    ratings = []
    for intent_id in intents:
        for arm in rsm.ARMS:
            for generator in rsm.ALIASES:
                for rater in rsm.raters_for(generator):
                    ratings.append(
                        _rating(intent_id, arm, generator, rater,
                                totals_by_arm[arm])
                    )
    return ratings


def _control_item(group, criterion_1, total):
    role = "negative_control" if group == "negative" else "positive_control"
    return {
        "file": f"{group}.oxoflow",
        "role": role,
        "group": group,
        "intent_id": "intent",
        "workflow_sha256": None,
        "mean_criterion_1": criterion_1,
        "mean_total": total,
        "ratings": [],
    }


SHORT_CREDS = {
    "provider": "openai",
    "api_key": "abc",
    "api_url": "http://fake-endpoint.invalid/v1",
    "model": "DeepSeek",
}

# The frozen 10-intent selection at RUBRIC_SAMPLE_SEED = 20261202 (pinned in
# pre-registration §16). The digest is SHA-256 over the compact JSON id array.
FROZEN_SAMPLE_IDS = (
    "atac-genrich",
    "chipseq-diffbind",
    "epi-tobias-footprinting",
    "meth-bwameth-methylkit",
    "mgn-mothur-16s",
    "qc-bbduk-phix",
    "qc-chopper-nanostat",
    "rnaseq-rsem-star",
    "scrna-fastmnn-integration",
    "vc-glimpse2-imputation",
)
FROZEN_SAMPLE_DIGEST = (
    "sha256:9641a25e89a0da1f7c75f61c7f7ccd13d9a79b641f0969f58149315f39373150"
)


def sample_digest(intent_ids):
    """The canonical SHA-256 of a compact JSON id array."""
    payload = json.dumps(list(intent_ids), separators=(",", ":")).encode()
    return "sha256:" + hashlib.sha256(payload).hexdigest()
